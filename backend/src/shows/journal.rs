//! Stores one show while it runs, in a task of its own: a database or a disk
//! that is slow or gone delays the notes, but never the recording.

use std::collections::VecDeque;
use std::time::Duration;

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use super::repository::{self, Place, Plan, Track};
use crate::errors::{AppError, DbResult};
use crate::events::{EventData, StationEvents};
use crate::live::recorder::Recorder;
use crate::live::repository::{end_broadcast, save_recording, StoredRecording, PARTIAL_SUFFIX};

/// What happened during a show, in this order.
pub(super) enum Entry {
    Note(Note),
    /// Nothing more is written to this file. The reason is given when it ends
    /// before the show and the recorder does not know why.
    File(Recorder, Option<String>),
}

pub(super) enum Note {
    /// Always the first one, made here like [`Self::Complete`].
    Begun,
    /// The file that is written now, or why there is none.
    Recording(StoredRecording),
    /// What became of the file.
    Complete(StoredRecording),
    /// Ends the track before.
    Track(Track, Place),
    /// A title from the software of a DJ. Ends the track before.
    Line(String, Place),
    TrackOver(Place),
    Over(DateTime<Utc>),
}

pub(super) struct Journal {
    pub db: PgPool,
    pub events: StationEvents,
    pub id: Uuid,
    pub plan: Plan,
    pub started_at: DateTime<Utc>,
    /// Between attempts while the database does not take a note.
    pub retry: Duration,
}

impl Journal {
    /// Resolves once the show is over and all of it is stored, however long
    /// that takes: a file without its row would never be listed or deleted.
    pub async fn write(self, mut entries: mpsc::UnboundedReceiver<Entry>) {
        let mut notes = VecDeque::from([Note::Begun]);
        let mut track = None;
        self.store(&mut notes, &mut track).await;
        loop {
            let entry = if notes.is_empty() {
                entries.recv().await
            } else {
                match timeout(self.retry, entries.recv()).await {
                    Ok(entry) => entry,
                    Err(_) => {
                        self.store(&mut notes, &mut track).await;
                        continue;
                    }
                }
            };
            notes.push_back(match entry {
                Some(Entry::Note(note)) => note,
                Some(Entry::File(recorder, reason)) => Note::Complete(self.finish(recorder, reason).await),
                None => break,
            });
            self.store(&mut notes, &mut track).await;
        }
        while !notes.is_empty() {
            sleep(self.retry).await;
            self.store(&mut notes, &mut track).await;
        }
    }

    /// Stores the notes in their order, up to the first that fails.
    async fn store(&self, notes: &mut VecDeque<Note>, track: &mut Option<i64>) {
        while let Some(note) = notes.front() {
            // Logged where it fails.
            if self.apply(note, track).await.is_err() {
                return;
            }
            notes.pop_front();
        }
    }

    /// `track` is the row of the one on air.
    async fn apply(&self, note: &Note, track: &mut Option<i64>) -> Result<(), AppError> {
        match note {
            Note::Begun => {
                let begun = repository::begin_show(&self.db, self.events.station_id, self.id, &self.plan, self.started_at).await;
                unless_refused(begun, "failed to register a show")?;
            }
            Note::Recording(stored) => save_recording(&self.db, self.id, stored).await?,
            Note::Complete(stored) => {
                save_recording(&self.db, self.id, stored).await?;
                self.announce(stored);
            }
            Note::Track(song, began) => {
                self.end_track(track, *began).await?;
                *track = self.begin_track(song, *began).await?;
            }
            Note::Line(line, began) => {
                self.end_track(track, *began).await?;
                let song = repository::describe_line(&self.db, line).await;
                *track = self.begin_track(&song, *began).await?;
            }
            Note::TrackOver(ended) => self.end_track(track, *ended).await?,
            Note::Over(at) => end_broadcast(&self.db, self.id, *at).await?,
        }
        Ok(())
    }

    async fn begin_track(&self, song: &Track, began: Place) -> Result<Option<i64>, AppError> {
        let added = repository::insert_track(&self.db, self.id, song, began).await;
        unless_refused(added, "failed to add to a track list")
    }

    async fn end_track(&self, track: &mut Option<i64>, ended: Place) -> Result<(), AppError> {
        if let Some(id) = *track {
            repository::end_track(&self.db, id, ended).await?;
            *track = None;
        }
        Ok(())
    }

    async fn finish(&self, recorder: Recorder, reason: Option<String>) -> StoredRecording {
        let mut stored = recorder.finish().await;
        stored.error = stored.error.or(reason);
        if let Some(error) = &stored.error {
            tracing::error!(broadcast_id = %self.id, error, "the recording of a show is not complete");
        }
        stored
    }

    fn announce(&self, stored: &StoredRecording) {
        if stored.path.as_ref().is_some_and(|path| !path.ends_with(PARTIAL_SUFFIX)) {
            self.events.publish(EventData::RecordingReady {
                broadcast_id: self.id,
                streamer_name: self.plan.name.clone(),
                format: stored.format.as_str().to_owned(),
                bytes: stored.bytes,
            });
        }
    }
}

/// `None` when the database refuses the row itself, as it does once the station
/// was deleted. Trying again would not help, and hold up all that follows.
fn unless_refused<T>(result: Result<T, sqlx::Error>, context: &str) -> Result<Option<T>, AppError> {
    match result {
        Err(error) if is_refusal(&error) => {
            tracing::warn!(%error, "{context}");
            Ok(None)
        }
        result => result.map(Some).db_error(context),
    }
}

/// Data exceptions and violated constraints.
fn is_refusal(error: &sqlx::Error) -> bool {
    let code = error.as_database_error().and_then(|error| error.code());
    code.is_some_and(|code| code.starts_with("22") || code.starts_with("23"))
}
