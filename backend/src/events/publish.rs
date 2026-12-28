//! Turns state changes from all over the backend into events. What is not
//! here is published by the code that makes the change: `live/session.rs`
//! (shows, recordings), `broadcast/output.rs` (mounts),
//! `stations/handlers/stream.rs` (start and stop), `streamer/controller.rs`
//! (failures of playback) and `streamer/on_air.rs` (emergency songs).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use chrono::Utc;
use sqlx::PgPool;
use tokio::sync::broadcast::{self, error::RecvError};
use uuid::Uuid;

use super::{EventBus, EventData, OnAirKind};
use crate::broadcast::emergency::EmergencyTrack;
use crate::listeners::ListenersState;
use crate::live::LiveStatus;
use crate::songs::artists::artists_sql;
use crate::stations::models::QueueItemKind;
use crate::streamer::queue_manager::QueueManager;
use crate::streamer::SongInfo;

/// Publishes the changes of listener counts for the lifetime of the process.
pub fn spawn(listeners: Arc<ListenersState>, events: Arc<EventBus>) {
    let updates = listeners.subscribe();
    tokio::spawn(async move { watch_listeners(&listeners, updates, &events).await });
}

async fn watch_listeners(state: &ListenersState, mut updates: broadcast::Receiver<crate::listeners::ListenerUpdate>, events: &EventBus) {
    let mut known: HashMap<Uuid, (i32, i32)> = HashMap::new();
    let mut announce = |station_id, listeners: i32, unique: Option<i32>| {
        let unique = unique.unwrap_or(listeners);
        // The first count says how it is, not that anything changed.
        let Some((previous, previous_unique)) = known.insert(station_id, (listeners, unique)) else {
            return;
        };
        if (previous, previous_unique) != (listeners, unique) {
            events.publish(
                Some(station_id),
                EventData::ListenersChanged {
                    listeners,
                    unique,
                    previous,
                },
            );
        }
    };
    loop {
        match updates.recv().await {
            Ok(update) => announce(update.station_id, update.listeners, update.unique),
            Err(RecvError::Lagged(_)) => {
                for (station_id, count) in state.live_all().await {
                    announce(station_id, count.listeners, count.unique);
                }
            }
            Err(RecvError::Closed) => return,
        }
    }
}

/// Publishes the events of one streamer.
#[derive(Clone)]
pub(crate) struct StationEvents {
    pub station_id: Uuid,
    /// The station was running before the server started and goes on now, which
    /// is not news.
    pub restored: bool,
    bus: Arc<EventBus>,
}

impl StationEvents {
    pub fn new(bus: Arc<EventBus>, station_id: Uuid, restored: bool) -> Self {
        Self { station_id, restored, bus }
    }

    pub fn publish(&self, data: EventData) {
        self.bus.publish(Some(self.station_id), data);
    }
}

/// The [`EventData::SongChanged`] of what is on air. `None` while nothing is.
pub(crate) type SharedOnAir = Arc<Mutex<Option<Arc<EventData>>>>;

/// Announces what a station plays.
pub(crate) struct Announcer {
    db: PgPool,
    events: StationEvents,
    on_air: SharedOnAir,
    /// The last announcement, and what it was about: a queue item, or a
    /// broadcast and the title of its DJ.
    last: Option<(Uuid, String, Arc<EventData>)>,
}

impl Announcer {
    pub fn new(db: PgPool, events: StationEvents, on_air: SharedOnAir) -> Self {
        Self {
            db,
            events,
            on_air,
            last: None,
        }
    }

    /// A queue item became audible. Only its first time is news: it also
    /// comes back after a pause.
    pub async fn item(&mut self, item: &SongInfo) {
        if self.resumes(item.queue_item_id, "") {
            return;
        }
        let started_at = Utc::now();
        let (kind, details) = match item.kind {
            QueueItemKind::Song => (OnAirKind::Song, self.details(item).await),
            QueueItemKind::Tts => (OnAirKind::Tts, Default::default()),
            QueueItemKind::Jingle => (OnAirKind::Jingle, Default::default()),
        };
        let Details {
            album,
            playlist_name,
            artists,
        } = details;
        let event = EventData::SongChanged {
            kind,
            queue_item_id: Some(item.queue_item_id),
            song_id: item.kind.is_song().then_some(item.song_id),
            title: item.title.clone(),
            artist: item.artist.clone(),
            artists,
            album,
            playlist_name,
            duration: item.duration,
            started_at,
        };
        self.announce(item.queue_item_id, String::new(), event);
    }

    /// A DJ became audible, or sent a new title.
    pub fn live(&mut self, live: &LiveStatus) {
        if self.resumes(live.broadcast_id, &live.title) {
            return;
        }
        let retitled = self.last.as_ref().is_some_and(|(subject, ..)| *subject == live.broadcast_id);
        let event = EventData::SongChanged {
            kind: OnAirKind::Live,
            queue_item_id: None,
            song_id: None,
            title: live.title.clone(),
            artist: live.streamer_name.clone(),
            artists: Vec::new(),
            album: String::new(),
            playlist_name: String::new(),
            duration: 0,
            started_at: if retitled { Utc::now() } else { live.started_at },
        };
        self.announce(live.broadcast_id, live.title.clone(), event);
    }

    /// A song stands in for the queue. `id` is new for every time one does.
    pub fn emergency(&mut self, id: Uuid, track: &EmergencyTrack) {
        let event = EventData::SongChanged {
            kind: OnAirKind::Song,
            queue_item_id: None,
            song_id: Some(track.song_id),
            title: track.title.clone(),
            artist: track.artist.clone(),
            artists: track.artists.clone(),
            album: track.album.clone(),
            playlist_name: String::new(),
            duration: track.duration,
            started_at: Utc::now(),
        };
        self.announce(id, String::new(), event);
    }

    /// Nothing is audible any more.
    pub fn silence(&self) {
        self.show(None);
    }

    pub fn paused(&self) {
        self.events.publish(EventData::PlaybackPaused {});
    }

    pub fn resumed(&self) {
        self.events.publish(EventData::PlaybackResumed {});
    }

    fn resumes(&self, subject: Uuid, title: &str) -> bool {
        match &self.last {
            Some((last, last_title, event)) if *last == subject && last_title == title => {
                self.show(Some(event.clone()));
                true
            }
            _ => false,
        }
    }

    fn announce(&mut self, subject: Uuid, title: String, event: EventData) {
        let shared = Arc::new(event.clone());
        self.show(Some(shared.clone()));
        self.last = Some((subject, title, shared));
        self.events.publish(event);
    }

    fn show(&self, event: Option<Arc<EventData>>) {
        *self.on_air.lock().unwrap_or_else(|error| error.into_inner()) = event;
    }

    /// What the library says now. The queue row or the song may be gone.
    async fn details(&self, item: &SongInfo) -> Details {
        let details = sqlx::query_as(&format!(
            "SELECT COALESCE(s.album, '') AS album, \
                    COALESCE((SELECT p.name FROM station_queue q JOIN playlists p ON p.id = q.origin_playlist_id WHERE q.id = $2), '') \
                        AS playlist_name, \
                    CASE WHEN s.id IS NULL THEN $3::text[] ELSE {} END AS artists \
             FROM (VALUES (1)) entry LEFT JOIN songs s ON s.id = $1",
            artists_sql("s")
        ))
        .bind(item.song_id)
        .bind(item.queue_item_id)
        .bind(&item.artists)
        .fetch_one(&self.db)
        .await;
        details.unwrap_or_else(|error| {
            tracing::warn!(%error, "failed to look up the details of a song");
            Details {
                artists: item.artists.clone(),
                ..Details::default()
            }
        })
    }
}

#[derive(Default, sqlx::FromRow)]
struct Details {
    album: String,
    playlist_name: String,
    artists: Vec<String>,
}

/// Publishes every change of what is still to come. `updates` reports each
/// push of the queue, and there can be several for one change. Ends with the
/// streamer.
pub(crate) async fn watch_queue(queue: Arc<QueueManager>, mut updates: broadcast::Receiver<String>, events: StationEvents) {
    let mut known = queue.upcoming();
    while !matches!(updates.recv().await, Err(RecvError::Closed)) {
        let upcoming = queue.upcoming();
        if upcoming != known {
            events.publish(EventData::QueueChanged {
                songs_ahead: upcoming.songs,
            });
            known = upcoming;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listeners::ListenerUpdate;

    #[tokio::test]
    async fn listener_counts_are_published_when_they_change() {
        let (state, bus) = (ListenersState::new(), EventBus::new());
        let (_, mut events) = bus.subscribe();
        spawn(state.clone(), bus.clone());
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
        let update = |station_id, listeners, unique, online| ListenerUpdate {
            station_id,
            listeners,
            unique,
            updated_at: Utc::now(),
            online,
        };
        for update in [
            // How it is after the start of the server.
            update(first, 4, None, true),
            update(second, 0, Some(0), true),
            // Icecast now tells listeners apart, which changes nothing.
            update(first, 4, Some(4), true),
            update(first, 5, Some(4), true),
            update(first, 5, Some(5), true),
            update(first, 0, Some(0), false),
            update(first, 0, Some(0), true),
            update(second, 1, None, true),
        ] {
            state.publish(update).await;
        }
        let mut published = Vec::new();
        while published.len() < 4 {
            let event = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
                .await
                .expect("four events")
                .unwrap();
            let EventData::ListenersChanged {
                listeners,
                unique,
                previous,
            } = event.data
            else {
                panic!("unexpected {event:?}")
            };
            published.push((event.station_id.unwrap(), listeners, unique, previous));
        }
        assert_eq!(published, [(first, 5, 4, 4), (first, 5, 5, 5), (first, 0, 0, 5), (second, 1, 1, 0)]);
        assert!(events.is_empty());
    }
}
