mod commands;
mod playlist;
mod ytdlp;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use poise::serenity_prelude as serenity;
use songbird::SerenityInit;
use tokio::sync::Mutex;
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

type Error = Box<dyn std::error::Error + Send + Sync>;
type Context<'a> = poise::Context<'a, Data, Error>;

pub type Playlists = Arc<Mutex<HashMap<serenity::GuildId, Arc<playlist::GuildPlaylist>>>>;

pub struct RuntimeStats {
    pub started_at: Instant,
    pub last_extract_ms: AtomicU64,
    pub last_extract_used_fallback: AtomicBool,
    pub last_error: Mutex<Option<String>>,
}

impl Default for RuntimeStats {
    fn default() -> Self {
        Self::new()
    }
}

impl RuntimeStats {
    pub fn new() -> Self {
        Self {
            started_at: Instant::now(),
            last_extract_ms: AtomicU64::new(0),
            last_extract_used_fallback: AtomicBool::new(false),
            last_error: Mutex::new(None),
        }
    }

    pub async fn record_extract(&self, elapsed_ms: u64, used_fallback: bool) {
        self.last_extract_ms.store(elapsed_ms, Ordering::Relaxed);
        self.last_extract_used_fallback
            .store(used_fallback, Ordering::Relaxed);
        *self.last_error.lock().await = None;
    }

    pub async fn record_error(&self, message: String) {
        *self.last_error.lock().await = Some(message);
    }

    pub fn snapshot(&self) -> RuntimeSnapshot {
        RuntimeSnapshot {
            uptime: self.started_at.elapsed(),
            last_extract_ms: self.last_extract_ms.load(Ordering::Relaxed),
            last_extract_used_fallback: self.last_extract_used_fallback.load(Ordering::Relaxed),
        }
    }

    pub async fn last_error(&self) -> Option<String> {
        self.last_error.lock().await.clone()
    }
}

#[derive(Clone, Debug)]
pub struct RuntimeSnapshot {
    pub uptime: std::time::Duration,
    pub last_extract_ms: u64,
    pub last_extract_used_fallback: bool,
}

#[derive(Clone)]
pub struct Data {
    pub http_client: reqwest::Client,
    pub playlists: Playlists,
    pub stats: Arc<RuntimeStats>,
}

impl Data {
    pub async fn playlist_state(
        &self,
        guild_id: serenity::GuildId,
    ) -> Arc<playlist::GuildPlaylist> {
        let mut playlists = self.playlists.lock().await;
        playlists
            .entry(guild_id)
            .or_insert_with(|| Arc::new(playlist::GuildPlaylist::new()))
            .clone()
    }
}

fn build_http_client() -> Result<reqwest::Client, Error> {
    let mut builder = reqwest::Client::builder();

    if let Ok(proxy) = std::env::var("YTDLP_PROXY") {
        let proxy = proxy.trim();
        if !proxy.is_empty() {
            builder = builder.proxy(reqwest::Proxy::all(proxy)?);
        }
    }

    Ok(builder.build()?)
}

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let token = match std::env::var("DISCORD_TOKEN") {
        Ok(token) if !token.trim().is_empty() => token,
        _ => {
            error!("DISCORD_TOKEN is missing or empty. Set it in .env or the environment.");
            std::process::exit(1);
        }
    };

    let intents = serenity::GatewayIntents::GUILDS | serenity::GatewayIntents::GUILD_VOICE_STATES;

    let framework = poise::Framework::builder()
        .options(poise::FrameworkOptions {
            commands: commands::all(),
            on_error: |error| Box::pin(on_error(error)),
            ..Default::default()
        })
        .setup(|ctx, ready, framework| {
            Box::pin(async move {
                poise::builtins::register_globally(ctx, &framework.options().commands).await?;
                info!("Logged in as {}", ready.user.name);
                Ok(Data {
                    http_client: build_http_client()?,
                    playlists: Arc::new(Mutex::new(HashMap::new())),
                    stats: Arc::new(RuntimeStats::new()),
                })
            })
        })
        .build();

    let mut client = serenity::ClientBuilder::new(token, intents)
        .framework(framework)
        .register_songbird()
        .await
        .expect("failed to create Discord client");

    let shard_manager = client.shard_manager.clone();
    tokio::spawn(async move {
        shutdown_signal().await;
        info!("Shutdown signal received, stopping client");
        shard_manager.shutdown_all().await;
    });

    if let Err(why) = client.start().await {
        error!("Client error: {why:?}");
    }
}

async fn on_error(error: poise::FrameworkError<'_, Data, Error>) {
    match error {
        poise::FrameworkError::Setup { error, .. } => {
            error!("Framework setup failed: {error:?}");
        }
        poise::FrameworkError::Command { error, ctx, .. } => {
            error!(
                "Command '{}' failed: {error:?}",
                ctx.command().qualified_name
            );
            let _ = ctx
                .say("Something went wrong while running that command.")
                .await;
        }
        error => {
            if let Err(e) = poise::builtins::on_error(error).await {
                error!("Error while handling framework error: {e}");
            }
        }
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(e) = tokio::signal::ctrl_c().await {
            error!("Failed to install Ctrl+C handler: {e}");
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(e) => error!("Failed to install SIGTERM handler: {e}"),
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn runtime_stats_start_empty() {
        let stats = RuntimeStats::new();
        let snapshot = stats.snapshot();

        assert_eq!(snapshot.last_extract_ms, 0);
        assert!(!snapshot.last_extract_used_fallback);
        assert!(snapshot.uptime < Duration::from_secs(60));
        assert!(stats.last_error().await.is_none());
    }

    #[tokio::test]
    async fn record_extract_updates_the_snapshot_and_clears_the_error() {
        let stats = RuntimeStats::new();
        stats.record_error("boom".to_string()).await;

        stats.record_extract(1_234, true).await;

        let snapshot = stats.snapshot();
        assert_eq!(snapshot.last_extract_ms, 1_234);
        assert!(snapshot.last_extract_used_fallback);
        assert!(stats.last_error().await.is_none());
    }

    #[tokio::test]
    async fn record_error_keeps_only_the_latest_message() {
        let stats = RuntimeStats::new();
        stats.record_error("first".to_string()).await;
        stats.record_error("second".to_string()).await;

        assert_eq!(stats.last_error().await.as_deref(), Some("second"));
    }
}
