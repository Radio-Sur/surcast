use std::sync::Mutex;
use std::time::Duration;

use sqlx::PgPool;
use uuid::Uuid;

use super::pipeline::TrackKey;
use super::{
    queue_repository::QueueRepository,
    queue_state::{QueueAnchor, QueueCursor, QueueState, Upcoming},
    SongInfo,
};
use crate::errors::AppError;

pub(crate) struct QueueManager {
    repository: QueueRepository,
    state: Mutex<QueueState>,
    dirty_cursor: Mutex<Option<(Option<Uuid>, QueueCursor)>>,
    refill_attempted_for: Mutex<Option<TrackKey>>,
}

/// What a `commit_current` did with the target song. The in-memory current
/// ALWAYS advances to the song — the caller only commits songs the physical
/// pipeline has actually adopted, so the logical current must represent them
/// regardless of persistence or membership. The variants only describe how
/// the database side went.
pub(crate) enum CommitOutcome {
    /// The cursor (and refill) persisted and the in-memory current advanced.
    Applied {
        /// The next unconsumed queue item after the committed song.
        successor: Option<SongInfo>,
    },
    /// Persisting the cursor failed; it is retried on the next queue reload
    /// (dirty-cursor convention). The in-memory current advanced anyway.
    Deferred { successor: Option<SongInfo> },
    /// The committed song is no longer a queue member (it was removed or
    /// replaced by a reload while a physical operation targeting it was in
    /// flight). The in-memory current represents it as a phantom until a
    /// handover commits a queue member — the same representation the queue
    /// already uses for a current that vanished while playing. The cursor is
    /// persisted best-effort (the database accepts cursors referencing
    /// deleted queue items, the documented heal convention).
    Missing { successor: Option<SongInfo> },
}

impl QueueManager {
    #[cfg(test)]
    pub fn new(db: PgPool, station_id: Uuid, music_dir: String, songs: Vec<SongInfo>, initial_idx: usize) -> Self {
        Self {
            repository: QueueRepository::new(db, station_id, music_dir),
            state: Mutex::new(QueueState::new(songs, initial_idx)),
            dirty_cursor: Mutex::new(None),
            refill_attempted_for: Mutex::new(None),
        }
    }
    pub fn new_with_cursor(db: PgPool, station_id: Uuid, music_dir: String, songs: Vec<SongInfo>, cursor: QueueCursor) -> Self {
        Self {
            repository: QueueRepository::new(db, station_id, music_dir),
            state: Mutex::new(QueueState::from_cursor(songs, cursor)),
            dirty_cursor: Mutex::new(None),
            refill_attempted_for: Mutex::new(None),
        }
    }

    pub(crate) fn station_id(&self) -> Uuid {
        self.repository.station_id()
    }

    async fn retry_dirty_cursor(&self) {
        let dirty = self.dirty_cursor.lock().unwrap_or_else(|error| error.into_inner()).clone();
        let Some((previous_current_queue_item_id, cursor)) = dirty else {
            return;
        };
        if self
            .repository
            .persist_cursor_if_current(previous_current_queue_item_id, &cursor)
            .await
            .is_ok()
        {
            let mut dirty = self.dirty_cursor.lock().unwrap_or_else(|error| error.into_inner());
            if dirty.as_ref() == Some(&(previous_current_queue_item_id, cursor)) {
                *dirty = None;
            }
        }
    }

    /// Ask AutoDJ / schedule fill to top the queue up from the locked database
    /// state. Returns `false` only when the fill call itself failed.
    pub(crate) async fn refill(&self) -> bool {
        self.repository.refill().await
    }

    pub async fn reload_from_db(&self) {
        self.retry_dirty_cursor().await;
        let songs = match self.repository.load().await {
            Ok(songs) => songs,
            Err(error) => {
                tracing::warn!(station_id = %self.station_id(), %error, "queue reload failed; retaining the in-memory queue");
                return;
            }
        };
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.replace(songs, true);
    }

    pub fn reload_songs(&self, songs: Vec<SongInfo>, retain_missing_current: bool) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .replace(songs, retain_missing_current);
    }

    pub(crate) fn reselect_current(&self) {
        self.state.lock().unwrap_or_else(|error| error.into_inner()).reselect_current();
    }

    pub async fn finish_current(&self) {
        let Some((previous_current_queue_item_id, cursor)) = ({
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.finish_current()
        }) else {
            return;
        };
        if let Err(error) = self
            .repository
            .persist_cursor_if_current(Some(previous_current_queue_item_id), &cursor)
            .await
        {
            tracing::warn!(station_id = %self.station_id(), %error, "deferring terminal queue cursor persistence");
            *self.dirty_cursor.lock().unwrap_or_else(|error| error.into_inner()) = Some((Some(previous_current_queue_item_id), cursor));
        } else {
            *self.dirty_cursor.lock().unwrap_or_else(|error| error.into_inner()) = None;
        }
    }

    /// The engine took an overlay to play it. It is not handed over again.
    pub(crate) async fn consume_overlay(&self, queue_item_id: Uuid) {
        let is_queued = self
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .consume_overlay(queue_item_id);
        if !is_queued {
            return;
        }
        if let Err(error) = self.repository.consume(queue_item_id).await {
            // Stored with the next item instead.
            tracing::warn!(station_id = %self.station_id(), %error, "could not store that an overlay aired");
        }
    }

    /// See [`QueueState::overlays`].
    pub(crate) fn overlays(&self, staged: &[Uuid]) -> Vec<(SongInfo, Option<Uuid>)> {
        self.state.lock().unwrap_or_else(|error| error.into_inner()).overlays(staged)
    }

    /// Nothing will be heard of this overlay (any more).
    pub(crate) async fn silence_overlay(&self, queue_item_id: Uuid) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .silence_overlay(queue_item_id);
        self.consume_overlay(queue_item_id).await;
    }

    /// See [`QueueState::silence_aired_bridges`].
    pub(crate) fn silence_aired_bridges(&self) {
        self.state.lock().unwrap_or_else(|error| error.into_inner()).silence_aired_bridges();
    }

    /// See [`QueueState::bridges`].
    pub(crate) fn bridges(&self, next: Option<Uuid>) -> Vec<(SongInfo, i64)> {
        self.state.lock().unwrap_or_else(|error| error.into_inner()).bridges(next)
    }

    /// See [`QueueState::wait_between`].
    pub(crate) fn wait_between(&self, previous: Uuid, next: Uuid) -> Duration {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .wait_between(previous, next)
    }

    pub async fn trim_played_items(&self) {
        self.repository.trim_played_items().await;
    }

    pub async fn queue_json(&self) -> Result<String, AppError> {
        self.repository.queue_json().await
    }

    pub fn current_song_index(&self) -> usize {
        self.state.lock().unwrap_or_else(|error| error.into_inner()).current_song_index()
    }

    pub fn song_count(&self) -> usize {
        self.state.lock().unwrap_or_else(|error| error.into_inner()).song_count()
    }

    #[cfg(test)]
    pub fn song_at(&self, index: usize) -> Option<SongInfo> {
        self.state.lock().unwrap_or_else(|error| error.into_inner()).song_at(index)
    }

    #[cfg(test)]
    pub fn songs(&self) -> Vec<SongInfo> {
        self.state.lock().unwrap_or_else(|error| error.into_inner()).songs()
    }

    pub fn current_song_info(&self) -> Option<SongInfo> {
        self.state.lock().unwrap_or_else(|error| error.into_inner()).current_song_info()
    }

    /// Also finds a current item that left the queue.
    pub fn song_by_queue_item_id(&self, queue_item_id: Uuid) -> Option<SongInfo> {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.song_by_queue_item_id(queue_item_id)
    }

    pub fn peek_next_song(&self) -> Option<SongInfo> {
        self.state.lock().unwrap_or_else(|error| error.into_inner()).peek_next_song()
    }

    pub(crate) fn upcoming(&self) -> Upcoming {
        self.state.lock().unwrap_or_else(|error| error.into_inner()).upcoming()
    }

    pub fn successor_after(&self, key: &TrackKey) -> Option<SongInfo> {
        self.state.lock().unwrap_or_else(|error| error.into_inner()).successor_after(key)
    }
    pub(crate) fn anchor_after_current(&self) -> QueueAnchor {
        self.state.lock().unwrap_or_else(|error| error.into_inner()).anchor_after_current()
    }

    pub async fn commit_current(&self, song: &SongInfo, anchor: QueueAnchor) -> CommitOutcome {
        let key = TrackKey {
            queue_item_id: song.queue_item_id,
            song_id: song.song_id,
        };
        let (previous_current_queue_item_id, in_items, anchor, cursor) = {
            let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            let anchor = state.with_aired_overlays(anchor);
            let previous_current_queue_item_id = state.current_song_info().map(|song| song.queue_item_id);
            let in_items = state.song_by_queue_item_id(song.queue_item_id).is_some();
            // Build the cursor without mutating the in-memory state yet: the
            // database commit (cursor + AutoDJ refill) is atomic, and memory
            // must not move ahead of it — otherwise a status snapshot could
            // observe the new song index together with the pre-refill queue
            // and report a short upcoming window. The cursor is built from
            // the caller's song even when it is no longer a queue member:
            // the pipeline has physically adopted it, and the database
            // accepts cursors referencing deleted queue items (the heal
            // convention for cleared queues).
            let mut consumed_queue_item_ids: Vec<_> = anchor.consumed_queue_item_ids.iter().copied().collect();
            consumed_queue_item_ids.sort_unstable();
            let cursor = QueueCursor {
                current_queue_item_id: Some(song.queue_item_id),
                consumed_queue_item_ids,
                legacy_position: song.position,
            };
            (previous_current_queue_item_id, in_items, anchor, cursor)
        };
        let owns_refill = reserve_refill(
            &mut self.refill_attempted_for.lock().unwrap_or_else(|error| error.into_inner()),
            &key,
        );
        let result = if owns_refill {
            self.repository
                .commit_cursor_and_refill(previous_current_queue_item_id, &cursor)
                .await
        } else {
            self.repository
                .persist_cursor_if_current(previous_current_queue_item_id, &cursor)
                .await
        };
        if let Err(error) = result {
            if owns_refill {
                release_refill(
                    &mut self.refill_attempted_for.lock().unwrap_or_else(|error| error.into_inner()),
                    &key,
                );
            }
            tracing::warn!(station_id = %self.station_id(), %error, "deferring queue cursor persistence");
            *self.dirty_cursor.lock().unwrap_or_else(|error| error.into_inner()) = Some((previous_current_queue_item_id, cursor));
            // The pipeline has already adopted the song, so the in-memory
            // current follows it even when the persist failed; the dirty
            // cursor catches the database up on the next queue reload. The
            // snapshot-straddle cost (new current with pre-refill queue) is
            // transient and preferable to claiming a track the pipeline is
            // no longer playing.
            {
                let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                state.commit_current(song.clone(), anchor);
            }
            let successor = self.successor_after(&key);
            return if in_items {
                CommitOutcome::Deferred { successor }
            } else {
                CommitOutcome::Missing { successor }
            };
        }
        // The database cursor and refill are committed: only now advance the
        // in-memory state so status snapshots never straddle the two.
        {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.commit_current(song.clone(), anchor);
        }
        *self.dirty_cursor.lock().unwrap_or_else(|error| error.into_inner()) = None;
        if owns_refill {
            self.reload_from_db().await;
        }
        let successor = self.successor_after(&key);
        if in_items {
            CommitOutcome::Applied { successor }
        } else {
            CommitOutcome::Missing { successor }
        }
    }
}

fn reserve_refill(attempted_for: &mut Option<TrackKey>, target: &TrackKey) -> bool {
    if attempted_for.as_ref() == Some(target) {
        false
    } else {
        *attempted_for = Some(target.clone());
        true
    }
}
fn release_refill(attempted_for: &mut Option<TrackKey>, target: &TrackKey) {
    if attempted_for.as_ref() == Some(target) {
        *attempted_for = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stations::models::QueueItemKind;

    fn song(queue_item_id: Uuid, song_id: Uuid, position: i32) -> SongInfo {
        SongInfo {
            queue_item_id,
            song_id,
            title: String::new(),
            artist: String::new(),
            artists: Vec::new(),
            duration: 1,
            file_path: String::new(),
            position,
            cue_in: 0.0,
            cue_out: 0.0,
            cross_start_next: 0.0,
            analyzed: false,
            kind: QueueItemKind::Song,
            is_spoken: false,
            show_title: true,
            keep_in_recordings: true,
            loudness: None,
            true_peak_db: None,
            playable: true,
            overlay: None,
        }
    }

    #[test]
    fn successor_uses_queue_item_identity_for_duplicate_songs() {
        let repeated_song = Uuid::new_v4();
        let first_item = Uuid::new_v4();
        let second_item = Uuid::new_v4();
        let state = QueueState::new(
            vec![
                song(first_item, repeated_song, 1),
                song(second_item, repeated_song, 2),
                song(Uuid::new_v4(), Uuid::new_v4(), 3),
            ],
            0,
        );

        let successor = state
            .successor_after(&TrackKey {
                queue_item_id: first_item,
                song_id: repeated_song,
            })
            .unwrap();

        assert_eq!(successor.queue_item_id, second_item);
    }

    #[test]
    fn state_commits_current_item_and_returns_the_successor() {
        let first = song(Uuid::new_v4(), Uuid::new_v4(), 1);
        let second = song(Uuid::new_v4(), Uuid::new_v4(), 2);
        let mut state = QueueState::new(vec![first, second.clone()], 0);

        let anchor = state.anchor_after_current();
        assert!(state.commit_current(second.clone(), anchor).is_none());
        assert_eq!(state.current_song_info().unwrap().queue_item_id, second.queue_item_id);
    }

    #[test]
    fn refill_is_attempted_once_per_pair_target() {
        let target = TrackKey {
            queue_item_id: Uuid::new_v4(),
            song_id: Uuid::new_v4(),
        };
        let replacement = TrackKey {
            queue_item_id: Uuid::new_v4(),
            song_id: Uuid::new_v4(),
        };
        let mut attempted_for = None;

        assert!(reserve_refill(&mut attempted_for, &target));
        assert!(!reserve_refill(&mut attempted_for, &target));
        release_refill(&mut attempted_for, &target);
        assert!(reserve_refill(&mut attempted_for, &target));
        release_refill(&mut attempted_for, &replacement);
        assert!(!reserve_refill(&mut attempted_for, &target));
        assert!(reserve_refill(&mut attempted_for, &replacement));
    }

    #[tokio::test]
    async fn failed_database_reload_preserves_the_playing_queue() {
        let song = crate::streamer::testsupport::queued_song("Kept", 0);
        let queue = QueueManager::new(
            crate::streamer::testsupport::unavailable_db(),
            Uuid::new_v4(),
            String::new(),
            vec![song.clone()],
            0,
        );
        queue.reload_from_db().await;
        assert_eq!(queue.song_count(), 1);
        assert_eq!(queue.current_song_info().unwrap().queue_item_id, song.queue_item_id);
    }
}
