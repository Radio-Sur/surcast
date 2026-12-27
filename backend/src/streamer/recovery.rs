//! When a station whose playback broke down starts again, and with what. Only
//! keeps count; `controller.rs` acts on it.

use std::time::Duration;

use tokio::time::Instant;
use uuid::Uuid;

/// Seconds. The last one applies from then on.
const DELAYS: [u64; 6] = [1, 2, 5, 10, 30, 60];
/// After this much playback the next failure is a first one again.
const UNDISTURBED: Duration = Duration::from_secs(60);
/// For a start that cannot happen yet.
const POSTPONED: Duration = Duration::from_secs(1);

pub(super) struct Failure {
    pub delay: Duration,
    /// Playback has worked since the failure before.
    pub is_new: bool,
}

#[derive(Default)]
pub(super) struct Recovery {
    /// Without enough playback in between.
    failures: usize,
    playing_since: Option<Instant>,
    retry_at: Option<Instant>,
    /// Set from a failure until something plays, whoever starts it.
    is_down: bool,
    /// What was on air, or about to be, at the last failure.
    failed_item: Option<Uuid>,
    /// It was so twice in a row or cannot be decoded, and has to make room for
    /// the next one.
    pass_over: Option<Uuid>,
}

impl Recovery {
    pub fn failed(&mut self, now: Instant, item: Option<Uuid>) -> Failure {
        self.interrupted(now);
        let delay = Duration::from_secs(DELAYS[self.failures.min(DELAYS.len() - 1)]);
        self.failures = self.failures.saturating_add(1);
        self.retry_at = Some(now + delay);
        if item.is_some() && item == self.failed_item {
            self.pass_over = self.failed_item.take();
        } else {
            self.failed_item = item;
        }
        Failure {
            delay,
            is_new: !std::mem::replace(&mut self.is_down, true),
        }
    }

    /// A start failed because of the item behind the one it began with, which
    /// is left out from now on. The next one need not wait long, and there is
    /// an end to this: every time one item fewer is left.
    pub fn failed_behind(&mut self, now: Instant) -> Failure {
        self.interrupted(now);
        let delay = Duration::from_secs(DELAYS[0]);
        self.retry_at = Some(now + delay);
        self.failed_item = None;
        Failure {
            delay,
            is_new: !std::mem::replace(&mut self.is_down, true),
        }
    }

    /// The last failure turns out to be one of [`Self::failed_behind`].
    pub fn acquit_item(&mut self, now: Instant) {
        self.failed_item = None;
        self.pass_over = None;
        if let Some(at) = &mut self.retry_at {
            self.failures = self.failures.saturating_sub(1);
            *at = (*at).min(now + Duration::from_secs(DELAYS[0]));
        }
    }

    /// Something plays. Whether this ends a failure.
    pub fn playing(&mut self, now: Instant) -> bool {
        self.retry_at = None;
        self.playing_since.get_or_insert(now);
        std::mem::take(&mut self.is_down)
    }

    /// Playback ended, or somebody decided something else than to wait for the
    /// next attempt, which is off.
    pub fn interrupted(&mut self, now: Instant) {
        self.retry_at = None;
        let played = self.playing_since.take().map(|since| now.duration_since(since));
        if played.is_some_and(|played| played >= UNDISTURBED) {
            self.failures = 0;
        }
    }

    pub fn postpone(&mut self, now: Instant) {
        self.retry_at = Some(now + POSTPONED);
    }

    pub fn retry_at(&self) -> Option<Instant> {
        self.retry_at
    }

    /// Whether the next attempt is still to come.
    pub fn is_waiting(&self) -> bool {
        self.retry_at.is_some()
    }

    pub fn is_down(&self) -> bool {
        self.is_down
    }

    /// This item cannot be played.
    pub fn give_up(&mut self, item: Uuid) {
        self.pass_over = Some(item);
    }

    pub fn item_to_pass_over(&self) -> Option<Uuid> {
        self.pass_over
    }

    pub fn take_item_to_pass_over(&mut self) -> Option<Uuid> {
        self.pass_over.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn the_delays_grow_and_it_never_gives_up() {
        let (mut recovery, mut now) = (Recovery::default(), Instant::now());
        for expected in [1, 2, 5, 10, 30, 60, 60, 60] {
            let failure = recovery.failed(now, None);
            assert_eq!(failure.delay, expected * SECOND);
            assert_eq!(recovery.retry_at(), Some(now + failure.delay));
            now += failure.delay;
            // It starts, but not for long.
            recovery.playing(now);
            assert!(!recovery.is_waiting());
            now += UNDISTURBED - SECOND;
        }
    }

    #[test]
    fn the_count_starts_over_after_a_minute_of_playback() {
        let (mut recovery, mut now) = (Recovery::default(), Instant::now());
        for _ in 0..3 {
            recovery.failed(now, None);
        }
        recovery.playing(now);
        // Going on is no new start.
        recovery.playing(now + 30 * SECOND);
        now += UNDISTURBED;
        assert_eq!(recovery.failed(now, None).delay, SECOND);

        // A pause does not count as playback, nor does it forget it.
        assert_eq!(recovery.failed(now, None).delay, 2 * SECOND);
        recovery.playing(now);
        recovery.interrupted(now + 30 * SECOND);
        recovery.playing(now + 90 * SECOND);
        assert_eq!(recovery.failed(now + 120 * SECOND, None).delay, 5 * SECOND);
        recovery.playing(now + 200 * SECOND);
        recovery.interrupted(now + 300 * SECOND);
        assert_eq!(recovery.failed(now + 300 * SECOND, None).delay, SECOND);
    }

    #[test]
    fn only_the_same_item_twice_in_a_row_is_passed_over() {
        let (mut recovery, now) = (Recovery::default(), Instant::now());
        let [first, second] = [Uuid::new_v4(), Uuid::new_v4()];
        for item in [first, second, first] {
            recovery.failed(now, Some(item));
            assert_eq!(recovery.take_item_to_pass_over(), None);
        }
        // However long it played before.
        recovery.playing(now);
        recovery.failed(now + 10 * UNDISTURBED, Some(first));
        assert_eq!(recovery.take_item_to_pass_over(), Some(first));
        assert_eq!(recovery.take_item_to_pass_over(), None);
        // Without an item there is nothing to blame.
        for _ in 0..3 {
            recovery.failed(now, None);
            assert_eq!(recovery.take_item_to_pass_over(), None);
        }
    }

    #[test]
    fn a_failure_of_the_item_behind_does_not_make_the_delays_grow() {
        let (mut recovery, now) = (Recovery::default(), Instant::now());
        let item = Some(Uuid::new_v4());
        recovery.failed(now, item);
        recovery.failed(now, None);
        for _ in 0..5 {
            assert_eq!(recovery.failed_behind(now).delay, SECOND);
            // Or known only later.
            recovery.failed(now, item);
            recovery.acquit_item(now);
            assert_eq!((recovery.retry_at(), recovery.item_to_pass_over()), (Some(now + SECOND), None));
        }
        assert_eq!(recovery.failed(now, item).delay, 5 * SECOND, "the third one that counts");
    }

    #[test]
    fn a_failure_is_new_until_something_plays_again() {
        let (mut recovery, now) = (Recovery::default(), Instant::now());
        assert!(!recovery.playing(now));
        assert!(recovery.failed(now, None).is_new);
        assert!(!recovery.failed(now, None).is_new);
        recovery.interrupted(now);
        assert!(recovery.is_down() && !recovery.is_waiting());
        assert!(recovery.playing(now));
        assert!(!recovery.playing(now));
        assert!(recovery.failed(now, None).is_new);
    }
}
