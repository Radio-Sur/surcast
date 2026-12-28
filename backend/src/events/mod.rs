//! What happens on the server, as one stream of typed events. Webhooks and the
//! WebSocket gateway are its readers.

pub mod gateway;
mod publish;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) mod testsupport;

pub use publish::spawn as spawn_publishers;
pub(crate) use publish::{watch_queue, Announcer, SharedOnAir, StationEvents};

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Utc};
use serde::Serialize;
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

use crate::auth::permissions::StationPermission;
use crate::auth::scopes::Scope;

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
        /// Row of the queue; `None` for a DJ and for a song that stands in for
        /// the queue.
        queue_item_id: Option<Uuid>,
        song_id: Option<Uuid>,
        title: String,
        /// The DJ for `live`.
        artist: String,
        /// Empty for whatever is not a song.
        artists: Vec<String>,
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
    /// Playback broke down. The station tries to start it again by itself.
    PlaybackFailed = "playback.failed" {
        error: String,
        /// Seconds until the first attempt.
        retry_in: u64,
    }
    /// Playback works again after `playback.failed`.
    PlaybackRecovered = "playback.recovered" {}
    /// The queue delivers nothing, and songs of the emergency playlist are
    /// heard instead, beginning with this one.
    EmergencyStarted = "emergency.started" { song_id: Uuid, title: String, artist: String, artists: Vec<String> }
    EmergencyEnded = "emergency.ended" {}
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

    /// What an account needs at the station to receive events of this type.
    pub(crate) fn permission(event_type: &str) -> StationPermission {
        match event_type {
            "recording.ready" => StationPermission::Recordings,
            _ => StationPermission::View,
        }
    }

    /// What an API token needs to receive events of this type.
    pub fn scope(event_type: &str) -> Scope {
        match event_type.split_once('.').map_or(event_type, |(area, _)| area) {
            "song" | "station" | "playback" | "emergency" | "live" => Scope::MetadataRead,
            "queue" => Scope::QueueRead,
            "listeners" => Scope::ReportsRead,
            "mount" => Scope::MountsRead,
            "recording" => Scope::RecordingsRead,
            _ => Scope::SystemRead,
        }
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

struct Recent {
    seq: u64,
    events: VecDeque<Arc<Event>>,
    /// The server is about to stop.
    is_ending: bool,
    /// `None` once the server stops.
    sender: Option<broadcast::Sender<Arc<Event>>>,
}

impl Recent {
    fn receiver(&self) -> broadcast::Receiver<Arc<Event>> {
        match &self.sender {
            Some(sender) => sender.subscribe(),
            None => broadcast::channel(1).1,
        }
    }
}

pub struct EventBus {
    /// Names this run: `seq` starts over with every start of the server.
    epoch: Uuid,
    recent: Mutex<Recent>,
}

impl EventBus {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            epoch: Uuid::new_v4(),
            recent: Mutex::new(Recent {
                seq: 0,
                events: VecDeque::new(),
                is_ending: false,
                sender: Some(broadcast::channel(1024).0),
            }),
        })
    }

    pub fn epoch(&self) -> Uuid {
        self.epoch
    }

    fn recent(&self) -> MutexGuard<'_, Recent> {
        self.recent.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Never blocks. `station_id` is `None` for events of the server. Ignored
    /// after [`Self::close`].
    pub fn publish(&self, station_id: Option<Uuid>, data: EventData) {
        // Sending under the lock keeps the order of `seq` for every reader.
        let mut recent = self.recent();
        let Recent {
            seq,
            events,
            is_ending,
            sender: Some(sender),
        } = &mut *recent
        else {
            return;
        };
        if *is_ending && !matches!(data, EventData::RecordingReady { .. }) {
            return;
        }
        *seq += 1;
        let event = Arc::new(Event {
            id: Uuid::new_v4(),
            seq: *seq,
            time: Utc::now(),
            station_id,
            data,
        });
        if events.len() == RECENT {
            events.pop_front();
        }
        events.push_back(event.clone());
        let _ = sender.send(event);
    }

    /// The server stops: what follows (stations going silent, mounts
    /// disconnecting) is not news, as everything is restored with the next
    /// start. Only recordings that are completed now still are.
    pub fn wind_down(&self) {
        self.recent().is_ending = true;
    }

    /// Ends the stream because the server stops. Readers receive what was
    /// published before, then `RecvError::Closed`.
    pub fn close(&self) {
        self.recent().sender = None;
    }

    /// Resolves once the server stops.
    pub async fn closed(&self) {
        let (_, mut events) = self.subscribe();
        while !matches!(events.recv().await, Err(RecvError::Closed)) {}
    }

    /// Events from now on, and the number of the last one before them.
    pub fn subscribe(&self) -> (u64, broadcast::Receiver<Arc<Event>>) {
        let recent = self.recent();
        (recent.seq, recent.receiver())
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
        Some((events, recent.receiver()))
    }
}

#[cfg(test)]
mod bus_tests {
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

    #[tokio::test]
    async fn readers_get_what_was_published_before_the_end() {
        let bus = EventBus::new();
        let (_, mut events) = bus.subscribe();
        let recorded = || EventData::RecordingReady {
            broadcast_id: Uuid::new_v4(),
            streamer_name: String::new(),
            format: "mp3".into(),
            bytes: 1,
        };
        bus.publish(None, EventData::StationStarted {});
        bus.wind_down();
        bus.publish(None, EventData::StationStopped {});
        bus.publish(None, recorded());
        bus.close();
        bus.publish(None, recorded());
        assert_eq!(events.recv().await.unwrap().data.event_type(), "station.started");
        assert_eq!(events.recv().await.unwrap().data.event_type(), "recording.ready");
        assert!(matches!(events.recv().await, Err(RecvError::Closed)));
        bus.closed().await;
        assert_eq!(bus.subscribe().0, 2);
    }
}
