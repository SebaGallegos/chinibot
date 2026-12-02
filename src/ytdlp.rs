//! Extracción de metadatos y listas de reproducción mediante `yt-dlp`.

use std::fmt;
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::Value;
use songbird::input::metadata::YoutubeDlOutput;
use tokio::process::Command;
use tokio::sync::Semaphore;
use tracing::warn;

const AUDIO_FORMAT: &str = "ba[abr>0][vcodec=none]/ba/best";
const EXTRACTION_TIMEOUT: Duration = Duration::from_secs(45);
// A 1 GB VM should not run more than two yt-dlp processes at once.
const MAX_CONCURRENT_EXTRACTIONS: usize = 2;
const FALLBACK_ARGS: [&str; 2] = [
    "--extractor-args",
    "youtube:player_client=default,-visionos",
];

/// A track read from a playlist listing, before its stream is resolved.
#[derive(Clone, Debug)]
pub struct PlaylistItem {
    pub title: String,
    pub duration: Duration,
    pub url: String,
}

/// Flat listing of a playlist (no stream URLs resolved).
#[derive(Clone, Debug)]
pub struct FlatPlaylist {
    pub title: Option<String>,
    pub entries: Vec<PlaylistItem>,
    pub reported_total: Option<u64>,
    /// Raw entries dropped because they are unavailable, live or incomplete.
    pub skipped: usize,
}

#[derive(Debug)]
pub enum YtdlpError {
    Spawn(std::io::Error),
    Timeout,
    Status {
        stderr: String,
    },
    Parse(serde_json::Error),
    NoResults,
    EmptyPlaylist,
    Fallback {
        first: Box<YtdlpError>,
        second: Box<YtdlpError>,
    },
}

impl fmt::Display for YtdlpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(err) => write!(f, "could not run yt-dlp: {err}"),
            Self::Timeout => write!(
                f,
                "yt-dlp timed out after {}s",
                EXTRACTION_TIMEOUT.as_secs()
            ),
            Self::Status { stderr } => write!(f, "yt-dlp failed: {stderr}"),
            Self::Parse(err) => write!(f, "could not parse yt-dlp output: {err}"),
            Self::NoResults => write!(f, "yt-dlp returned no results"),
            Self::EmptyPlaylist => write!(f, "the playlist has no playable tracks"),
            Self::Fallback { first, second } => {
                write!(
                    f,
                    "yt-dlp failed with configured clients ({first}) and with defaults ({second})"
                )
            }
        }
    }
}

impl std::error::Error for YtdlpError {}

/// Error fragments that mean the video itself cannot be played without
/// credentials or another region, so it should be dropped from the queue
/// instead of counted as a transient failure.
const UNAVAILABLE_MESSAGES: [&str; 11] = [
    "private video",
    "video unavailable",
    "this video is unavailable",
    "this video has been removed",
    "has been removed by the uploader",
    "no longer available",
    "video is not available",
    "video doesn't exist",
    "members-only",
    "music premium",
    "not made this video available in your country",
];

impl YtdlpError {
    pub fn is_unavailable(&self) -> bool {
        let message = self.to_string().to_lowercase();
        UNAVAILABLE_MESSAGES
            .iter()
            .any(|marker| message.contains(marker))
    }
}

impl From<serde_json::Error> for YtdlpError {
    fn from(err: serde_json::Error) -> Self {
        Self::Parse(err)
    }
}

#[derive(Debug)]
pub struct Extraction<T> {
    pub output: T,
    pub used_fallback: bool,
}

/// Resolves a URL or a `ytsearchN:` target into audio stream metadata.
pub async fn resolve(target: &str) -> Result<Extraction<YoutubeDlOutput>, YtdlpError> {
    let args = vec![
        "-j".to_string(),
        "--no-playlist".to_string(),
        "-f".to_string(),
        AUDIO_FORMAT.to_string(),
        target.to_string(),
    ];

    let (stdout, used_fallback) = run_with_fallback(args).await?;
    Ok(Extraction {
        output: parse_single(&stdout)?,
        used_fallback,
    })
}

/// Reads up to `max_entries` entries of a playlist without resolving streams.
pub async fn flat_playlist(
    url: &str,
    max_entries: usize,
) -> Result<Extraction<FlatPlaylist>, YtdlpError> {
    let limit = max_entries.clamp(1, 100);
    let args = vec![
        "-J".to_string(),
        "--flat-playlist".to_string(),
        "--yes-playlist".to_string(),
        "--ignore-errors".to_string(),
        "--playlist-end".to_string(),
        limit.to_string(),
        url.to_string(),
    ];

    let (stdout, used_fallback) = run_with_fallback(args).await?;
    Ok(Extraction {
        output: parse_flat_playlist(&stdout)?,
        used_fallback,
    })
}

/// Runs yt-dlp and retries with the default clients when the configured
/// extractor client (e.g. `visionos`) fails.
async fn run_with_fallback(args: Vec<String>) -> Result<(Vec<u8>, bool), YtdlpError> {
    match run(&args).await {
        Ok(stdout) => Ok((stdout, false)),
        Err(first) => {
            warn!(
                error = %first,
                "yt-dlp extraction failed with the configured clients; retrying with default clients"
            );
            let mut retry = FALLBACK_ARGS
                .iter()
                .map(|arg| (*arg).to_string())
                .collect::<Vec<_>>();
            retry.extend(args);

            run(&retry)
                .await
                .map(|stdout| (stdout, true))
                .map_err(|second| YtdlpError::Fallback {
                    first: Box::new(first),
                    second: Box::new(second),
                })
        }
    }
}

fn extraction_permits() -> &'static Semaphore {
    static PERMITS: OnceLock<Semaphore> = OnceLock::new();
    PERMITS.get_or_init(|| Semaphore::new(MAX_CONCURRENT_EXTRACTIONS))
}

async fn run(args: &[String]) -> Result<Vec<u8>, YtdlpError> {
    // The semaphore is never closed, so a failed acquire can only mean the
    // runtime is shutting down; in that case let the caller proceed.
    let _permit = extraction_permits().acquire().await.ok();

    let mut command = Command::new("yt-dlp");
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let output = match tokio::time::timeout(EXTRACTION_TIMEOUT, command.output()).await {
        Err(_) => return Err(YtdlpError::Timeout),
        Ok(Err(err)) => return Err(YtdlpError::Spawn(err)),
        Ok(Ok(output)) => output,
    };

    if !output.status.success() {
        return Err(YtdlpError::Status {
            stderr: summarize_stderr(&output.stderr),
        });
    }

    Ok(output.stdout)
}

fn summarize_stderr(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let lines = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>();
    let tail = lines
        .iter()
        .rev()
        .take(5)
        .rev()
        .copied()
        .collect::<Vec<_>>();
    if tail.is_empty() {
        "unknown error".to_string()
    } else {
        tail.join(" | ")
    }
}

fn parse_single(stdout: &[u8]) -> Result<YoutubeDlOutput, YtdlpError> {
    let mut results = stdout
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(serde_json::from_slice::<YoutubeDlOutput>)
        .collect::<Result<Vec<_>, _>>()?;

    if results.is_empty() {
        return Err(YtdlpError::NoResults);
    }
    Ok(results.remove(0))
}

fn parse_flat_playlist(stdout: &[u8]) -> Result<FlatPlaylist, YtdlpError> {
    let root: Value = serde_json::from_slice(stdout)?;

    let title = root
        .get("title")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let reported_total = root
        .get("playlist_count")
        .and_then(Value::as_u64)
        .or_else(|| root.get("n_entries").and_then(Value::as_u64));

    let raw_entries: Vec<&Value> = match root.get("entries").and_then(Value::as_array) {
        Some(entries) => entries.iter().collect(),
        None => vec![&root],
    };
    let entries: Vec<PlaylistItem> = raw_entries
        .iter()
        .filter_map(|entry| entry_from_value(entry))
        .collect();
    let skipped = raw_entries.len() - entries.len();

    if entries.is_empty() {
        return Err(YtdlpError::EmptyPlaylist);
    }

    Ok(FlatPlaylist {
        title,
        entries,
        reported_total,
        skipped,
    })
}

/// Availability values that mean the video cannot be played with this bot.
const UNAVAILABLE_AVAILABILITY: [&str; 4] =
    ["private", "premium_only", "subscriber_only", "needs_auth"];

/// Placeholder titles YouTube uses when it cannot recover the real metadata.
const UNAVAILABLE_TITLE_MARKERS: [&str; 10] = [
    "[private video]",
    "[deleted video]",
    "[unavailable video]",
    "[video unavailable]",
    "[video privado]",
    "[vídeo privado]",
    "[video eliminado]",
    "[vídeo eliminado]",
    "[video no disponible]",
    "[vídeo no disponible]",
];

fn entry_from_value(value: &Value) -> Option<PlaylistItem> {
    let object = value.as_object()?;

    if is_unavailable(object) {
        return None;
    }

    let url = object
        .get("webpage_url")
        .and_then(Value::as_str)
        .filter(|url| url.starts_with("http"))
        .or_else(|| {
            object
                .get("url")
                .and_then(Value::as_str)
                .filter(|url| url.starts_with("http"))
        })
        .map(ToOwned::to_owned)
        .or_else(|| {
            object
                .get("id")
                .and_then(Value::as_str)
                .map(|id| format!("https://www.youtube.com/watch?v={id}"))
        })?;

    // Playable playlist entries always carry a title. YouTube leaves it null
    // for private/deleted videos, which only expose an id and a thumbnail.
    let title = object
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())?;

    let duration = object
        .get("duration")
        .and_then(Value::as_f64)
        .filter(|secs| secs.is_finite() && *secs >= 0.0)
        .map(Duration::from_secs_f64)
        .unwrap_or_default();

    Some(PlaylistItem {
        title: title.to_string(),
        duration,
        url,
    })
}

fn is_unavailable(object: &serde_json::Map<String, Value>) -> bool {
    if object
        .get("availability")
        .and_then(Value::as_str)
        .is_some_and(|state| UNAVAILABLE_AVAILABILITY.contains(&state))
    {
        return true;
    }

    // Live and upcoming streams break the prefetch timing model.
    if object.get("is_live").and_then(Value::as_bool) == Some(true)
        || matches!(
            object.get("live_status").and_then(Value::as_str),
            Some("is_live" | "is_upcoming")
        )
    {
        return true;
    }

    object
        .get("title")
        .and_then(Value::as_str)
        .map(|title| {
            let title = title.trim().to_lowercase();
            UNAVAILABLE_TITLE_MARKERS
                .iter()
                .any(|marker| title.starts_with(marker))
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playlist(entries: &str) -> String {
        format!(r#"{{"_type": "playlist", "entries": [{entries}]}}"#)
    }

    fn parse(json: &str) -> FlatPlaylist {
        parse_flat_playlist(json.as_bytes()).expect("playlist should parse")
    }

    #[test]
    fn parses_flat_playlist_and_skips_unavailable() {
        let json = br#"{
            "_type": "playlist",
            "title": "Mix",
            "playlist_count": 3,
            "entries": [
                {"id": "a", "title": "A", "duration": 210.5, "url": "https://www.youtube.com/watch?v=a"},
                null,
                {"id": "b", "title": "B", "url": "https://youtu.be/b", "is_live": false}
            ]
        }"#;

        let list = parse_flat_playlist(json).expect("playlist should parse");
        assert_eq!(list.title.as_deref(), Some("Mix"));
        assert_eq!(list.entries.len(), 2);
        assert_eq!(list.entries[0].url, "https://www.youtube.com/watch?v=a");
        assert_eq!(list.entries[1].url, "https://youtu.be/b");
        assert_eq!(list.entries[0].duration, Duration::from_secs_f64(210.5));
        assert_eq!(list.reported_total, Some(3));
        assert_eq!(list.skipped, 1);
    }

    #[test]
    fn builds_watch_url_from_id() {
        let json = br#"{"_type": "playlist", "entries": [{"id": "abc", "title": "T"}]}"#;
        let list = parse_flat_playlist(json).expect("playlist should parse");
        assert_eq!(list.entries[0].url, "https://www.youtube.com/watch?v=abc");
    }

    #[test]
    fn skips_live_entries() {
        let json = br#"{"_type": "playlist", "entries": [
            {"id": "live", "title": "L", "is_live": true},
            {"id": "upcoming", "title": "U", "live_status": "is_upcoming"},
            {"id": "ok", "title": "O"}
        ]}"#;
        let list = parse_flat_playlist(json).expect("playlist should parse");
        assert_eq!(list.entries.len(), 1);
        assert_eq!(list.entries[0].title, "O");
        assert_eq!(list.skipped, 2);
    }

    #[test]
    fn skips_unavailable_private_and_deleted_entries() {
        let json = br#"{"_type": "playlist", "entries": [
            {"id": "priv", "title": null, "url": "https://www.youtube.com/watch?v=priv"},
            {"id": "del", "title": "[Deleted video]", "url": "https://www.youtube.com/watch?v=del"},
            {"id": "pvt", "title": "[Private video]", "url": "https://www.youtube.com/watch?v=pvt"},
            {"id": "auth", "title": "Members", "availability": "subscriber_only", "url": "https://www.youtube.com/watch?v=auth"},
            {"id": "ok", "title": "Playable", "url": "https://www.youtube.com/watch?v=ok"}
        ]}"#;
        let list = parse_flat_playlist(json).expect("playlist should parse");
        assert_eq!(list.entries.len(), 1);
        assert_eq!(list.entries[0].title, "Playable");
        assert_eq!(list.skipped, 4);
    }

    #[test]
    fn detects_unavailable_errors() {
        let err = YtdlpError::Status {
            stderr: "ERROR: [youtube] abc: Video unavailable. This video is no longer available"
                .to_string(),
        };
        assert!(err.is_unavailable());

        let err = YtdlpError::Status {
            stderr: "ERROR: [youtube] abc: Private video. Sign in if you've been granted access"
                .to_string(),
        };
        assert!(err.is_unavailable());

        let err = YtdlpError::Status {
            stderr: "ERROR: [youtube] abc: Unable to extract uploader id".to_string(),
        };
        assert!(!err.is_unavailable());
    }

    #[test]
    fn rejects_empty_playlist() {
        let json = br#"{"_type": "playlist", "title": "Empty", "entries": []}"#;
        assert!(matches!(
            parse_flat_playlist(json),
            Err(YtdlpError::EmptyPlaylist)
        ));
    }

    #[test]
    fn accepts_single_video_json() {
        let json = br#"{"id": "v", "title": "One", "webpage_url": "https://www.youtube.com/watch?v=v", "duration": 100}"#;
        let list = parse_flat_playlist(json).expect("video should parse");
        assert_eq!(list.entries.len(), 1);
        assert_eq!(list.entries[0].url, "https://www.youtube.com/watch?v=v");
    }

    #[test]
    fn parses_single_result_lines() {
        let json = b"{\"url\": \"https://stream\", \"title\": \"Song\", \"duration\": 180.0}\n";
        let output = parse_single(json).expect("result should parse");
        assert_eq!(output.url, "https://stream");
        assert_eq!(output.title.as_deref(), Some("Song"));
    }

    #[test]
    fn parse_single_takes_the_first_result_and_ignores_blank_lines() {
        let json = b"\n{\"url\": \"https://a\", \"title\": \"A\"}\n{\"url\": \"https://b\"}\n\n";
        let output = parse_single(json).expect("result should parse");
        assert_eq!(output.url, "https://a");
    }

    #[test]
    fn parse_single_without_output_is_no_results() {
        assert!(matches!(parse_single(b""), Err(YtdlpError::NoResults)));
        assert!(matches!(parse_single(b"\n\n"), Err(YtdlpError::NoResults)));
    }

    #[test]
    fn parse_single_surfaces_parse_errors() {
        assert!(matches!(
            parse_single(b"not json"),
            Err(YtdlpError::Parse(_))
        ));
        assert!(matches!(
            parse_single(br#"{"title": "missing url"}"#),
            Err(YtdlpError::Parse(_))
        ));
    }

    #[test]
    fn parse_single_keeps_optional_fields() {
        let json = br#"{"url": "https://stream", "webpage_url": "https://page", "duration": 12.5}"#;
        let output = parse_single(json).expect("result should parse");
        assert_eq!(output.webpage_url.as_deref(), Some("https://page"));
        assert_eq!(output.duration, Some(12.5));
        assert!(output.title.is_none());
    }

    #[test]
    fn flat_playlist_reports_playlist_count() {
        let json = r#"{"_type": "playlist", "playlist_count": 3, "n_entries": 9, "entries": [{"id": "a", "title": "A"}]}"#;
        assert_eq!(parse(json).reported_total, Some(3));
    }

    #[test]
    fn flat_playlist_falls_back_to_n_entries() {
        let json =
            r#"{"_type": "playlist", "n_entries": 7, "entries": [{"id": "a", "title": "A"}]}"#;
        assert_eq!(parse(json).reported_total, Some(7));
    }

    #[test]
    fn flat_playlist_without_totals_reports_none() {
        let json = r#"{"_type": "playlist", "entries": [{"id": "a", "title": "A"}]}"#;
        let list = parse(json);
        assert_eq!(list.reported_total, None);
        assert_eq!(list.title, None);
    }

    #[test]
    fn flat_playlist_treats_null_entries_as_a_single_video() {
        let json = r#"{"_type": "playlist", "id": "solo", "title": "Solo", "entries": null}"#;
        let list = parse(json);
        assert_eq!(list.entries.len(), 1);
        assert_eq!(list.entries[0].title, "Solo");
        assert_eq!(list.entries[0].url, "https://www.youtube.com/watch?v=solo");
        assert_eq!(list.skipped, 0);
    }

    #[test]
    fn entry_duration_edges() {
        let json = playlist(
            r#"
            {"id": "none", "title": "None"},
            {"id": "null", "title": "Null", "duration": null},
            {"id": "negative", "title": "Negative", "duration": -5},
            {"id": "fraction", "title": "Fraction", "duration": 0.5}
        "#,
        );
        let list = parse(&json);
        assert_eq!(list.entries[0].duration, Duration::ZERO);
        assert_eq!(list.entries[1].duration, Duration::ZERO);
        assert_eq!(list.entries[2].duration, Duration::ZERO);
        assert_eq!(list.entries[3].duration, Duration::from_secs_f64(0.5));
    }

    #[test]
    fn entry_url_prefers_webpage_url_then_url_then_id() {
        let json = playlist(
            r#"
            {"id": "a", "title": "A", "webpage_url": "https://web/a", "url": "https://cdn/a"},
            {"id": "b", "title": "B", "url": "https://cdn/b"},
            {"id": "c", "title": "C", "webpage_url": "not-a-url"},
            {"id": "d", "title": "D", "webpage_url": "ftp://web/d", "url": "ftp://cdn/d"},
            {"title": "E", "url": "https://cdn/e"}
        "#,
        );
        let list = parse(&json);
        assert_eq!(list.entries[0].url, "https://web/a");
        assert_eq!(list.entries[1].url, "https://cdn/b");
        assert_eq!(list.entries[2].url, "https://www.youtube.com/watch?v=c");
        assert_eq!(list.entries[3].url, "https://www.youtube.com/watch?v=d");
        assert_eq!(list.entries[4].url, "https://cdn/e");
        assert_eq!(list.skipped, 0);
    }

    #[test]
    fn entry_titles_are_trimmed() {
        let json = playlist(r#"{"id": "a", "title": "  Song  "}"#);
        assert_eq!(parse(&json).entries[0].title, "Song");
    }

    #[test]
    fn entry_without_a_usable_title_is_skipped() {
        let json = playlist(
            r#"
            {"id": "blank", "title": "   "},
            {"id": "empty", "title": ""},
            {"id": "null", "title": null},
            {"id": "ok", "title": "Ok"}
        "#,
        );
        let list = parse(&json);
        assert_eq!(list.entries.len(), 1);
        assert_eq!(list.skipped, 3);
    }

    #[test]
    fn entry_without_any_url_is_skipped() {
        let json = playlist(r#"{"title": "No url"}"#);
        assert!(matches!(
            parse_flat_playlist(json.as_bytes()),
            Err(YtdlpError::EmptyPlaylist)
        ));
    }

    #[test]
    fn skips_every_unavailable_availability_state() {
        let entries = UNAVAILABLE_AVAILABILITY
            .iter()
            .map(|state| format!(r#"{{"id": "{state}", "title": "T", "availability": "{state}"}}"#))
            .collect::<Vec<_>>()
            .join(",");
        let json = playlist(&entries);
        assert!(matches!(
            parse_flat_playlist(json.as_bytes()),
            Err(YtdlpError::EmptyPlaylist)
        ));
    }

    #[test]
    fn keeps_public_availability() {
        let json = playlist(r#"{"id": "a", "title": "A", "availability": "public"}"#);
        assert_eq!(parse(&json).entries.len(), 1);
    }

    #[test]
    fn unavailable_title_markers_match_as_case_insensitive_prefixes() {
        for marker in UNAVAILABLE_TITLE_MARKERS {
            let json = playlist(&format!(
                r#"{{"id": "x", "title": "{}", "url": "https://x"}}"#,
                marker.to_uppercase()
            ));
            assert!(
                matches!(
                    parse_flat_playlist(json.as_bytes()),
                    Err(YtdlpError::EmptyPlaylist)
                ),
                "title marker {marker} should be skipped"
            );
        }
    }

    #[test]
    fn unavailable_title_markers_do_not_match_in_the_middle() {
        let json = playlist(r#"{"id": "a", "title": "My [Deleted video] cover"}"#);
        assert_eq!(parse(&json).entries.len(), 1);
    }

    #[test]
    fn skips_non_object_entries_and_counts_them() {
        let json = playlist(
            r#"
            "just a string",
            42,
            null,
            ["nested"],
            {"id": "ok", "title": "Ok", "duration": 1}
        "#,
        );
        let list = parse(&json);
        assert_eq!(list.entries.len(), 1);
        assert_eq!(list.entries[0].title, "Ok");
        assert_eq!(list.skipped, 4);
    }

    #[test]
    fn playlist_with_only_unavailable_entries_is_empty() {
        let json = playlist(
            r#"
            {"id": "live", "title": "Live", "is_live": true},
            {"id": "locked", "title": "Locked", "availability": "premium_only"},
            {"id": "gone", "title": "[Video unavailable]"}
        "#,
        );
        assert!(matches!(
            parse_flat_playlist(json.as_bytes()),
            Err(YtdlpError::EmptyPlaylist)
        ));
    }

    #[test]
    fn was_live_entries_are_playable() {
        let json = playlist(
            r#"{"id": "a", "title": "Archive", "live_status": "was_live", "is_live": false}"#,
        );
        assert_eq!(parse(&json).entries.len(), 1);
    }

    #[test]
    fn flags_every_unavailable_error_marker() {
        for marker in UNAVAILABLE_MESSAGES {
            let err = YtdlpError::Status {
                stderr: format!("ERROR: {}", marker.to_uppercase()),
            };
            assert!(
                err.is_unavailable(),
                "error marker {marker} should be unavailable"
            );
        }
    }

    #[test]
    fn transient_errors_are_not_unavailable() {
        for message in [
            "HTTP Error 403: Forbidden",
            "Sign in to confirm you're not a bot",
            "Unable to download webpage: timed out",
            "Unable to extract uploader id",
        ] {
            let err = YtdlpError::Status {
                stderr: message.to_string(),
            };
            assert!(!err.is_unavailable(), "{message} should be transient");
        }
    }

    #[test]
    fn summarizes_only_the_last_five_non_empty_lines() {
        assert_eq!(
            summarize_stderr(b"l1\nl2\nl3\nl4\nl5\nl6\nl7\n"),
            "l3 | l4 | l5 | l6 | l7"
        );
        assert_eq!(summarize_stderr(b"only"), "only");
        assert_eq!(summarize_stderr(b"  spaced  "), "  spaced  ");
    }

    #[test]
    fn summarizes_empty_stderr_as_unknown() {
        assert_eq!(summarize_stderr(b""), "unknown error");
        assert_eq!(summarize_stderr(b"\n \n\t\n"), "unknown error");
    }

    #[test]
    fn error_messages_are_actionable() {
        assert!(YtdlpError::Timeout.to_string().contains("45s"));
        assert_eq!(
            YtdlpError::NoResults.to_string(),
            "yt-dlp returned no results"
        );
        assert_eq!(
            YtdlpError::EmptyPlaylist.to_string(),
            "the playlist has no playable tracks"
        );

        let fallback = YtdlpError::Fallback {
            first: Box::new(YtdlpError::NoResults),
            second: Box::new(YtdlpError::Timeout),
        };
        let message = fallback.to_string();
        assert!(message.contains("configured clients"));
        assert!(message.contains("no results"));
        assert!(message.contains("timed out"));
    }
}
