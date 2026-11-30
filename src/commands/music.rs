use std::sync::Arc;
use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::async_trait;
use songbird::events::{Event, EventContext, EventHandler as VoiceEventHandler, TrackEvent};
use songbird::input::metadata::YoutubeDlOutput;
use songbird::input::{AuxMetadata, HlsRequest, HttpRequest, Input, YoutubeDl};
use songbird::tracks::PlayMode;
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::{Context, Error};

const IDLE_TIMEOUT: Duration = Duration::from_secs(3 * 60);

fn http_client(ctx: &Context<'_>) -> reqwest::Client {
    ctx.data().http_client.clone()
}

#[derive(Clone)]
struct TrackMeta {
    title: String,
    duration: Duration,
}

fn ytdlp_source(client: reqwest::Client, query: &str, is_link: bool) -> YoutubeDl<'static> {
    if is_link {
        YoutubeDl::new(client, query.to_string())
    } else {
        YoutubeDl::new_search(client, query.to_string())
    }
}

fn build_stream_input(client: reqwest::Client, result: &YoutubeDlOutput) -> Input {
    let mut headers = reqwest::header::HeaderMap::new();

    if let Some(map) = &result.http_headers {
        for (key, value) in map {
            if let (Ok(name), Ok(header_value)) = (
                reqwest::header::HeaderName::from_bytes(key.as_bytes()),
                reqwest::header::HeaderValue::from_str(value),
            ) {
                headers.insert(name, header_value);
            }
        }
    }

    if result.protocol.as_deref() == Some("m3u8_native") {
        return HlsRequest::new_with_headers(client, result.url.clone(), headers).into();
    }

    let mut request = HttpRequest::new_with_headers(client, result.url.clone(), headers);
    request.content_length = result.filesize;
    request.into()
}

#[poise::command(slash_command, guild_only)]
/// Play a song from a YouTube URL or search query
pub async fn play(
    ctx: Context<'_>,
    #[description = "YouTube URL or search query"] query: String,
) -> Result<(), Error> {
    let guild_id = ctx
        .guild_id()
        .ok_or("This command can only be used in a server")?;
    let channel_id = {
        let guild = ctx.guild().ok_or("Could not access guild data")?;
        guild
            .voice_states
            .get(&ctx.author().id)
            .and_then(|vs| vs.channel_id)
    }
    .ok_or("You must be in a voice channel to use /play")?;

    ctx.defer().await?;

    let manager = songbird::get(ctx.serenity_context())
        .await
        .ok_or("Songbird voice client was not initialized")?
        .clone();

    let handler_lock = match manager.join(guild_id, channel_id).await {
        Ok(handler) => handler,
        Err(e) => {
            tracing::error!("Failed to join voice channel: {e:?}");
            ctx.say(format!("Failed to join voice channel: {e}. Details: {e:?}"))
                .await?;
            return Ok(());
        }
    };

    {
        let mut handler = handler_lock.lock().await;
        handler.remove_all_global_events();
        handler.add_global_event(Event::Track(TrackEvent::End), TrackEndNotifier { guild_id });
        handler.add_global_event(
            Event::Periodic(Duration::from_secs(30), None),
            IdleChecker {
                manager: manager.clone(),
                guild_id,
                handler_lock: handler_lock.clone(),
                idle_since: Arc::new(Mutex::new(None)),
            },
        );
    }

    let is_link = is_url(&query);
    let mut source = ytdlp_source(http_client(&ctx), &query, is_link);

    let query_started = std::time::Instant::now();
    let mut results = match source.query(1).await {
        Ok(results) => results,
        Err(err) => {
            warn!(
                error = ?err,
                elapsed_ms = query_started.elapsed().as_millis() as u64,
                "yt-dlp extraction failed with configured clients; retrying with default clients"
            );
            let retry_started = std::time::Instant::now();
            let mut retry = ytdlp_source(http_client(&ctx), &query, is_link).user_args(vec![
                "--extractor-args".to_string(),
                "youtube:player_client=default,-visionos".to_string(),
            ]);
            let results = retry.query(1).await?;
            info!(
                elapsed_ms = retry_started.elapsed().as_millis() as u64,
                "yt-dlp metadata resolved with fallback clients"
            );
            results
        }
    };
    info!(
        elapsed_ms = query_started.elapsed().as_millis() as u64,
        "yt-dlp metadata resolved"
    );
    let result = results
        .pop()
        .ok_or("No results found for the provided query")?;
    let aux: AuxMetadata = result.as_aux_metadata();

    let title = aux
        .title
        .clone()
        .or(aux.track.clone())
        .unwrap_or_else(|| "Unknown title".to_string());
    let url = aux.source_url.clone().unwrap_or(query.clone());
    let duration = aux.duration.unwrap_or_default();

    let meta = TrackMeta {
        title: title.clone(),
        duration,
    };

    let input = build_stream_input(http_client(&ctx), &result);

    let mut handler = handler_lock.lock().await;
    let track = songbird::tracks::Track::new_with_data(input, Arc::new(meta));
    handler.enqueue(track).await;

    let position = handler.queue().len();
    let duration_str = if duration.is_zero() {
        "unknown".to_string()
    } else {
        format_duration(duration)
    };
    let reply = if position <= 1 {
        format!(
            "▶️ Now playing: **{title}** ({duration_str})
{url}"
        )
    } else {
        format!(
            "➕ Queued (#{position}): **{title}** ({duration_str})
{url}"
        )
    };

    ctx.say(reply).await?;
    Ok(())
}

#[poise::command(slash_command, guild_only)]
/// Skip the current song
pub async fn skip(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = ctx.guild_id().ok_or("Guild only")?;
    let manager = songbird::get(ctx.serenity_context())
        .await
        .ok_or("Songbird not initialized")?;

    let Some(handler_lock) = manager.get(guild_id) else {
        ctx.say("I'm not in a voice channel.").await?;
        return Ok(());
    };

    let handler = handler_lock.lock().await;
    let queue = handler.queue();
    if queue.is_empty() {
        ctx.say("The queue is empty.").await?;
        return Ok(());
    }

    queue.skip().map_err(|e| format!("Failed to skip: {e}"))?;
    ctx.say("⏭️ Skipped.").await?;
    Ok(())
}

#[poise::command(slash_command, guild_only)]
/// Stop playback, clear the queue, and disconnect
pub async fn stop(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = ctx.guild_id().ok_or("Guild only")?;
    let manager = songbird::get(ctx.serenity_context())
        .await
        .ok_or("Songbird not initialized")?;

    if manager.get(guild_id).is_some() {
        cleanup_and_leave(&manager, guild_id).await?;
        ctx.say("⏹️ Stopped and disconnected.").await?;
    } else {
        ctx.say("I'm not in a voice channel.").await?;
    }
    Ok(())
}

#[poise::command(slash_command, guild_only)]
/// Pause playback
pub async fn pause(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = ctx.guild_id().ok_or("Guild only")?;
    let manager = songbird::get(ctx.serenity_context())
        .await
        .ok_or("Songbird not initialized")?;
    let Some(handler_lock) = manager.get(guild_id) else {
        ctx.say("I'm not in a voice channel.").await?;
        return Ok(());
    };
    let handler = handler_lock.lock().await;
    let Some(current) = handler.queue().current() else {
        ctx.say("Nothing is playing.").await?;
        return Ok(());
    };
    current
        .pause()
        .map_err(|e| format!("Failed to pause: {e}"))?;
    ctx.say("⏸️ Paused.").await?;
    Ok(())
}

#[poise::command(slash_command, guild_only)]
/// Resume playback
pub async fn resume(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = ctx.guild_id().ok_or("Guild only")?;
    let manager = songbird::get(ctx.serenity_context())
        .await
        .ok_or("Songbird not initialized")?;
    let Some(handler_lock) = manager.get(guild_id) else {
        ctx.say("I'm not in a voice channel.").await?;
        return Ok(());
    };
    let handler = handler_lock.lock().await;
    let Some(current) = handler.queue().current() else {
        ctx.say("Nothing is playing.").await?;
        return Ok(());
    };
    current
        .play()
        .map_err(|e| format!("Failed to resume: {e}"))?;
    ctx.say("▶️ Resumed.").await?;
    Ok(())
}

#[poise::command(slash_command, guild_only)]
/// Show the current queue
pub async fn queue(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = ctx.guild_id().ok_or("Guild only")?;
    let manager = songbird::get(ctx.serenity_context())
        .await
        .ok_or("Songbird not initialized")?;
    let Some(handler_lock) = manager.get(guild_id) else {
        ctx.say("I'm not in a voice channel.").await?;
        return Ok(());
    };
    let handler = handler_lock.lock().await;
    let current_queue = handler.queue().current_queue();
    if current_queue.is_empty() {
        ctx.say("The queue is empty.").await?;
        return Ok(());
    }

    let mut lines = Vec::new();
    for (idx, track) in current_queue.iter().take(10).enumerate() {
        let info = track.get_info().await.ok();
        let meta = track.data::<TrackMeta>();
        let title = &meta.title;
        let duration = if meta.duration.is_zero() {
            "?".to_string()
        } else {
            format_duration(meta.duration)
        };

        let prefix = match (idx, info.as_ref().map(|i| i.playing.clone())) {
            (0, Some(PlayMode::Play)) => "▶️",
            (0, Some(PlayMode::Pause)) => "⏸️",
            (0, _) => "🎵",
            _ => "•",
        };
        if idx == 0 {
            lines.push(format!("{prefix} **{title}** ({duration})"));
        } else {
            lines.push(format!("{idx}. **{title}** ({duration})"));
        }
    }
    if current_queue.len() > 10 {
        lines.push(format!("...and {} more", current_queue.len() - 10));
    }

    ctx.say(lines.join(
        "
",
    ))
    .await?;
    Ok(())
}

pub async fn cleanup_and_leave(
    manager: &Arc<songbird::Songbird>,
    guild_id: serenity::GuildId,
) -> Result<(), Error> {
    if let Some(handler_lock) = manager.get(guild_id) {
        let mut handler = handler_lock.lock().await;
        handler.queue().stop();
        handler.stop();
        handler.remove_all_global_events();
    }
    manager.remove(guild_id).await?;
    Ok(())
}

fn is_url(query: &str) -> bool {
    query.starts_with("http://") || query.starts_with("https://")
}

fn format_duration(d: Duration) -> String {
    let secs = d.as_secs();
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

struct TrackEndNotifier {
    guild_id: serenity::GuildId,
}

#[async_trait]
impl VoiceEventHandler for TrackEndNotifier {
    async fn act(&self, _ctx: &EventContext<'_>) -> Option<Event> {
        info!(guild = %self.guild_id, "Track ended");
        None
    }
}

struct IdleChecker {
    manager: Arc<songbird::Songbird>,
    guild_id: serenity::GuildId,
    handler_lock: Arc<Mutex<songbird::Call>>,
    idle_since: Arc<Mutex<Option<std::time::Instant>>>,
}

#[async_trait]
impl VoiceEventHandler for IdleChecker {
    async fn act(&self, _ctx: &EventContext<'_>) -> Option<Event> {
        let is_idle = {
            let handler = self.handler_lock.lock().await;
            let queue = handler.queue().current_queue();
            if queue.is_empty() {
                true
            } else if let Some(track) = queue.first() {
                !matches!(
                    track.get_info().await.ok().map(|i| i.playing),
                    Some(PlayMode::Play)
                )
            } else {
                true
            }
        };

        if is_idle {
            let mut idle_since = self.idle_since.lock().await;
            let now = std::time::Instant::now();
            match *idle_since {
                Some(since) if now.duration_since(since) >= IDLE_TIMEOUT => {
                    drop(idle_since);
                    info!(guild = %self.guild_id, "Leaving due to inactivity");
                    if let Err(e) = cleanup_and_leave(&self.manager, self.guild_id).await {
                        warn!(guild = %self.guild_id, "Failed to leave on idle: {e}");
                    }
                }
                Some(_) => {}
                None => {
                    *idle_since = Some(now);
                }
            }
        } else {
            let mut idle_since = self.idle_since.lock().await;
            *idle_since = None;
        }

        None
    }
}
