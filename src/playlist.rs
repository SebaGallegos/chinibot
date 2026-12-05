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
    parse_max_tracks(std::env::var("PLAYLIST_MAX_TRACKS").ok().as_deref())
}

fn parse_max_tracks(raw: Option<&str>) -> usize {
    raw.and_then(|value| value.trim().parse::<usize>().ok())
        .map(|tracks| tracks.clamp(1, HARD_MAX_TRACKS))
        .unwrap_or(DEFAULT_MAX_TRACKS)
}

/// How long before the current track ends the next one is resolved.
pub fn prefetch_lead() -> Duration {
    Duration::from_secs(parse_prefetch_lead_secs(
        std::env::var("PREFETCH_LEAD_SECS").ok().as_deref(),
    ))
}

fn parse_prefetch_lead_secs(raw: Option<&str>) -> u64 {
    raw.and_then(|value| value.trim().parse::<u64>().ok())
        .map(|secs| secs.clamp(MIN_PREFETCH_LEAD_SECS, MAX_PREFETCH_LEAD_SECS))
        .unwrap_or(DEFAULT_PREFETCH_LEAD_SECS)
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

    /// Shuffles pending (not yet resolved) tracks in place. Returns the number of shuffled tracks.
    pub fn shuffle(&self) -> usize {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let len = pending.len();
        if len > 1 {
            let slice = pending.make_contiguous();
            fastrand::shuffle(slice);
        }
        len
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
    use std::sync::{Arc, Barrier};

    use super::*;

    fn item(title: &str) -> PlaylistItem {
        PlaylistItem {
            title: title.to_string(),
            duration: Duration::from_secs(60),
            url: format!("https://example.com/{title}"),
        }
    }

    fn snapshot_titles(state: &GuildPlaylist) -> Vec<String> {
        state
            .snapshot(usize::MAX)
            .into_iter()
            .map(|item| item.title)
            .collect()
    }

    #[test]
    fn max_tracks_falls_back_to_the_default() {
        assert_eq!(parse_max_tracks(None), DEFAULT_MAX_TRACKS);
        assert_eq!(parse_max_tracks(Some("")), DEFAULT_MAX_TRACKS);
        assert_eq!(parse_max_tracks(Some("  ")), DEFAULT_MAX_TRACKS);
        assert_eq!(parse_max_tracks(Some("abc")), DEFAULT_MAX_TRACKS);
        assert_eq!(parse_max_tracks(Some("-5")), DEFAULT_MAX_TRACKS);
        assert_eq!(parse_max_tracks(Some("25.0")), DEFAULT_MAX_TRACKS);
    }

    #[test]
    fn max_tracks_clamps_to_the_supported_range() {
        assert_eq!(parse_max_tracks(Some("0")), 1);
        assert_eq!(parse_max_tracks(Some("1")), 1);
        assert_eq!(parse_max_tracks(Some(" 25 ")), 25);
        assert_eq!(parse_max_tracks(Some("100")), HARD_MAX_TRACKS);
        assert_eq!(parse_max_tracks(Some("101")), HARD_MAX_TRACKS);
        assert_eq!(parse_max_tracks(Some("999999")), HARD_MAX_TRACKS);
    }

    #[test]
    fn prefetch_lead_falls_back_to_the_default() {
        let default = Duration::from_secs(DEFAULT_PREFETCH_LEAD_SECS);
        assert_eq!(parse_prefetch_lead_secs(None), default.as_secs());
        assert_eq!(parse_prefetch_lead_secs(Some("")), default.as_secs());
        assert_eq!(parse_prefetch_lead_secs(Some("abc")), default.as_secs());
        assert_eq!(parse_prefetch_lead_secs(Some("-1")), default.as_secs());
        assert_eq!(parse_prefetch_lead_secs(Some("1.5")), default.as_secs());
    }

    #[test]
    fn prefetch_lead_clamps_to_the_supported_range() {
        assert_eq!(parse_prefetch_lead_secs(Some("0")), MIN_PREFETCH_LEAD_SECS);
        assert_eq!(parse_prefetch_lead_secs(Some("5")), MIN_PREFETCH_LEAD_SECS);
        assert_eq!(parse_prefetch_lead_secs(Some(" 45 ")), 45);
        assert_eq!(
            parse_prefetch_lead_secs(Some("120")),
            MAX_PREFETCH_LEAD_SECS
        );
        assert_eq!(
            parse_prefetch_lead_secs(Some("121")),
            MAX_PREFETCH_LEAD_SECS
        );
        assert_eq!(
            parse_prefetch_lead_secs(Some("3600")),
            MAX_PREFETCH_LEAD_SECS
        );
    }

    #[test]
    fn prefetches_when_nothing_plays() {
        assert!(should_prefetch(0, None, true, Duration::from_secs(30)));
        assert!(should_prefetch(
            0,
            Some(Duration::ZERO),
            true,
            Duration::from_secs(30)
        ));
        assert!(should_prefetch(
            0,
            Some(Duration::from_secs(600)),
            true,
            Duration::from_secs(30)
        ));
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
    fn does_not_prefetch_one_nanosecond_before_the_lead_window() {
        let lead = Duration::from_secs(30);
        assert!(!should_prefetch(
            1,
            Some(lead + Duration::from_nanos(1)),
            true,
            lead
        ));
        assert!(should_prefetch(
            1,
            Some(lead - Duration::from_nanos(1)),
            true,
            lead
        ));
    }

    #[test]
    fn does_not_look_past_one_queued_track() {
        assert!(!should_prefetch(
            2,
            Some(Duration::from_secs(1)),
            true,
            Duration::from_secs(30)
        ));
        assert!(!should_prefetch(2, None, true, Duration::from_secs(30)));
        assert!(!should_prefetch(3, None, true, Duration::from_secs(30)));
    }

    #[test]
    fn nothing_to_do_without_pending() {
        let lead = Duration::from_secs(30);
        assert!(!should_prefetch(0, None, false, lead));
        assert!(!should_prefetch(0, Some(Duration::ZERO), false, lead));
        assert!(!should_prefetch(1, Some(Duration::ZERO), false, lead));
        assert!(!should_prefetch(2, None, false, lead));
    }

    #[test]
    fn unknown_duration_prefetches() {
        assert!(should_prefetch(1, None, true, Duration::from_secs(30)));
    }

    #[test]
    fn zero_lead_still_waits_for_the_track_to_end() {
        assert!(should_prefetch(
            1,
            Some(Duration::ZERO),
            true,
            Duration::ZERO
        ));
        assert!(!should_prefetch(
            1,
            Some(Duration::from_nanos(1)),
            true,
            Duration::ZERO
        ));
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
    fn push_accepts_nothing_when_full_or_the_cap_is_zero() {
        let state = GuildPlaylist::new();
        assert_eq!(state.push_all(vec![item("a")], 0), 0);
        assert_eq!(state.len(), 0);

        assert_eq!(state.push_all(vec![item("a")], 1), 1);
        assert_eq!(state.push_all(vec![item("b"), item("c")], 1), 0);
        assert_eq!(snapshot_titles(&state), vec!["a"]);
    }

    #[test]
    fn push_with_empty_input_is_a_noop() {
        let state = GuildPlaylist::new();
        assert_eq!(state.push_all(Vec::new(), 5), 0);
        assert!(state.is_empty());
    }

    #[test]
    fn pop_front_returns_tracks_in_order() {
        let state = GuildPlaylist::new();
        state.push_all(vec![item("a"), item("b"), item("c")], 10);

        assert_eq!(
            state.pop_front().map(|item| item.title),
            Some("a".to_string())
        );
        assert_eq!(
            state.pop_front().map(|item| item.title),
            Some("b".to_string())
        );
        assert_eq!(state.len(), 1);
        assert_eq!(
            state.pop_front().map(|item| item.title),
            Some("c".to_string())
        );
        assert!(state.is_empty());
    }

    #[test]
    fn pop_front_on_empty_queue_is_none() {
        assert!(GuildPlaylist::new().pop_front().is_none());
    }

    #[test]
    fn snapshot_does_not_drain_and_honors_the_limit() {
        let state = GuildPlaylist::new();
        state.push_all(vec![item("a"), item("b"), item("c")], 10);

        assert_eq!(state.snapshot(2).len(), 2);
        assert_eq!(state.snapshot(usize::MAX).len(), 3);
        assert_eq!(state.len(), 3);
    }

    #[test]
    fn snapshot_limit_zero_is_empty() {
        let state = GuildPlaylist::new();
        state.push_all(vec![item("a")], 10);
        assert!(state.snapshot(0).is_empty());
        assert_eq!(state.len(), 1);
    }

    #[test]
    fn clear_resets_state() {
        let state = GuildPlaylist::new();
        state.push_all(vec![item("a")], 5);
        assert!(state.try_begin_prefetch());
        state.record_failure();
        let generation = state.generation();

        state.clear();

        assert!(state.is_empty());
        assert!(!state.is_prefetching());
        assert_eq!(state.failures(), 0);
        assert_eq!(state.generation(), generation + 1);
    }

    #[test]
    fn generation_advances_on_every_clear() {
        let state = GuildPlaylist::new();
        let initial = state.generation();
        state.clear();
        state.clear();
        assert_eq!(state.generation(), initial + 2);
    }

    #[test]
    fn prefetch_slot_is_exclusive_and_reusable() {
        let state = GuildPlaylist::new();
        assert!(!state.is_prefetching());

        assert!(state.try_begin_prefetch());
        assert!(state.is_prefetching());
        assert!(!state.try_begin_prefetch());

        state.finish_prefetch();
        assert!(!state.is_prefetching());
        assert!(state.try_begin_prefetch());
    }

    #[test]
    fn clear_releases_a_stuck_prefetch_slot() {
        let state = GuildPlaylist::new();
        assert!(state.try_begin_prefetch());
        state.clear();
        assert!(!state.is_prefetching());
        assert!(state.try_begin_prefetch());
    }

    #[test]
    fn failure_counter_accumulates_and_resets() {
        let state = GuildPlaylist::new();
        assert_eq!(state.failures(), 0);
        assert_eq!(state.record_failure(), 1);
        assert_eq!(state.record_failure(), 2);
        assert_eq!(state.record_failure(), MAX_CONSECUTIVE_FAILURES);
        assert_eq!(state.failures(), MAX_CONSECUTIVE_FAILURES);

        state.reset_failures();
        assert_eq!(state.failures(), 0);
        assert_eq!(state.record_failure(), 1);
    }

    #[test]
    fn channels_start_empty_and_remember_the_last_value() {
        let state = GuildPlaylist::new();
        assert_eq!(state.notify_channel(), None);
        assert_eq!(state.voice_channel(), None);

        state.set_notify_channel(serenity::ChannelId::new(10));
        state.set_voice_channel(serenity::ChannelId::new(20));
        assert_eq!(state.notify_channel(), Some(serenity::ChannelId::new(10)));
        assert_eq!(state.voice_channel(), Some(serenity::ChannelId::new(20)));

        state.set_notify_channel(serenity::ChannelId::new(11));
        assert_eq!(state.notify_channel(), Some(serenity::ChannelId::new(11)));
        assert_eq!(state.voice_channel(), Some(serenity::ChannelId::new(20)));
    }

    #[test]
    fn concurrent_push_never_exceeds_the_cap() {
        let state = Arc::new(GuildPlaylist::new());
        let cap = 20;
        let workers = 8;
        let per_worker = 10;

        let handles = (0..workers)
            .map(|worker| {
                let state = Arc::clone(&state);
                std::thread::spawn(move || {
                    let items = (0..per_worker)
                        .map(|index| item(&format!("{worker}-{index}")))
                        .collect();
                    state.push_all(items, cap)
                })
            })
            .collect::<Vec<_>>();

        let accepted = handles
            .into_iter()
            .map(|handle| handle.join().expect("worker should not panic"))
            .sum::<usize>();

        assert_eq!(accepted, cap);
        assert_eq!(state.len(), cap);
    }

    #[test]
    fn only_one_thread_claims_the_prefetch_slot() {
        let state = Arc::new(GuildPlaylist::new());
        let barrier = Arc::new(Barrier::new(8));
        let claimed = Arc::new(AtomicU32::new(0));

        let handles = (0..8)
            .map(|_| {
                let state = Arc::clone(&state);
                let barrier = Arc::clone(&barrier);
                let claimed = Arc::clone(&claimed);
                std::thread::spawn(move || {
                    barrier.wait();
                    if state.try_begin_prefetch() {
                        claimed.fetch_add(1, Ordering::SeqCst);
                    }
                })
            })
            .collect::<Vec<_>>();

        for handle in handles {
            handle.join().expect("worker should not panic");
        }

        assert_eq!(claimed.load(Ordering::SeqCst), 1);
        assert!(state.is_prefetching());
    }
}
