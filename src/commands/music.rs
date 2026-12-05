use std::sync::Arc;
use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::async_trait;
use songbird::events::{Event, EventContext, EventHandler as VoiceEventHandler, TrackEvent};
use songbird::input::metadata::YoutubeDlOutput;
use songbird::input::{HlsRequest, HttpRequest, Input};
use songbird::tracks::{PlayMode, Track};
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::playlist::{self, GuildPlaylist, HARD_MAX_TRACKS};
use crate::ytdlp::{self, PlaylistItem};
use crate::{Context, Error};

const IDLE_TIMEOUT: Duration = Duration::from_secs(3 * 60);
const TICK_INTERVAL: Duration = Duration::from_secs(5);
const MAX_QUEUE_PREVIEW: usize = 10;
const VOICE_STATUS_MAX_CHARS: usize = 500;

fn http_client(ctx: &Context<'_>) -> reqwest::Client {
    ctx.data().http_client.clone()
}

#[derive(Clone)]
struct TrackMeta {
    title: String,
    duration: Duration,
    thumbnail: Option<String>,
}

/// A resolved track ready to be handed to Songbird.
struct BuiltTrack {
    track: Track,
    title: String,
    duration: Duration,
    url: String,
    thumbnail: Option<String>,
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

fn build_track(
    client: reqwest::Client,
    result: &YoutubeDlOutput,
    fallback: Option<&PlaylistItem>,
) -> BuiltTrack {
    let aux = result.as_aux_metadata();
    let title = aux
        .title
        .clone()
        .or(aux.track.clone())
        .or_else(|| fallback.map(|item| item.title.clone()))
        .unwrap_or_else(|| "Título desconocido".to_string());
    let duration = aux
        .duration
        .or_else(|| fallback.map(|item| item.duration))
        .unwrap_or_default();
    let url = aux
        .source_url
        .clone()
        .or_else(|| fallback.map(|item| item.url.clone()))
        .unwrap_or_default();
    let thumbnail = aux
        .thumbnail
        .clone()
        .or_else(|| result.thumbnail.clone())
        .filter(|u| !u.trim().is_empty());

    let input = build_stream_input(client, result);
    let meta = TrackMeta {
        title: title.clone(),
        duration,
        thumbnail: thumbnail.clone(),
    };
    let track = Track::new_with_data(input, Arc::new(meta));

    BuiltTrack {
        track,
        title,
        duration,
        url,
        thumbnail,
    }
}

fn voice_status_text(title: &str, paused: bool) -> String {
    let prefix = if paused { "⏸️ " } else { "🎵 " };
    let mut text = format!("{prefix}{title}");
    if text.chars().count() > VOICE_STATUS_MAX_CHARS {
        text = text.chars().take(VOICE_STATUS_MAX_CHARS).collect();
    }
    text
}

async fn set_voice_channel_status(
    http: &serenity::Http,
    channel_id: serenity::ChannelId,
    status: impl Into<String>,
) {
    let mut status = status.into();
    if status.chars().count() > VOICE_STATUS_MAX_CHARS {
        status = status.chars().take(VOICE_STATUS_MAX_CHARS).collect();
    }
    let builder = serenity::EditChannel::new().status(status);
    if let Err(error) = channel_id.edit(http, builder).await {
        warn!(channel = %channel_id, error = %error, "failed to update voice channel status");
    }
}

async fn clear_voice_channel_status(http: &serenity::Http, state: &GuildPlaylist) {
    if let Some(channel_id) = state.voice_channel() {
        set_voice_channel_status(http, channel_id, "").await;
    }
}

const COLOR_OK: u32 = 0x57F287;
const COLOR_INFO: u32 = 0x5865F2;
const COLOR_WARN: u32 = 0xFEE75C;
const COLOR_ERROR: u32 = 0xED4245;

fn make_embed(title: impl Into<String>, description: impl Into<String>) -> serenity::CreateEmbed {
    serenity::CreateEmbed::new()
        .title(title)
        .description(description)
        .colour(COLOR_INFO)
}

fn styled_embed(
    title: impl Into<String>,
    description: impl Into<String>,
    color: u32,
) -> serenity::CreateEmbed {
    serenity::CreateEmbed::new()
        .title(title)
        .description(description)
        .colour(color)
}

async fn say_styled_embed(ctx: Context<'_>, embed: serenity::CreateEmbed) -> Result<(), Error> {
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}

async fn ensure_joined(ctx: &Context<'_>) -> Result<Arc<Mutex<songbird::Call>>, Error> {
    let guild_id = ctx
        .guild_id()
        .ok_or("Este comando solo se puede usar en un servidor.")?;
    let channel_id = {
        let guild = ctx
            .guild()
            .ok_or("No se pudo acceder a los datos del servidor.")?;
        guild
            .voice_states
            .get(&ctx.author().id)
            .and_then(|vs| vs.channel_id)
    }
    .ok_or("Debes estar en un canal de voz para usar este comando.")?;

    let manager = songbird::get(ctx.serenity_context())
        .await
        .ok_or("El cliente de voz de Songbird no se inicializó.")?
        .clone();

    let handler_lock = manager
        .join(guild_id, channel_id)
        .await
        .map_err(|e| format!("No se pudo unir al canal de voz: {e}"))?;

    let data = ctx.data();
    let state = data.playlist_state(guild_id).await;
    state.set_notify_channel(ctx.channel_id());
    state.set_voice_channel(channel_id);

    {
        let mut handler = handler_lock.lock().await;
        handler.remove_all_global_events();
        handler.add_global_event(
            Event::Track(TrackEvent::Play),
            VoiceStatusUpdater {
                state: state.clone(),
                http: ctx.serenity_context().http.clone(),
            },
        );
        handler.add_global_event(Event::Track(TrackEvent::End), TrackEndNotifier { guild_id });
        handler.add_global_event(
            Event::Periodic(TICK_INTERVAL, None),
            GuildTicker {
                manager: manager.clone(),
                guild_id,
                handler_lock: handler_lock.clone(),
                playlists: data.playlists.clone(),
                state,
                http: ctx.serenity_context().http.clone(),
                http_client: data.http_client.clone(),
                idle_since: Arc::new(Mutex::new(None)),
            },
        );
    }

    Ok(handler_lock)
}

#[poise::command(slash_command, guild_only)]
/// Reproduce una canción desde una URL o búsqueda de YouTube
pub async fn play(
    ctx: Context<'_>,
    #[description = "URL de YouTube o búsqueda"] query: String,
) -> Result<(), Error> {
    ctx.defer().await?;

    // A video URL that also carries `list=` still plays as a single video;
    // only URLs without a video id are treated as playlists.
    if is_playlist_only_url(&query) {
        say_styled_embed(
            ctx,
            styled_embed(
                "⚠️ Esa URL es una playlist",
                "La URL apunta a una playlist sin un video individual. Usa `/playlist` para encolar la lista completa.",
                COLOR_WARN,
            ),
        )
        .await?;
        return Ok(());
    }

    let handler_lock = match ensure_joined(&ctx).await {
        Ok(handler) => handler,
        Err(error) => {
            say_styled_embed(
                ctx,
                styled_embed(
                    "❌ No se pudo entrar al canal de voz",
                    error.to_string(),
                    COLOR_ERROR,
                ),
            )
            .await?;
            return Ok(());
        }
    };

    let target = if is_url(&query) {
        query.clone()
    } else {
        format!("ytsearch1:{query}")
    };

    let started = std::time::Instant::now();
    let extraction = match ytdlp::resolve(&target).await {
        Ok(result) => result,
        Err(error) => {
            ctx.data().stats.record_error(error.to_string()).await;
            warn!(error = %error, "yt-dlp extraction failed");
            say_styled_embed(
                ctx,
                styled_embed(
                    "❌ No se pudo resolver la consulta",
                    format!("{error}"),
                    COLOR_ERROR,
                ),
            )
            .await?;
            return Ok(());
        }
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    info!(elapsed_ms, "yt-dlp metadata resolved");
    ctx.data()
        .stats
        .record_extract(elapsed_ms, extraction.used_fallback)
        .await;

    let built = build_track(http_client(&ctx), &extraction.output, None);
    let duration_str = format_duration_or_unknown(built.duration);

    let position = {
        let mut handler = handler_lock.lock().await;
        handler.enqueue(built.track).await;
        handler.queue().len()
    };

    if position <= 1 {
        let mut embed = styled_embed(
            "▶️ Reproduciendo ahora",
            format!("[**{}**]({})", built.title, built.url),
            COLOR_OK,
        )
        .field("Duración", &duration_str, true);
        if let Some(thumb) = &built.thumbnail {
            embed = embed.thumbnail(thumb.clone());
        }
        say_styled_embed(ctx, embed).await?;
    } else {
        let mut embed = styled_embed(
            "➕ Añadida a la cola",
            format!("[**{}**]({})", built.title, built.url),
            COLOR_INFO,
        )
        .field("Duración", &duration_str, true)
        .field("Posición", format!("#{position}"), true);
        if let Some(thumb) = &built.thumbnail {
            embed = embed.thumbnail(thumb.clone());
        }
        say_styled_embed(ctx, embed).await?;
    }
    Ok(())
}

#[poise::command(slash_command, guild_only)]
/// Encola todas las pistas de una playlist de YouTube
pub async fn playlist(
    ctx: Context<'_>,
    #[description = "URL de playlist de YouTube (debe contener list=)"] url: String,
    #[description = "Máximo de pistas a encolar (1-100)"] limit: Option<i64>,
) -> Result<(), Error> {
    ctx.defer().await?;

    if !is_playlist_url(&url) {
        say_styled_embed(
            ctx,
            styled_embed(
                "⚠️ URL inválida",
                "Eso no parece una URL de playlist (falta `list=`).",
                COLOR_WARN,
            ),
        )
        .await?;
        return Ok(());
    }

    let handler_lock = match ensure_joined(&ctx).await {
        Ok(handler) => handler,
        Err(error) => {
            ctx.say(error.to_string()).await?;
            return Ok(());
        }
    };

    let max_tracks = playlist::max_tracks();
    let requested = limit
        .unwrap_or(max_tracks as i64)
        .clamp(1, max_tracks as i64) as usize;

    let started = std::time::Instant::now();
    let listing = match ytdlp::flat_playlist(&url, HARD_MAX_TRACKS).await {
        Ok(listing) => listing,
        Err(error) => {
            ctx.data().stats.record_error(error.to_string()).await;
            warn!(error = %error, "playlist listing failed");
            say_styled_embed(
                ctx,
                styled_embed(
                    "❌ No se pudo leer la playlist",
                    format!("{error}"),
                    COLOR_ERROR,
                ),
            )
            .await?;
            return Ok(());
        }
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    info!(
        elapsed_ms,
        entries = listing.output.entries.len(),
        "playlist listing resolved"
    );
    ctx.data()
        .stats
        .record_extract(elapsed_ms, listing.used_fallback)
        .await;

    let listing = listing.output;
    let name = listing.title.unwrap_or_else(|| "Playlist".to_string());
    let skipped_unavailable = listing.skipped;
    let total_read = listing.entries.len();
    let known_total = listing
        .reported_total
        .unwrap_or((total_read + skipped_unavailable) as u64)
        .max((total_read + skipped_unavailable) as u64);

    let mut requested_entries = listing
        .entries
        .into_iter()
        .take(requested)
        .collect::<Vec<_>>();
    if requested_entries.is_empty() {
        let msg = if skipped_unavailable > 0 {
            format!(
                "La playlist quedó vacía tras omitir {skipped_unavailable} video(s) no disponibles/privados."
            )
        } else {
            "La playlist está vacía.".to_string()
        };
        say_styled_embed(ctx, styled_embed("⚠️ Playlist vacía", msg, COLOR_WARN)).await?;
        return Ok(());
    }

    let guild_id = ctx
        .guild_id()
        .ok_or("Este comando solo se puede usar en un servidor.")?;
    let state = ctx.data().playlist_state(guild_id).await;

    // Only start immediately when the guild queue is truly empty; otherwise the
    // new playlist is appended so pending tracks keep their order.
    let can_start_now = !state.is_prefetching() && state.is_empty() && {
        let handler = handler_lock.lock().await;
        handler.queue().is_empty()
    };

    let (started, offered, accepted) = if can_start_now {
        let first = requested_entries.remove(0);
        let started_at = std::time::Instant::now();
        let first_result = match ytdlp::resolve(&first.url).await {
            Ok(result) => result,
            Err(error) => {
                ctx.data().stats.record_error(error.to_string()).await;
                warn!(error = %error, url = %first.url, "playlist first track failed");
                say_styled_embed(
                    ctx,
                    styled_embed(
                        "❌ No se pudo iniciar la playlist",
                        format!("{error}"),
                        COLOR_ERROR,
                    ),
                )
                .await?;
                return Ok(());
            }
        };
        ctx.data()
            .stats
            .record_extract(
                started_at.elapsed().as_millis() as u64,
                first_result.used_fallback,
            )
            .await;
        let built = build_track(http_client(&ctx), &first_result.output, Some(&first));
        let track = built.track;
        let title = built.title;
        let duration = built.duration;
        let url = built.url;
        let thumbnail = built.thumbnail;

        {
            let mut handler = handler_lock.lock().await;
            handler.enqueue(track).await;
        }

        let offered = requested_entries.len();
        let accepted = state.push_all(requested_entries, max_tracks);
        (Some((title, duration, url, thumbnail)), offered, accepted)
    } else {
        let offered = requested_entries.len();
        let accepted = state.push_all(requested_entries, max_tracks);
        (None, offered, accepted)
    };

    let queued = accepted + usize::from(started.is_some());
    let dropped = offered - accepted;

    let (title_text, color, mut body, thumb) = match &started {
        Some((title, duration, url, thumbnail)) => (
            "▶️ Playlist en reproducción".to_string(),
            COLOR_OK,
            format!(
                "**{name}**\nAhora: [**{}**]({}) ({})",
                title,
                url,
                format_duration_or_unknown(*duration)
            ),
            thumbnail.clone(),
        ),
        None if queued == 0 => (
            "⚠️ Playlist no encolada".to_string(),
            COLOR_WARN,
            format!("**{name}**\nLa cola está llena, no se pudo encolar."),
            None,
        ),
        None => (
            "➕ Playlist encolada".to_string(),
            COLOR_INFO,
            format!("**{name}**"),
            None,
        ),
    };

    let mut details = Vec::new();
    if queued > 0 {
        details.push(format!("{queued} encolada(s)"));
    }
    if skipped_unavailable > 0 {
        details.push(format!("{skipped_unavailable} no disponible(s) omitida(s)"));
    }
    if dropped > 0 {
        details.push(format!("{dropped} omitida(s) por cola llena"));
    }
    if known_total > (requested + skipped_unavailable) as u64 {
        details.push(format!("primeras {requested} de {known_total}"));
    }
    if !details.is_empty() {
        body.push_str(&format!("\n\n{}", details.join(" · ")));
    }

    let mut embed = styled_embed(title_text, body, color);
    if let Some(thumb) = thumb {
        embed = embed.thumbnail(thumb);
    }
    say_styled_embed(ctx, embed).await?;
    Ok(())
}

#[poise::command(slash_command, guild_only)]
/// Mezcla aleatoriamente la cola
pub async fn shuffle(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = ctx
        .guild_id()
        .ok_or("Este comando solo se puede usar en un servidor.")?;
    let manager = songbird::get(ctx.serenity_context())
        .await
        .ok_or("Songbird no está inicializado.")?;

    let Some(handler_lock) = manager.get(guild_id) else {
        say_styled_embed(
            ctx,
            styled_embed(
                "ℹ️ Sin canal de voz",
                "No estoy en un canal de voz.",
                COLOR_INFO,
            ),
        )
        .await?;
        return Ok(());
    };

    // Shuffle Songbird's queued tracks (keep the current one at index 0).
    let (queued_count, shuffled_queued) = {
        let handler = handler_lock.lock().await;
        let q = handler.queue();
        let len = q.len();
        let shuffled = if len > 2 {
            q.modify_queue(|queue| {
                // queue[0] is the current track; shuffle the rest in place.
                let mut rest: Vec<_> = queue.drain(1..).collect();
                fastrand::shuffle(&mut rest);
                for track in rest {
                    queue.push_back(track);
                }
            });
            true
        } else {
            false
        };
        (len, shuffled)
    };

    let state = ctx.data().playlist_state(guild_id).await;
    let shuffled_pending = state.shuffle();

    if queued_count == 0 && shuffled_pending == 0 {
        say_styled_embed(
            ctx,
            styled_embed("ℹ️ Cola vacía", "No hay pistas para mezclar.", COLOR_INFO),
        )
        .await?;
        return Ok(());
    }

    let mut parts: Vec<String> = Vec::new();
    if shuffled_queued {
        parts.push(format!("{} en cola", queued_count.saturating_sub(1)));
    }
    if shuffled_pending > 1 {
        parts.push(format!("{shuffled_pending} pendientes de playlist"));
    }

    let detail = if parts.is_empty() {
        if queued_count <= 1 && shuffled_pending <= 1 {
            "No había suficientes pistas para mezclar (se necesita más de 1).".to_string()
        } else {
            "No había pistas para mezclar.".to_string()
        }
    } else {
        format!("Mezcladas: {}.", parts.join(" + "))
    };

    say_styled_embed(ctx, styled_embed("🔀 Cola mezclada", detail, COLOR_OK)).await?;
    Ok(())
}

#[poise::command(slash_command, guild_only)]
/// Salta la canción actual
pub async fn skip(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = ctx
        .guild_id()
        .ok_or("Este comando solo se puede usar en un servidor.")?;
    let manager = songbird::get(ctx.serenity_context())
        .await
        .ok_or("Songbird no está inicializado.")?;

    let Some(handler_lock) = manager.get(guild_id) else {
        say_styled_embed(
            ctx,
            styled_embed(
                "ℹ️ Sin canal de voz",
                "No estoy en un canal de voz.",
                COLOR_INFO,
            ),
        )
        .await?;
        return Ok(());
    };

    let handler = handler_lock.lock().await;
    let queue = handler.queue();
    if queue.is_empty() {
        say_styled_embed(
            ctx,
            styled_embed("ℹ️ Cola vacía", "La cola está vacía.", COLOR_INFO),
        )
        .await?;
        return Ok(());
    }

    queue
        .skip()
        .map_err(|e| format!("No se pudo saltar la pista: {e}"))?;
    say_styled_embed(
        ctx,
        styled_embed("⏭️ Pista saltada", "Se saltó la canción actual.", COLOR_OK),
    )
    .await?;
    Ok(())
}

#[poise::command(slash_command, guild_only)]
/// Detiene la reproducción, limpia la cola y desconecta
pub async fn stop(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = ctx
        .guild_id()
        .ok_or("Este comando solo se puede usar en un servidor.")?;
    let manager = songbird::get(ctx.serenity_context())
        .await
        .ok_or("Songbird no está inicializado.")?;

    if manager.get(guild_id).is_some() {
        cleanup_and_leave(
            &manager,
            guild_id,
            &ctx.data().playlists,
            Some(ctx.serenity_context().http.as_ref()),
        )
        .await?;
        say_styled_embed(
            ctx,
            styled_embed(
                "⏹️ Reproducción detenida",
                "Se limpió la cola y me desconecté.",
                COLOR_WARN,
            ),
        )
        .await?;
    } else {
        say_styled_embed(
            ctx,
            styled_embed(
                "ℹ️ Sin canal de voz",
                "No estoy en un canal de voz.",
                COLOR_INFO,
            ),
        )
        .await?;
    }
    Ok(())
}

#[poise::command(slash_command, guild_only)]
/// Pausa la reproducción
pub async fn pause(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = ctx
        .guild_id()
        .ok_or("Este comando solo se puede usar en un servidor.")?;
    let manager = songbird::get(ctx.serenity_context())
        .await
        .ok_or("Songbird no está inicializado.")?;
    let Some(handler_lock) = manager.get(guild_id) else {
        say_styled_embed(
            ctx,
            styled_embed(
                "ℹ️ Sin canal de voz",
                "No estoy en un canal de voz.",
                COLOR_INFO,
            ),
        )
        .await?;
        return Ok(());
    };
    let handler = handler_lock.lock().await;
    let Some(current) = handler.queue().current() else {
        say_styled_embed(
            ctx,
            styled_embed(
                "ℹ️ Nada en reproducción",
                "No hay nada reproduciéndose ahora mismo.",
                COLOR_INFO,
            ),
        )
        .await?;
        return Ok(());
    };
    current
        .pause()
        .map_err(|e| format!("No se pudo pausar: {e}"))?;
    say_styled_embed(
        ctx,
        styled_embed("⏸️ Pausado", "La reproducción se pausó.", COLOR_INFO),
    )
    .await?;
    Ok(())
}

#[poise::command(slash_command, guild_only)]
/// Reanuda la reproducción
pub async fn resume(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = ctx
        .guild_id()
        .ok_or("Este comando solo se puede usar en un servidor.")?;
    let manager = songbird::get(ctx.serenity_context())
        .await
        .ok_or("Songbird no está inicializado.")?;
    let Some(handler_lock) = manager.get(guild_id) else {
        say_styled_embed(
            ctx,
            styled_embed(
                "ℹ️ Sin canal de voz",
                "No estoy en un canal de voz.",
                COLOR_INFO,
            ),
        )
        .await?;
        return Ok(());
    };
    let handler = handler_lock.lock().await;
    let Some(current) = handler.queue().current() else {
        say_styled_embed(
            ctx,
            styled_embed(
                "ℹ️ Nada en reproducción",
                "No hay nada reproduciéndose ahora mismo.",
                COLOR_INFO,
            ),
        )
        .await?;
        return Ok(());
    };
    current
        .play()
        .map_err(|e| format!("No se pudo reanudar: {e}"))?;
    say_styled_embed(
        ctx,
        styled_embed("▶️ Reanudado", "La reproducción continúa.", COLOR_OK),
    )
    .await?;
    Ok(())
}

#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "ADMINISTRATOR",
    default_member_permissions = "ADMINISTRATOR"
)]
/// Muestra estado interno del bot y la cola (solo admin)
pub async fn status(ctx: Context<'_>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;

    let guild_id = ctx
        .guild_id()
        .ok_or("Este comando solo se puede usar en un servidor.")?;
    let data = ctx.data();
    let snapshot = data.stats.snapshot();
    let last_error = data.stats.last_error().await;
    let manager = songbird::get(ctx.serenity_context()).await;
    let state = data.playlist_state(guild_id).await;

    let mut lines = Vec::new();
    lines.push("🎶 **Cola de reproducción**".to_string());
    lines.push("🤖 **chinibot status**".to_string());
    lines.push(format!(
        "Build: `{}`",
        option_env!("GITHUB_SHA").unwrap_or(env!("CARGO_PKG_VERSION"))
    ));
    lines.push(format!("Uptime: {}", format_uptime(snapshot.uptime)));
    lines.push(format!("RAM: {}", format_memory_usage()));
    lines.push(format!(
        "Última extracción yt-dlp: {} ms · fallback: {}",
        snapshot.last_extract_ms,
        if snapshot.last_extract_used_fallback {
            "sí"
        } else {
            "no"
        }
    ));
    lines.push(format!(
        "YTDLP_PROXY: {}",
        if std::env::var("YTDLP_PROXY")
            .ok()
            .is_some_and(|v| !v.trim().is_empty())
        {
            "configurado"
        } else {
            "no configurado"
        }
    ));
    if let Some(err) = last_error {
        lines.push(format!(
            "Último error: `{}`",
            truncate_for_status(&err, 180)
        ));
    }

    let mut active_guilds = 0usize;
    if let Some(manager) = &manager {
        let playlists = data.playlists.lock().await;
        for (gid, st) in playlists.iter() {
            if manager.get(*gid).is_some() || !st.is_empty() || st.is_prefetching() {
                active_guilds += 1;
            }
        }
    }
    lines.push(format!("Estados de guild activos: {active_guilds}"));

    lines.push(String::new());
    lines.push("**Este servidor**".to_string());
    let mut voice_connected = false;
    let mut current_line = "No conectado a voz.".to_string();
    let mut queue_len = 0usize;
    if let Some(manager) = manager {
        if let Some(handler_lock) = manager.get(guild_id) {
            voice_connected = true;
            let current_queue = {
                let handler = handler_lock.lock().await;
                handler.queue().current_queue()
            };
            queue_len = current_queue.len();
            if let Some(current) = current_queue.first() {
                let meta = current.data::<TrackMeta>();
                let info = current.get_info().await.ok();
                let pos = info.as_ref().map(|i| i.position).unwrap_or_default();
                let paused = info
                    .as_ref()
                    .is_some_and(|i| matches!(i.playing, PlayMode::Pause));
                let icon = if paused { "⏸️" } else { "▶️" };
                current_line = format!(
                    "{icon} **{}** ({}/{})",
                    truncate_for_status(&meta.title, 80),
                    format_duration_or_unknown(pos),
                    format_duration_or_unknown(meta.duration)
                );
            } else {
                current_line = "Conectado, sin reproducción.".to_string();
            }
        }
    }

    if voice_connected {
        if let Some(ch) = state.voice_channel() {
            lines.push(format!("Voz: conectado (<#{ch}>)"));
        } else {
            lines.push("Voz: conectado".to_string());
        }
    } else {
        lines.push("Voz: no conectado".to_string());
    }
    lines.push(format!("Ahora: {current_line}"));
    lines.push(format!(
        "Cola Songbird: {queue_len} · playlist pendiente: {} · precargando: {} · fallos: {}",
        state.len(),
        if state.is_prefetching() { "sí" } else { "no" },
        state.failures()
    ));

    ctx.send(
        poise::CreateReply::default()
            .embed(make_embed("🤖 Estado de chinibot", lines.join("\n")))
            .ephemeral(true),
    )
    .await?;
    Ok(())
}

fn format_uptime(duration: Duration) -> String {
    let secs = duration.as_secs();
    let d = secs / 86_400;
    let h = (secs % 86_400) / 3_600;
    let m = (secs % 3_600) / 60;
    let s = secs % 60;
    if d > 0 {
        format!("{d}d {h}h {m}m")
    } else if h > 0 {
        format!("{h}h {m}m {s}s")
    } else {
        format!("{m}m {s}s")
    }
}

fn format_memory_usage() -> String {
    #[cfg(target_os = "linux")]
    {
        if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
            for line in status.lines() {
                if let Some(rest) = line.strip_prefix("VmRSS:") {
                    let kb = rest
                        .split_whitespace()
                        .next()
                        .and_then(|v| v.parse::<u64>().ok())
                        .unwrap_or(0);
                    return format!("{} MB", kb / 1024);
                }
            }
        }
        "n/a".to_string()
    }
    #[cfg(not(target_os = "linux"))]
    {
        "n/a".to_string()
    }
}

fn truncate_for_status(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        text.to_string()
    } else {
        let mut out = text
            .chars()
            .take(max_chars.saturating_sub(1))
            .collect::<String>();
        out.push('…');
        out
    }
}

#[poise::command(slash_command, guild_only)]
/// Muestra la cola actual
pub async fn queue(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = ctx
        .guild_id()
        .ok_or("Este comando solo se puede usar en un servidor.")?;
    let manager = songbird::get(ctx.serenity_context())
        .await
        .ok_or("Songbird no está inicializado.")?;
    let Some(handler_lock) = manager.get(guild_id) else {
        say_styled_embed(
            ctx,
            styled_embed(
                "ℹ️ Sin canal de voz",
                "No estoy en un canal de voz.",
                COLOR_INFO,
            ),
        )
        .await?;
        return Ok(());
    };

    let current_queue = {
        let handler = handler_lock.lock().await;
        handler.queue().current_queue()
    };
    let state = ctx.data().playlist_state(guild_id).await;

    if current_queue.is_empty() && state.is_empty() {
        say_styled_embed(
            ctx,
            styled_embed("ℹ️ Cola vacía", "La cola está vacía.", COLOR_INFO),
        )
        .await?;
        return Ok(());
    }

    let mut lines = Vec::new();
    let mut shown = 0;
    for (idx, track) in current_queue.iter().enumerate() {
        if shown >= MAX_QUEUE_PREVIEW {
            break;
        }
        let info = track.get_info().await.ok();
        let meta = track.data::<TrackMeta>();
        let duration = format_duration_or_unknown(meta.duration);
        let prefix = match (idx, info.as_ref().map(|i| i.playing.clone())) {
            (0, Some(PlayMode::Play)) => "▶️",
            (0, Some(PlayMode::Pause)) => "⏸️",
            (0, _) => "🎵",
            _ => "•",
        };
        if idx == 0 {
            lines.push(format!("{prefix} **{}** ({duration})", meta.title));
        } else {
            lines.push(format!("{}. **{}** ({duration})", idx + 1, meta.title));
        }
        shown += 1;
    }

    let pending = state.snapshot(MAX_QUEUE_PREVIEW.saturating_sub(shown));
    for (offset, item) in pending.iter().enumerate() {
        lines.push(format!(
            "{}. **{}** ({})",
            current_queue.len() + offset + 1,
            item.title,
            format_duration_or_unknown(item.duration)
        ));
    }

    let total = current_queue.len() + state.len();
    let listed = shown + pending.len();
    if total > listed {
        lines.push(format!("…y {} más", total - listed));
    }

    let mut embed = styled_embed("🎶 Cola de reproducción", lines.join("\n"), COLOR_INFO);
    if let Some(current) = current_queue.first() {
        let meta = current.data::<TrackMeta>();
        if let Some(thumb) = &meta.thumbnail {
            embed = embed.thumbnail(thumb.clone());
        }
    }
    say_styled_embed(ctx, embed).await?;
    Ok(())
}

pub async fn cleanup_and_leave(
    manager: &Arc<songbird::Songbird>,
    guild_id: serenity::GuildId,
    playlists: &crate::Playlists,
    http: Option<&serenity::Http>,
) -> Result<(), Error> {
    let state = {
        let mut playlists = playlists.lock().await;
        playlists.remove(&guild_id)
    };

    if let (Some(http), Some(state)) = (http, state.as_ref()) {
        clear_voice_channel_status(http, state).await;
    }
    if let Some(state) = &state {
        state.clear();
    }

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

fn is_playlist_url(query: &str) -> bool {
    is_url(query)
        && query
            .split(['?', '&'])
            .any(|part| part.strip_prefix("list=").is_some_and(|id| !id.is_empty()))
}

fn has_video_id(query: &str) -> bool {
    let known_path = ["youtu.be/", "/shorts/"].iter().any(|prefix| {
        query.split(prefix).nth(1).is_some_and(|rest| {
            !rest.is_empty()
                && !rest.starts_with('?')
                && !rest.starts_with('&')
                && !rest.starts_with('/')
        })
    });

    known_path
        || query
            .split(['?', '&'])
            .any(|part| part.strip_prefix("v=").is_some_and(|id| !id.is_empty()))
}

fn is_playlist_only_url(query: &str) -> bool {
    is_playlist_url(query) && !has_video_id(query)
}

fn format_duration(duration: Duration) -> String {
    let secs = duration.as_secs();
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn format_duration_or_unknown(duration: Duration) -> String {
    if duration.is_zero() {
        "desconocida".to_string()
    } else {
        format_duration(duration)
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

struct VoiceStatusUpdater {
    state: Arc<GuildPlaylist>,
    http: Arc<serenity::Http>,
}

#[async_trait]
impl VoiceEventHandler for VoiceStatusUpdater {
    async fn act(&self, ctx: &EventContext<'_>) -> Option<Event> {
        let EventContext::Track(track_list) = ctx else {
            return None;
        };
        let (state, handle) = track_list.first()?;
        if !matches!(state.playing, PlayMode::Play | PlayMode::Pause) {
            return None;
        }

        let channel_id = self.state.voice_channel()?;
        let meta = handle.data::<TrackMeta>();
        let status = voice_status_text(&meta.title, matches!(state.playing, PlayMode::Pause));
        set_voice_channel_status(&self.http, channel_id, status).await;
        None
    }
}

struct GuildTicker {
    manager: Arc<songbird::Songbird>,
    guild_id: serenity::GuildId,
    handler_lock: Arc<Mutex<songbird::Call>>,
    playlists: crate::Playlists,
    state: Arc<GuildPlaylist>,
    http: Arc<serenity::Http>,
    http_client: reqwest::Client,
    idle_since: Arc<Mutex<Option<std::time::Instant>>>,
}

#[async_trait]
impl VoiceEventHandler for GuildTicker {
    async fn act(&self, _ctx: &EventContext<'_>) -> Option<Event> {
        if self.check_idle().await {
            return None;
        }
        self.maybe_prefetch().await;
        None
    }
}

impl GuildTicker {
    /// Returns `true` when the bot left the channel due to inactivity.
    async fn check_idle(&self) -> bool {
        let current = {
            let handler = self.handler_lock.lock().await;
            handler.queue().current()
        };

        let playing = match &current {
            // If the state cannot be read, assume the track is still active so
            // a transient error never triggers an early disconnect.
            Some(track) => match track.get_info().await {
                Ok(info) => matches!(info.playing, PlayMode::Play),
                Err(_) => true,
            },
            None => false,
        };

        // With no current track, a non-empty pending queue means a prefetch or
        // the next enqueue is imminent; do not start the idle countdown.
        let active = if current.is_some() {
            playing
        } else {
            !self.state.is_empty() || self.state.is_prefetching()
        };

        if active {
            *self.idle_since.lock().await = None;
            return false;
        }

        let mut idle_since = self.idle_since.lock().await;
        let now = std::time::Instant::now();
        match *idle_since {
            Some(since) if now.duration_since(since) >= IDLE_TIMEOUT => {
                drop(idle_since);
                info!(guild = %self.guild_id, "Leaving due to inactivity");
                if let Err(e) = cleanup_and_leave(
                    &self.manager,
                    self.guild_id,
                    &self.playlists,
                    Some(self.http.as_ref()),
                )
                .await
                {
                    warn!(guild = %self.guild_id, "Failed to leave on idle: {e}");
                }
                true
            }
            Some(_) => false,
            None => {
                *idle_since = Some(now);
                false
            }
        }
    }

    async fn maybe_prefetch(&self) {
        if self.state.is_empty() || self.state.is_prefetching() {
            return;
        }

        let (queued, current) = {
            let handler = self.handler_lock.lock().await;
            let queue = handler.queue();
            (queue.len(), queue.current())
        };

        let remaining = match current {
            Some(track) => {
                let meta = track.data::<TrackMeta>();
                let position = track
                    .get_info()
                    .await
                    .ok()
                    .map(|info| info.position)
                    .unwrap_or_default();
                Some(meta.duration.saturating_sub(position))
            }
            None => None,
        };

        if !playlist::should_prefetch(queued, remaining, true, playlist::prefetch_lead()) {
            return;
        }
        if !self.state.try_begin_prefetch() {
            return;
        }

        let task = PrefetchTask {
            state: self.state.clone(),
            handler_lock: self.handler_lock.clone(),
            http_client: self.http_client.clone(),
            http: self.http.clone(),
        };
        tokio::spawn(async move {
            task.run().await;
        });
    }
}

struct PrefetchTask {
    state: Arc<GuildPlaylist>,
    handler_lock: Arc<Mutex<songbird::Call>>,
    http_client: reqwest::Client,
    http: Arc<serenity::Http>,
}

struct PrefetchGuard(Arc<GuildPlaylist>);

impl Drop for PrefetchGuard {
    fn drop(&mut self) {
        self.0.finish_prefetch();
    }
}

impl PrefetchTask {
    async fn run(self) {
        // Released on drop, even if the task panics, so a stuck flag can never
        // disable prefetching or idle detection for the guild.
        let _guard = PrefetchGuard(self.state.clone());

        let generation = self.state.generation();
        let Some(item) = self.state.pop_front() else {
            return;
        };

        match ytdlp::resolve(&item.url).await {
            Ok(result) if self.state.generation() == generation => {
                let built = build_track(self.http_client.clone(), &result.output, Some(&item));
                self.state.reset_failures();
                let mut handler = self.handler_lock.lock().await;
                if self.state.generation() == generation {
                    handler.enqueue(built.track).await;
                }
            }
            Ok(_) => {}
            // A stale prefetch must not report on (or count failures for) a
            // playlist that was already stopped or replaced.
            Err(_) if self.state.generation() != generation => {}
            Err(error) => {
                warn!(error = %error, url = %item.url, "playlist track failed");
                let unavailable = error.is_unavailable();
                if unavailable {
                    // Unavailable/private/deleted videos are not transient;
                    // drop them from the queue without counting toward the
                    // consecutive-failure stop threshold.
                    self.state.reset_failures();
                    self.notify(format!(
                        "⚠️ Se omitió la pista no disponible **{}**: {error}",
                        item.title
                    ))
                    .await;
                } else {
                    let failures = self.state.record_failure();
                    if failures >= playlist::MAX_CONSECUTIVE_FAILURES {
                        self.state.clear();
                        self.notify(format!(
                            "⚠️ La playlist se detuvo tras {failures} fallos consecutivos. Último error: {error}"
                        ))
                        .await;
                    } else {
                        self.notify(format!("⚠️ Se omitió **{}**: {error}", item.title))
                            .await;
                    }
                }
            }
        }
    }

    async fn notify(&self, message: String) {
        if let Some(channel_id) = self.state.notify_channel() {
            let msg = serenity::CreateMessage::new().embed(styled_embed(
                "⚠️ Aviso de playlist",
                message,
                COLOR_WARN,
            ));
            if let Err(error) = channel_id.send_message(self.http.clone(), msg).await {
                warn!(error = %error, "failed to send playlist notification");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_playlist_urls() {
        assert!(is_playlist_url(
            "https://www.youtube.com/playlist?list=PL123"
        ));
        assert!(!is_playlist_url("https://www.youtube.com/watch?v=abc"));
        assert!(!is_playlist_url("ytsearch1:lofi"));
    }

    #[test]
    fn keeps_video_urls_that_carry_a_list() {
        assert!(!is_playlist_only_url(
            "https://www.youtube.com/watch?v=abc&list=PL123"
        ));
        assert!(!is_playlist_only_url("https://youtu.be/abc?list=PL123"));
        assert!(!is_playlist_only_url(
            "https://www.youtube.com/shorts/abc?list=PL123"
        ));
    }

    #[test]
    fn detects_playlists_without_a_video() {
        assert!(is_playlist_only_url(
            "https://www.youtube.com/playlist?list=PL123"
        ));
        assert!(is_playlist_only_url(
            "https://www.youtube.com/playlist?list=PL123&si=abc"
        ));
        assert!(is_playlist_only_url(
            "https://www.youtube.com/watch?list=PL123"
        ));
        assert!(!is_playlist_only_url("https://youtu.be/abc"));
    }

    #[test]
    fn detects_only_http_urls() {
        assert!(is_url("https://www.youtube.com/watch?v=abc"));
        assert!(is_url("http://example.com"));
        assert!(!is_url(""));
        assert!(!is_url("ftp://example.com"));
        assert!(!is_url("youtube.com/watch?v=abc"));
        assert!(!is_url("HTTP://EXAMPLE.COM"));
        assert!(!is_url(" https://example.com"));
    }

    #[test]
    fn playlist_detection_requires_a_list_parameter() {
        assert!(is_playlist_url("https://example.com/?list=PL1"));
        assert!(is_playlist_url("https://example.com/?si=abc&list=PL1"));
        assert!(!is_playlist_url("https://example.com/?playlist=PL1"));
        assert!(!is_playlist_url("https://example.com/?mylist=PL1"));
        assert!(!is_playlist_url("https://example.com/?list="));
        assert!(!is_playlist_url("https://example.com/?LIST=PL1"));
        assert!(!is_playlist_url("list=PL1"));
        assert!(!is_playlist_url("https://example.com/list=PL1"));
    }

    #[test]
    fn detects_video_ids_in_supported_url_shapes() {
        assert!(has_video_id("https://youtu.be/abc"));
        assert!(has_video_id("https://youtu.be/abc?t=10"));
        assert!(has_video_id("https://www.youtube.com/shorts/abc"));
        assert!(has_video_id("https://www.youtube.com/watch?v=abc"));
        assert!(has_video_id("https://www.youtube.com/watch?v=abc&list=PL1"));
        assert!(has_video_id("https://www.youtube.com/watch?list=PL1&v=abc"));

        assert!(!has_video_id("https://youtu.be/"));
        assert!(!has_video_id("https://youtu.be/?t=10"));
        assert!(!has_video_id("https://www.youtube.com/shorts/"));
        assert!(!has_video_id("https://www.youtube.com/watch?v="));
        assert!(!has_video_id("https://www.youtube.com/watch?xv=abc"));
        assert!(!has_video_id("https://www.youtube.com/playlist?list=PL1"));
        assert!(!has_video_id("ytsearch1:lofi"));
    }

    #[test]
    fn playlist_only_urls_reject_every_video_shape() {
        assert!(is_playlist_only_url(
            "https://www.youtube.com/watch?list=PL1"
        ));
        assert!(is_playlist_only_url(
            "https://www.youtube.com/watch?v=&list=PL1"
        ));
        assert!(!is_playlist_only_url(
            "https://www.youtube.com/watch?v=abc&list=PL1"
        ));
        assert!(!is_playlist_only_url("https://youtu.be/abc?list=PL1"));
        assert!(!is_playlist_only_url(
            "https://www.youtube.com/shorts/abc?list=PL1"
        ));
        assert!(!is_playlist_only_url("list=PL1"));
    }

    #[test]
    fn formats_durations() {
        assert_eq!(format_duration(Duration::from_secs(59)), "0:59");
        assert_eq!(format_duration(Duration::from_secs(3600)), "1:00:00");
        assert_eq!(format_duration_or_unknown(Duration::ZERO), "desconocida");
    }

    #[test]
    fn formats_duration_boundaries() {
        assert_eq!(format_duration(Duration::ZERO), "0:00");
        assert_eq!(format_duration(Duration::from_secs(60)), "1:00");
        assert_eq!(format_duration(Duration::from_secs(61)), "1:01");
        assert_eq!(format_duration(Duration::from_secs(3599)), "59:59");
        assert_eq!(format_duration(Duration::from_secs(3661)), "1:01:01");
        assert_eq!(format_duration(Duration::from_secs(86399)), "23:59:59");
        assert_eq!(format_duration(Duration::from_secs(360_000)), "100:00:00");
        assert_eq!(
            format_duration(Duration::from_millis(59_900)),
            "0:59",
            "sub-second precision is truncated"
        );
    }

    #[test]
    fn unknown_duration_is_only_the_exact_zero() {
        assert_eq!(format_duration_or_unknown(Duration::ZERO), "desconocida");
        assert_eq!(format_duration_or_unknown(Duration::from_secs(1)), "0:01");
        assert_eq!(
            format_duration_or_unknown(Duration::from_millis(500)),
            "0:00"
        );
    }

    #[test]
    fn formats_uptime_at_every_boundary() {
        assert_eq!(format_uptime(Duration::ZERO), "0m 0s");
        assert_eq!(format_uptime(Duration::from_secs(59)), "0m 59s");
        assert_eq!(format_uptime(Duration::from_secs(60)), "1m 0s");
        assert_eq!(format_uptime(Duration::from_secs(3599)), "59m 59s");
        assert_eq!(format_uptime(Duration::from_secs(3600)), "1h 0m 0s");
        assert_eq!(format_uptime(Duration::from_secs(3661)), "1h 1m 1s");
        assert_eq!(format_uptime(Duration::from_secs(86399)), "23h 59m 59s");
        assert_eq!(format_uptime(Duration::from_secs(86400)), "1d 0h 0m");
        assert_eq!(format_uptime(Duration::from_secs(90061)), "1d 1h 1m");
    }

    #[test]
    fn truncates_status_text_by_characters() {
        assert_eq!(truncate_for_status("", 5), "");
        assert_eq!(truncate_for_status("hola", 4), "hola");
        assert_eq!(truncate_for_status("hola mundo", 4), "hol…");
        assert_eq!(truncate_for_status("abc", 1), "…");
        assert_eq!(truncate_for_status("🎵🎵🎵", 2), "🎵…");
        assert_eq!(
            truncate_for_status("canción", 4),
            "can…",
            "multi-byte chars must not be split"
        );
    }

    #[test]
    fn voice_status_prefixes_and_caps_the_text() {
        assert_eq!(voice_status_text("Song", false), "🎵 Song");
        assert_eq!(voice_status_text("Song", true), "⏸️ Song");

        let playing = voice_status_text(&"x".repeat(600), false);
        assert_eq!(playing.chars().count(), VOICE_STATUS_MAX_CHARS);
        assert!(playing.starts_with("🎵 "));

        let paused = voice_status_text(&"x".repeat(600), true);
        assert_eq!(paused.chars().count(), VOICE_STATUS_MAX_CHARS);
        assert!(paused.starts_with("⏸️ "));
    }
}
