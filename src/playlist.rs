//! Per-guild playlist state and prefetch policy.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use poise::serenity_prelude as serenity;

use crate::ytdlp::PlaylistItem;

pub const DEFAULT_MAX_TRACKS: usize = 50;
pub const HARD_MAX_TRACKS: usize = 100;
pub const MAX_CONSECUTIVE_FAILURES: u32 = 3;
const DEFAULT_PREFETCH_LEAD_SECS: u64 = 30;
const MIN_PREFETCH_LEAD_SECS: u64 = 5;
const MAX_PREFETCH_LEAD_SECS: u64 = 120;

/// Maximum number of tracks queued per playlist, clamped to the hard cap.
pub fn max_tracks() -> usize {
    std::env::var("PLAYLIST_MAX_TRACKS")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .map(|tracks| tracks.clamp(1, HARD_MAX_TRACKS))
        .unwrap_or(DEFAULT_MAX_TRACKS)
}

/// How long before the current track ends the next one is resolved.
pub fn prefetch_lead() -> Duration {
    let secs = std::env::var("PREFETCH_LEAD_SECS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(|secs| secs.clamp(MIN_PREFETCH_LEAD_SECS, MAX_PREFETCH_LEAD_SECS))
        .unwrap_or(DEFAULT_PREFETCH_LEAD_SECS);
    Duration::from_secs(secs)
}

/// Decides whether the next pending track should be resolved and enqueued.
///
/// `queued` counts the current track plus tracks already queued in Songbird.
/// `remaining` is `None` when nothing is playing or the duration is unknown.
pub fn should_prefetch(
    queued: usize,
    remaining: Option<Duration>,
    has_pending: bool,
    lead: Duration,
) -> bool {
    if !has_pending || queued > 1 {
        return false;
    }
    if queued == 0 {
        return true;
    }

    match remaining {
        Some(remaining) => remaining <= lead,
        None => true,
    }
}

/// Playlist state owned by a single guild.
pub struct GuildPlaylist {
    pending: Mutex<VecDeque<PlaylistItem>>,
    prefetching: AtomicBool,
    generation: AtomicU64,
    failures: AtomicU32,
    notify_channel: Mutex<Option<serenity::ChannelId>>,
    voice_channel: Mutex<Option<serenity::ChannelId>>,
}

impl GuildPlaylist {
    pub fn new() -> Self {
        Self {
            pending: Mutex::new(VecDeque::new()),
            prefetching: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            failures: AtomicU32::new(0),
            notify_channel: Mutex::new(None),
            voice_channel: Mutex::new(None),
        }
    }

    pub fn set_notify_channel(&self, channel_id: serenity::ChannelId) {
        *self
            .notify_channel
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(channel_id);
    }

    pub fn notify_channel(&self) -> Option<serenity::ChannelId> {
        *self
            .notify_channel
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_voice_channel(&self, channel_id: serenity::ChannelId) {
        *self
            .voice_channel
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(channel_id);
    }

    pub fn voice_channel(&self) -> Option<serenity::ChannelId> {
        *self
            .voice_channel
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Appends items until `cap` pending tracks are reached; returns how many were accepted.
    pub fn push_all(&self, items: Vec<PlaylistItem>, cap: usize) -> usize {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let room = cap.saturating_sub(pending.len());
        let accepted = room.min(items.len());
        pending.extend(items.into_iter().take(accepted));
        accepted
    }

    pub fn pop_front(&self) -> Option<PlaylistItem> {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
    }

    pub fn snapshot(&self, limit: usize) -> Vec<PlaylistItem> {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .take(limit)
            .cloned()
            .collect()
    }

    pub fn len(&self) -> usize {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    }

    /// Drops all pending tracks and invalidates in-flight prefetches.
    pub fn clear(&self) {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        self.failures.store(0, Ordering::SeqCst);
        self.prefetching.store(false, Ordering::SeqCst);
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub fn is_prefetching(&self) -> bool {
        self.prefetching.load(Ordering::SeqCst)
    }

    /// Claims the prefetch slot; returns `false` if another prefetch is running.
    pub fn try_begin_prefetch(&self) -> bool {
        !self.prefetching.swap(true, Ordering::SeqCst)
    }

    pub fn finish_prefetch(&self) {
        self.prefetching.store(false, Ordering::SeqCst);
    }

    pub fn record_failure(&self) -> u32 {
        self.failures.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn reset_failures(&self) {
        self.failures.store(0, Ordering::SeqCst);
    }

    pub fn failures(&self) -> u32 {
        self.failures.load(Ordering::SeqCst)
    }
}

impl Default for GuildPlaylist {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(title: &str) -> PlaylistItem {
        PlaylistItem {
            title: title.to_string(),
            duration: Duration::from_secs(60),
            url: format!("https://example.com/{title}"),
        }
    }

    #[test]
    fn prefetches_when_nothing_plays() {
        assert!(should_prefetch(0, None, true, Duration::from_secs(30)));
    }

    #[test]
    fn waits_until_the_lead_window() {
        let lead = Duration::from_secs(30);
        assert!(!should_prefetch(
            1,
            Some(Duration::from_secs(31)),
            true,
            lead
        ));
        assert!(should_prefetch(1, Some(lead), true, lead));
        assert!(should_prefetch(1, Some(Duration::from_secs(5)), true, lead));
    }

    #[test]
    fn does_not_look_past_one_queued_track() {
        assert!(!should_prefetch(
            2,
            Some(Duration::from_secs(1)),
            true,
            Duration::from_secs(30)
        ));
    }

    #[test]
    fn nothing_to_do_without_pending() {
        assert!(!should_prefetch(0, None, false, Duration::from_secs(30)));
    }

    #[test]
    fn unknown_duration_prefetches() {
        assert!(should_prefetch(1, None, true, Duration::from_secs(30)));
    }

    #[test]
    fn push_respects_cap() {
        let state = GuildPlaylist::new();
        assert_eq!(state.push_all(vec![item("a"), item("b")], 3), 2);
        assert_eq!(state.push_all(vec![item("c"), item("d")], 3), 1);
        assert_eq!(state.len(), 3);
        assert!(!state.is_empty());
    }

    #[test]
    fn clear_resets_state() {
        let state = GuildPlaylist::new();
        state.push_all(vec![item("a")], 5);
        assert!(state.try_begin_prefetch());
        let generation = state.generation();

        state.clear();

        assert!(state.is_empty());
        assert!(!state.is_prefetching());
        assert_eq!(state.generation(), generation + 1);
    }
}
