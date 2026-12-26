//! What happens on the server, as one stream of typed events. Webhooks and the
//! WebSocket gateway are its readers.

pub mod gateway;
mod publish;

pub use publish::{spawn as spawn_publishers, Sources};

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Utc};
use serde::Serialize;
use tokio::sync::broadcast;
use uuid::Uuid;

/// Events a reader can catch up on after a short interruption.
const RECENT: usize = 1000;

/// What was on air for one [`EventData::SongChanged`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OnAirKind {
    Song,
    Tts,
    Jingle,
    Live,
}

macro_rules! events {
    ($($(#[$meta:meta])* $variant:ident = $name:literal { $($(#[$field_meta:meta])* $field:ident: $type:ty),* $(,)? })+) => {
        #[derive(Clone, Debug, Serialize)]
        #[serde(tag = "type", content = "data")]
        pub enum EventData {
            $($(#[$meta])* #[serde(rename = $name)] $variant { $($(#[$field_meta])* $field: $type),* },)+
        }

        impl EventData {
            /// Every event type, in the order of the documentation.
            pub const TYPES: &'static [&'static str] = &[$($name),+];

            pub fn event_type(&self) -> &'static str {
                match self {
                    $(Self::$variant { .. } => $name,)+
                }
            }
        }
    };
}

events! {
    /// Something else became audible.
    SongChanged = "song.changed" {
        kind: OnAirKind,
        /// Row of the queue; `None` for a DJ.
        queue_item_id: Option<Uuid>,
        song_id: Option<Uuid>,
        title: String,
        /// The DJ for `live`.
        artist: String,
        album: String,
        playlist_name: String,
        /// Seconds; 0 for a DJ.
        duration: i32,
        started_at: DateTime<Utc>,
    }
    QueueChanged = "queue.changed" { songs_ahead: i64 }
    StationStarted = "station.started" {}
    StationStopped = "station.stopped" {}
    PlaybackPaused = "playback.paused" {}
    PlaybackResumed = "playback.resumed" {}
    LiveStarted = "live.started" {
        broadcast_id: Uuid,
        streamer_id: Uuid,
        streamer_name: String,
        started_at: DateTime<Utc>,
    }
    LiveEnded = "live.ended" {
        broadcast_id: Uuid,
        streamer_id: Uuid,
        streamer_name: String,
        started_at: DateTime<Utc>,
        ended_at: DateTime<Utc>,
    }
    /// The recording of a show is complete and can be downloaded.
    RecordingReady = "recording.ready" {
        broadcast_id: Uuid,
        streamer_name: String,
        format: String,
        bytes: i64,
    }
    ListenersChanged = "listeners.changed" { listeners: i32, unique: i32, previous: i32 }
    MountConnected = "mount.connected" { mount_id: Uuid, path: String }
    MountDisconnected = "mount.disconnected" { mount_id: Uuid, path: String, error: Option<String> }
    /// The remaining ones concern the server, not a station.
    BackupCompleted = "backup.completed" { file_name: String, bytes: i64 }
    BackupFailed = "backup.failed" { error: String }
}

impl EventData {
    /// Whether events of this type belong to the server instead of a station.
    pub fn is_system(event_type: &str) -> bool {
        event_type.starts_with("backup.")
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Event {
    pub id: Uuid,
    /// Increases by one with every event of this run of the server.
    pub seq: u64,
    pub time: DateTime<Utc>,
    /// `None` for events of the server.
    pub station_id: Option<Uuid>,
    #[serde(flatten)]
    pub data: EventData,
}

#[derive(Default)]
struct Recent {
    seq: u64,
    events: VecDeque<Arc<Event>>,
}

pub struct EventBus {
    /// Names this run: `seq` starts over with every start of the server.
    epoch: Uuid,
    sender: broadcast::Sender<Arc<Event>>,
    recent: Mutex<Recent>,
}

impl EventBus {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            epoch: Uuid::new_v4(),
            sender: broadcast::channel(1024).0,
            recent: Mutex::default(),
        })
    }

    pub fn epoch(&self) -> Uuid {
        self.epoch
    }

    fn recent(&self) -> MutexGuard<'_, Recent> {
        self.recent.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Never blocks. `station_id` is `None` for events of the server.
    pub fn publish(&self, station_id: Option<Uuid>, data: EventData) {
        // Sending under the lock keeps the order of `seq` for every reader.
        let mut recent = self.recent();
        recent.seq += 1;
        let event = Arc::new(Event {
            id: Uuid::new_v4(),
            seq: recent.seq,
            time: Utc::now(),
            station_id,
            data,
        });
        if recent.events.len() == RECENT {
            recent.events.pop_front();
        }
        recent.events.push_back(event.clone());
        let _ = self.sender.send(event);
    }

    /// Events from now on, and the number of the last one before them.
    pub fn subscribe(&self) -> (u64, broadcast::Receiver<Arc<Event>>) {
        let recent = self.recent();
        (recent.seq, self.sender.subscribe())
    }

    /// The events after `seq` and a receiver that continues without a gap.
    /// `None` when they are not known any more.
    pub fn resume(&self, epoch: Uuid, seq: u64) -> Option<(Vec<Arc<Event>>, broadcast::Receiver<Arc<Event>>)> {
        let recent = self.recent();
        let missed = recent.seq.checked_sub(seq)? as usize;
        if epoch != self.epoch || missed > recent.events.len() {
            return None;
        }
        let events = recent.events.iter().skip(recent.events.len() - missed).cloned().collect();
        Some((events, self.sender.subscribe()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_flat_json_with_type_and_data() {
        let bus = EventBus::new();
        let (_, mut events) = bus.subscribe();
        let station = Uuid::new_v4();
        bus.publish(
            Some(station),
            EventData::ListenersChanged {
                listeners: 3,
                unique: 2,
                previous: 1,
            },
        );
        let event = serde_json::to_value(&*events.try_recv().unwrap()).unwrap();
        assert_eq!(event["type"], "listeners.changed");
        assert_eq!(event["station_id"], station.to_string());
        assert_eq!(event["seq"], 1);
        assert_eq!(event["data"], serde_json::json!({ "listeners": 3, "unique": 2, "previous": 1 }));
    }

    #[test]
    fn a_reader_resumes_only_what_is_still_known() {
        let bus = EventBus::new();
        for _ in 0..RECENT + 5 {
            bus.publish(None, EventData::StationStarted {});
        }
        let last = RECENT as u64 + 5;
        let seqs = |seq| {
            bus.resume(bus.epoch(), seq)
                .map(|(events, _)| events.iter().map(|event| event.seq).collect::<Vec<_>>())
        };
        assert_eq!(seqs(last), Some(vec![]));
        assert_eq!(seqs(last - 2), Some(vec![last - 1, last]));
        assert_eq!(seqs(5).map(|events| events.len()), Some(RECENT));
        assert_eq!(seqs(4), None);
        assert_eq!(seqs(last + 1), None);
        assert!(bus.resume(Uuid::new_v4(), last).is_none());
    }
}
