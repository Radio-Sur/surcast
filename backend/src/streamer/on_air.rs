//! Keeps everything that describes the program in step with what is heard:
//! the published status, the titles of the mounts and the play history. Also
//! holds and releases the playout around a DJ.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use tokio::sync::{broadcast, mpsc, watch, Notify};
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::pipeline::{PipelineError, TrackMetadata};
use super::queue_manager::QueueManager;
use super::runtime::StationRuntime;
use super::{Announced, EmergencyStatus, SharedAnnounced, SharedEmergency, SharedLive, SongInfo, StatusEvent};
use crate::broadcast::emergency::EmergencyTrack;
use crate::broadcast::engine::{EngineEvent, ProgramEngine};
use crate::campaigns::plays::AdLog;
use crate::events::{Announcer, EventData, StationEvents};
use crate::live::LiveStatus;
use crate::shows::{News, Notice};
use crate::stats::history::PlayHistory;

/// The part of [`StationRuntime`] needed here.
#[async_trait]
pub(super) trait Playback: Clone + Send + Sync + 'static {
    async fn hold(&self) -> Result<(), PipelineError>;
    async fn release(&self) -> Result<(), PipelineError>;
    async fn status(&self) -> Result<StatusEvent, PipelineError>;
    async fn overlay_taken(&self, queue_item_id: Uuid);
    async fn overlay_missed(&self, queue_item_id: Uuid);
}

#[async_trait]
impl Playback for StationRuntime {
    async fn hold(&self) -> Result<(), PipelineError> {
        StationRuntime::hold(self).await
    }
    async fn release(&self) -> Result<(), PipelineError> {
        StationRuntime::release(self).await
    }
    async fn status(&self) -> Result<StatusEvent, PipelineError> {
        StationRuntime::status(self).await
    }
    async fn overlay_taken(&self, queue_item_id: Uuid) {
        StationRuntime::overlay_taken(self, queue_item_id).await;
    }
    async fn overlay_missed(&self, queue_item_id: Uuid) {
        StationRuntime::overlay_missed(self, queue_item_id).await;
    }
}

#[derive(Debug)]
pub(super) enum HistoryEntry {
    /// Is heard, so many seconds after its beginning.
    Item(SongInfo, u64),
    Live(LiveStatus),
    /// Stands in for the queue. The id is new for every time a song does.
    Emergency(Uuid, Arc<EmergencyTrack>),
    End,
    /// Was heard over the open entry, which goes on.
    Overlay {
        item: SongInfo,
        started_at: DateTime<Utc>,
        ended_at: DateTime<Utc>,
    },
    /// A jingle started by hand, also heard over the open entry.
    Deck {
        title: String,
        started_at: DateTime<Utc>,
        ended_at: DateTime<Utc>,
    },
    /// The user paused or resumed the station. Not part of the history.
    Paused,
    Resumed,
}

/// Stores and announces in the background, so a slow database never delays the
/// program.
pub(super) async fn write_history(
    history: PlayHistory,
    mut ads: AdLog,
    mut announcer: Announcer,
    mut entries: mpsc::UnboundedReceiver<HistoryEntry>,
) {
    while let Some(entry) = entries.recv().await {
        let now = Utc::now();
        match entry {
            HistoryEntry::Item(song, elapsed) => {
                history.begin_item(&song).await;
                ads.begin(&song, elapsed, now).await;
                announcer.item(&song).await;
            }
            HistoryEntry::Live(live) => {
                history.begin_live(&live).await;
                ads.end(now).await;
                announcer.live(&live);
            }
            HistoryEntry::Emergency(id, track) => {
                // Needs no database, which may be what is down.
                announcer.emergency(id, &track);
                history.begin_emergency(id, &track).await;
                ads.end(now).await;
            }
            HistoryEntry::End => {
                history.end().await;
                ads.fall_silent(now).await;
                announcer.silence();
            }
            HistoryEntry::Overlay {
                item,
                started_at,
                ended_at,
            } => history.add_overlay(&item, started_at, ended_at).await,
            HistoryEntry::Deck {
                title,
                started_at,
                ended_at,
            } => history.add_jingle(&title, started_at, ended_at).await,
            HistoryEntry::Paused => {
                ads.pause();
                announcer.paused();
            }
            HistoryEntry::Resumed => announcer.resumed(),
        }
    }
}

/// The entry of the play history that is open.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Logged {
    Nothing,
    Item(Uuid),
    Live,
    Emergency(Uuid),
}

pub(super) struct OnAir<P> {
    pub playback: P,
    pub engine: Arc<ProgramEngine>,
    pub queue: Arc<QueueManager>,
    pub live: SharedLive,
    pub announced: SharedAnnounced,
    pub emergency: SharedEmergency,
    /// Where the beginning and the end of an emergency are announced.
    pub published: StationEvents,
    pub events: mpsc::UnboundedReceiver<EngineEvent>,
    /// From the controller. Passed on to `status` unless a DJ is on air.
    pub playout_status: broadcast::Receiver<StatusEvent>,
    pub playout_title: watch::Receiver<Option<TrackMetadata>>,
    /// Signalled after changes the controller does not announce.
    pub refresh: Arc<Notify>,
    /// Whether the user wants a pause: sent once it is in effect, and before
    /// playback resumes.
    pub pauses: mpsc::UnboundedReceiver<bool>,
    pub paused: bool,
    pub status: broadcast::Sender<StatusEvent>,
    pub title: watch::Sender<Option<TrackMetadata>>,
    pub history: mpsc::UnboundedSender<HistoryEntry>,
    /// Keeps the titles of DJs.
    pub shows: mpsc::UnboundedSender<Notice>,
    pub logged: Logged,
    /// The overlays the engine took, and since when each is heard. Their rows
    /// may leave the queue before they are.
    pub overlays: Vec<(SongInfo, Option<DateTime<Utc>>)>,
    /// The jingle started by hand that is heard, and since when.
    pub deck: Option<(String, DateTime<Utc>)>,
    pub release: Option<JoinHandle<()>>,
}

impl<P: Playback> OnAir<P> {
    /// Runs until the engine is stopped.
    pub async fn run(mut self) {
        let mut playout_alive = true;
        loop {
            tokio::select! {
                biased;
                event = self.events.recv() => match event {
                    Some(EngineEvent::OnAir(live)) => self.take_over(live).await,
                    Some(EngineEvent::PlayoutNeeded) => self.release(),
                    Some(EngineEvent::Title { broadcast_id, title, ahead }) => self.set_title(broadcast_id, title, ahead).await,
                    Some(EngineEvent::Over(broadcast_id)) => self.hand_back(broadcast_id).await,
                    Some(EngineEvent::OverlayTaken(id)) => self.take_overlay(id).await,
                    Some(EngineEvent::OverlayBegun(id)) => {
                        if self.overlay(id).is_none() {
                            self.take_overlay(id).await;
                        }
                        if let Some(index) = self.overlay(id) {
                            self.overlays[index].1 = Some(Utc::now());
                        }
                    }
                    Some(EngineEvent::OverlayOver(id)) => {
                        let index = self.overlay(id);
                        let taken = index.map(|index| self.overlays.remove(index));
                        let is_heard = matches!(taken, Some((_, Some(_))));
                        if let Some((item, started_at)) = taken {
                            self.log_overlay(item, started_at);
                        }
                        if !is_heard {
                            self.playback.overlay_missed(id).await;
                        }
                    }
                    Some(EngineEvent::DeckBegun(title)) => self.deck = Some((title, Utc::now())),
                    Some(EngineEvent::DeckOver) => self.log_deck(),
                    Some(EngineEvent::EmergencyBegun(track)) => self.stand_in(track).await,
                    Some(EngineEvent::EmergencyOver) => {
                        self.end_emergency();
                        self.show_playout_title();
                        self.publish().await;
                    }
                    Some(EngineEvent::Stopped) | None => break,
                },
                Some(paused) = self.pauses.recv() => self.set_paused(paused),
                event = self.playout_status.recv(), if playout_alive => match event {
                    Ok(event) => self.on_playout_status(event).await,
                    Err(broadcast::error::RecvError::Lagged(_)) => self.publish().await,
                    Err(broadcast::error::RecvError::Closed) => {
                        playout_alive = false;
                        if !self.is_live() {
                            self.log_playout(false, None, 0);
                        }
                    }
                },
                Ok(()) = self.playout_title.changed() => {
                    if !self.is_live() && !self.is_emergency() {
                        self.show_playout_title();
                    }
                }
                () = self.refresh.notified() => self.publish().await,
            }
        }
        self.set_live(None);
        self.end_emergency();
        for (item, started_at) in std::mem::take(&mut self.overlays) {
            self.log_overlay(item, started_at);
        }
        self.log_deck();
        self.log(Logged::Nothing, HistoryEntry::End);
    }

    async fn take_over(&mut self, live: LiveStatus) {
        self.tell_shows(live.started_at, News::title(&live));
        self.set_live(Some(live.clone()));
        self.set_announced(None);
        self.title.send_replace(Some(live_title(&live)));
        // The runtime must see them in this order.
        if let Some(release) = self.release.take() {
            let _ = release.await;
        }
        if let Err(error) = self.playback.hold().await {
            tracing::warn!(station_id = %self.queue.station_id(), %error, "could not hold the playout for a DJ");
        }
        self.engine.playout_held();
        self.publish().await;
        self.log(Logged::Live, HistoryEntry::Live(live));
    }

    /// A song is heard because the playout delivers nothing. What the playout
    /// reports goes on to the panel, but listeners and the history follow the
    /// song.
    async fn stand_in(&mut self, track: Arc<EmergencyTrack>) {
        if !self.is_emergency() {
            self.published.publish(EventData::EmergencyStarted {
                song_id: track.song_id,
                title: track.title.clone(),
                artist: track.artist.clone(),
                artists: track.artists.clone(),
            });
        }
        self.set_announced(None);
        self.set_emergency(Some(EmergencyStatus {
            track: (*track).clone(),
            started_at: Utc::now(),
        }));
        self.title.send_replace(Some(TrackMetadata {
            title: track.title.clone(),
            artist: track.artist.clone(),
        }));
        let id = Uuid::new_v4();
        self.log(Logged::Emergency(id), HistoryEntry::Emergency(id, track));
        self.publish().await;
    }

    fn end_emergency(&self) {
        if self.is_emergency() {
            self.set_emergency(None);
            self.published.publish(EventData::EmergencyEnded {});
        }
    }

    /// Does not wait: it takes until the next song plays, and the rest of the
    /// DJ's signal may be over sooner.
    fn release(&mut self) {
        let playback = self.playback.clone();
        let station_id = self.queue.station_id();
        self.release = Some(tokio::spawn(async move {
            if let Err(error) = playback.release().await {
                tracing::warn!(%station_id, %error, "could not resume the playout after a DJ");
            }
        }));
    }

    fn tell_shows(&self, at: DateTime<Utc>, news: News) {
        let _ = self.shows.send(Notice { at, news });
    }

    async fn hand_back(&mut self, broadcast_id: Uuid) {
        self.tell_shows(Utc::now(), News::Over(broadcast_id));
        let is_on_air = self.read_live(|live| live.is_some_and(|live| live.broadcast_id == broadcast_id));
        if is_on_air {
            self.set_live(None);
            self.show_playout_title();
            self.publish().await;
        }
    }

    /// `ahead`: how long it takes until what has this title is heard. Listeners
    /// and the panel see it at once, but it has its place in a recording.
    async fn set_title(&mut self, broadcast_id: Uuid, title: String, ahead: Duration) {
        let live = {
            let mut live = self.live.write().unwrap_or_else(|error| error.into_inner());
            let Some(live) = live.as_mut().filter(|live| live.broadcast_id == broadcast_id) else {
                return;
            };
            live.title = title;
            live.clone()
        };
        let ahead = TimeDelta::from_std(ahead).unwrap_or_default();
        self.tell_shows(Utc::now() + ahead, News::title(&live));
        self.title.send_replace(Some(live_title(&live)));
        self.publish().await;
        self.log(Logged::Live, HistoryEntry::Live(live));
    }

    fn show_playout_title(&mut self) {
        let title = self.playout_title.borrow_and_update().clone();
        self.title.send_if_modified(|shown| {
            let changed = *shown != title;
            *shown = title;
            changed
        });
    }

    async fn on_playout_status(&mut self, event: StatusEvent) {
        let state = match &event {
            StatusEvent::State {
                playing,
                queue_item_id,
                elapsed,
                ..
            } => Some((*playing, *queue_item_id, *elapsed)),
            StatusEvent::SongChange { .. } => None,
        };
        if !self.forward(event) {
            return;
        }
        if self.is_emergency() {
            // Whatever starts now is not heard yet, and the new song in the
            // event says nothing about the one that is.
            if state.is_none() {
                self.publish().await;
            }
            return;
        }
        // A song also changes while the station is paused.
        match state {
            Some((playing, item, elapsed)) => self.log_playout(playing, item, elapsed),
            None => {
                if let Ok(StatusEvent::State {
                    playing,
                    queue_item_id,
                    elapsed,
                    ..
                }) = self.playback.status().await
                {
                    self.log_playout(playing, queue_item_id, elapsed);
                }
            }
        }
    }

    /// Passes a status of the playout on, unless a DJ is or was on air
    /// instead: takeovers and returns publish the status themselves.
    fn forward(&self, event: StatusEvent) -> bool {
        let (StatusEvent::State { live, .. } | StatusEvent::SongChange { live, .. }) = &event;
        let current = live.is_none() && !self.is_live();
        if current {
            let _ = self.status.send(event.with_emergency(&self.emergency));
        }
        current
    }

    /// Publishes the status as it is now.
    async fn publish(&mut self) {
        let status = loop {
            let status = self.playback.status().await;
            // Events that arrived before the answer are older. They have to go
            // out first, and the answer may precede the last of them.
            let mut outdated = false;
            loop {
                match self.playout_status.try_recv() {
                    Ok(event) => {
                        self.forward(event);
                    }
                    Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
                outdated = true;
            }
            if !outdated {
                break status;
            }
        };
        let is_live = self.is_live();
        match status {
            Ok(status) => {
                if let StatusEvent::State {
                    playing,
                    queue_item_id,
                    elapsed,
                    ..
                } = &status
                {
                    if !is_live {
                        self.log_playout(*playing, *queue_item_id, *elapsed);
                    }
                }
                let _ = self.status.send(status.with_emergency(&self.emergency));
            }
            Err(error) => {
                tracing::warn!(station_id = %self.queue.station_id(), %error, "station status unavailable");
                if !is_live {
                    self.log_playout(false, None, 0);
                }
            }
        }
    }

    fn log_playout(&mut self, playing: bool, queue_item_id: Option<Uuid>, elapsed: u64) {
        if self.is_emergency() {
            return;
        }
        let Some(item) = queue_item_id else {
            self.set_announced(None);
            return self.log(Logged::Nothing, HistoryEntry::End);
        };
        // Otherwise the queue moved on, and an event about that follows.
        let song = self.queue.current_song_info().filter(|song| song.queue_item_id == item);
        if let Some(song) = song.as_ref().filter(|song| song.show_title) {
            self.announce(song);
        }
        match song {
            _ if !playing => self.log(Logged::Nothing, HistoryEntry::End),
            Some(song) => self.log(Logged::Item(item), HistoryEntry::Item(song, elapsed)),
            None => {}
        }
    }

    /// Like the title on the mounts, which changes with a song even while the
    /// station is paused.
    fn announce(&self, song: &SongInfo) {
        let mut announced = self.announced.write().unwrap_or_else(|error| error.into_inner());
        if announced
            .as_ref()
            .is_none_or(|announced| announced.item.queue_item_id != song.queue_item_id)
        {
            *announced = Some(Announced {
                item: song.clone(),
                since: Utc::now(),
            });
        }
    }

    fn set_announced(&self, announced: Option<Announced>) {
        *self.announced.write().unwrap_or_else(|error| error.into_inner()) = announced;
    }

    fn set_paused(&mut self, paused: bool) {
        if self.paused != paused {
            self.paused = paused;
            let _ = self.history.send(if paused { HistoryEntry::Paused } else { HistoryEntry::Resumed });
        }
    }

    fn log(&mut self, logged: Logged, entry: HistoryEntry) {
        // The end of a pause precedes what is heard after it.
        while let Ok(paused) = self.pauses.try_recv() {
            self.set_paused(paused);
        }
        if self.logged != logged || logged == Logged::Live {
            self.logged = logged;
            let _ = self.history.send(entry);
        }
    }

    fn overlay(&self, id: Uuid) -> Option<usize> {
        self.overlays.iter().position(|(item, _)| item.queue_item_id == id)
    }

    async fn take_overlay(&mut self, id: Uuid) {
        self.overlays.extend(self.queue.song_by_queue_item_id(id).map(|item| (item, None)));
        self.playback.overlay_taken(id).await;
    }

    /// Leaves out one that was not heard.
    fn log_overlay(&self, item: SongInfo, started_at: Option<DateTime<Utc>>) {
        if let Some(started_at) = started_at {
            let _ = self.history.send(HistoryEntry::Overlay {
                item,
                started_at,
                ended_at: Utc::now(),
            });
        }
    }

    fn log_deck(&mut self) {
        if let Some((title, started_at)) = self.deck.take() {
            let _ = self.history.send(HistoryEntry::Deck {
                title,
                started_at,
                ended_at: Utc::now(),
            });
        }
    }

    fn is_live(&self) -> bool {
        self.read_live(|live| live.is_some())
    }

    fn read_live<T>(&self, read: impl FnOnce(Option<&LiveStatus>) -> T) -> T {
        read(self.live.read().unwrap_or_else(|error| error.into_inner()).as_ref())
    }

    fn is_emergency(&self) -> bool {
        self.emergency.read().unwrap_or_else(|error| error.into_inner()).is_some()
    }

    fn set_emergency(&self, emergency: Option<EmergencyStatus>) {
        *self.emergency.write().unwrap_or_else(|error| error.into_inner()) = emergency;
    }

    fn set_live(&self, live: Option<LiveStatus>) {
        *self.live.write().unwrap_or_else(|error| error.into_inner()) = live;
    }
}

/// What listeners see while a DJ is on air.
fn live_title(live: &LiveStatus) -> TrackMetadata {
    if live.title.is_empty() {
        TrackMetadata {
            title: live.streamer_name.clone(),
            artist: String::new(),
        }
    } else {
        TrackMetadata {
            title: live.title.clone(),
            artist: live.streamer_name.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use tokio::sync::Semaphore;

    use super::*;
    use crate::broadcast::capture;
    use crate::broadcast::mixer::Silence;
    use crate::events::{Event, EventBus};
    use crate::stations::models::QueueItemKind;
    use crate::streamer::testsupport::{queued_songs, unavailable_db};

    #[derive(Clone)]
    struct FakePlayback {
        calls: Arc<Mutex<Vec<&'static str>>>,
        /// One permit lets one `hold` finish.
        holds: Arc<Semaphore>,
        /// One permit lets one `release` finish.
        releases: Arc<Semaphore>,
        /// Playing, and the current item.
        state: Arc<Mutex<(bool, Option<Uuid>)>>,
        live: SharedLive,
    }

    #[async_trait]
    impl Playback for FakePlayback {
        async fn hold(&self) -> Result<(), PipelineError> {
            assert!(self.live.read().unwrap().is_some(), "the DJ must be known before the hold");
            self.calls.lock().unwrap().push("hold");
            self.holds.acquire().await.unwrap().forget();
            Ok(())
        }
        async fn release(&self) -> Result<(), PipelineError> {
            self.calls.lock().unwrap().push("release");
            self.releases.acquire().await.unwrap().forget();
            Ok(())
        }
        async fn status(&self) -> Result<StatusEvent, PipelineError> {
            let (playing, item) = *self.state.lock().unwrap();
            Ok(state(playing, item, self.live.read().unwrap().clone()))
        }
        async fn overlay_taken(&self, _: Uuid) {
            self.calls.lock().unwrap().push("overlay taken");
        }
        async fn overlay_missed(&self, _: Uuid) {
            self.calls.lock().unwrap().push("overlay missed");
        }
    }

    fn state(playing: bool, queue_item_id: Option<Uuid>, live: Option<LiveStatus>) -> StatusEvent {
        StatusEvent::State {
            playing,
            queue_item_id,
            song_index: 0,
            total: 0,
            elapsed: 0,
            title: String::new(),
            artist: String::new(),
            artists: Vec::new(),
            duration: 0,
            live,
            recovering: false,
            emergency: None,
        }
    }

    fn song_change(item: Uuid) -> StatusEvent {
        StatusEvent::SongChange {
            queue_item_id: Some(item),
            song_index: 0,
            total: 0,
            elapsed: 0,
            title: String::new(),
            artist: String::new(),
            artists: Vec::new(),
            duration: 0,
            live: None,
        }
    }

    fn dj(name: &str) -> LiveStatus {
        LiveStatus {
            broadcast_id: Uuid::new_v4(),
            streamer_id: Uuid::new_v4(),
            streamer_name: name.into(),
            title: String::new(),
            started_at: Utc::now(),
        }
    }

    fn metadata(title: &str, artist: &str) -> Option<TrackMetadata> {
        Some(TrackMetadata {
            title: title.into(),
            artist: artist.into(),
        })
    }

    struct Station {
        playback: FakePlayback,
        engine: mpsc::UnboundedSender<EngineEvent>,
        playout_status: broadcast::Sender<StatusEvent>,
        playout_title: watch::Sender<Option<TrackMetadata>>,
        refresh: Arc<Notify>,
        pauses: mpsc::UnboundedSender<bool>,
        status: broadcast::Receiver<StatusEvent>,
        title: watch::Receiver<Option<TrackMetadata>>,
        history: mpsc::UnboundedReceiver<HistoryEntry>,
        shows: mpsc::UnboundedReceiver<Notice>,
        announced: SharedAnnounced,
        published: broadcast::Receiver<Arc<Event>>,
        queue: Arc<QueueManager>,
        songs: Vec<SongInfo>,
    }

    impl Station {
        fn start() -> Self {
            Self::with_songs(queued_songs(&["First", "Second"]))
        }

        fn with_songs(songs: Vec<SongInfo>) -> Self {
            let queue = Arc::new(QueueManager::new(unavailable_db(), Uuid::new_v4(), String::new(), songs.clone(), 0));
            let live = SharedLive::default();
            let announced = SharedAnnounced::default();
            let bus = EventBus::new();
            let (_, published) = bus.subscribe();
            let playback = FakePlayback {
                calls: Arc::default(),
                holds: Arc::new(Semaphore::new(0)),
                releases: Arc::new(Semaphore::new(0)),
                state: Arc::default(),
                live: live.clone(),
            };
            let (program, _) = ProgramEngine::start(Box::new(Silence), capture::channel().0, |_| {}, |_| {}).unwrap();
            program.stop();
            let (engine, events) = mpsc::unbounded_channel();
            let (playout_status, playout_status_rx) = broadcast::channel(4);
            let (playout_title, playout_title_rx) = watch::channel(metadata("Song", "Band"));
            let (status_tx, status) = broadcast::channel(64);
            let (title_tx, title) = watch::channel(metadata("Song", "Band"));
            let (history_tx, history) = mpsc::unbounded_channel();
            let (shows_tx, shows) = mpsc::unbounded_channel();
            let refresh = Arc::new(Notify::new());
            let (pauses, pauses_rx) = mpsc::unbounded_channel();
            tokio::spawn(
                OnAir {
                    playback: playback.clone(),
                    engine: Arc::new(program),
                    queue: queue.clone(),
                    live,
                    announced: announced.clone(),
                    emergency: SharedEmergency::default(),
                    published: StationEvents::new(bus, queue.station_id(), false),
                    events,
                    playout_status: playout_status_rx,
                    playout_title: playout_title_rx,
                    refresh: refresh.clone(),
                    pauses: pauses_rx,
                    paused: false,
                    status: status_tx,
                    title: title_tx,
                    history: history_tx,
                    shows: shows_tx,
                    logged: Logged::Nothing,
                    overlays: Vec::new(),
                    deck: None,
                    release: None,
                }
                .run(),
            );
            Self {
                playback,
                engine,
                playout_status,
                playout_title,
                refresh,
                pauses,
                status,
                title,
                history,
                shows,
                announced,
                published,
                queue,
                songs,
            }
        }

        fn play(&self, playing: bool, item: Option<Uuid>) {
            *self.playback.state.lock().unwrap() = (playing, item);
        }

        fn calls(&self) -> Vec<&'static str> {
            self.playback.calls.lock().unwrap().clone()
        }

        async fn called(&self, calls: &[&str]) {
            in_time(async {
                while self.calls() != calls {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await;
        }

        async fn next_status(&mut self) -> StatusEvent {
            in_time(self.status.recv()).await.unwrap()
        }

        async fn next_entry(&mut self) -> HistoryEntry {
            in_time(self.history.recv()).await.unwrap()
        }

        /// Everything sent so far has been handled.
        async fn settle(&mut self) {
            self.refresh.notify_one();
            // The refresh has the lowest priority.
            self.next_status().await;
        }
    }

    async fn in_time<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(5), future).await.expect("in time")
    }

    fn live_of(event: &StatusEvent) -> Option<&LiveStatus> {
        let (StatusEvent::State { live, .. } | StatusEvent::SongChange { live, .. }) = event;
        live.as_ref()
    }

    #[tokio::test]
    async fn a_takeover_holds_the_playout_before_it_is_announced() {
        let mut station = Station::start();
        let ana = dj("Ana");
        station.engine.send(EngineEvent::OnAir(ana.clone())).unwrap();

        station.called(&["hold"]).await;
        assert_eq!(*station.title.borrow_and_update(), metadata("Ana", ""));
        assert!(station.status.is_empty());
        assert!(station.history.is_empty());

        station.playback.holds.add_permits(1);
        assert_eq!(live_of(&station.next_status().await), Some(&ana));
        assert!(matches!(station.next_entry().await, HistoryEntry::Live(live) if live == ana));
    }

    #[tokio::test]
    async fn an_overlay_is_logged_without_ending_the_song() {
        let mut station = Station::start();
        let [song, overlay] = [0, 1].map(|index| station.songs[index].queue_item_id);
        station.play(true, Some(song));
        station.settle().await;
        assert!(matches!(station.next_entry().await, HistoryEntry::Item(item, _) if item.queue_item_id == song));

        station.engine.send(EngineEvent::OverlayBegun(overlay)).unwrap();
        station.called(&["overlay taken"]).await;
        assert!(station.history.is_empty());
        station.engine.send(EngineEvent::OverlayOver(overlay)).unwrap();
        let entry = station.next_entry().await;
        assert!(
            matches!(&entry, HistoryEntry::Overlay { item, started_at, ended_at } if item.queue_item_id == overlay && started_at <= ended_at),
            "{entry:?}"
        );
        station.settle().await;
        assert!(station.history.is_empty(), "the song goes on");
        assert_eq!(*station.title.borrow(), metadata("Song", "Band"));

        // One that waited for its turn, and one that did not get it.
        for event in [EngineEvent::OverlayTaken(song), EngineEvent::OverlayTaken(overlay)] {
            station.engine.send(event).unwrap();
        }
        station.called(&["overlay taken"; 3]).await;
        station.queue.reload_songs(Vec::new(), false);
        station.engine.send(EngineEvent::OverlayOver(song)).unwrap();
        station.engine.send(EngineEvent::OverlayBegun(overlay)).unwrap();
        station.engine.send(EngineEvent::OverlayOver(overlay)).unwrap();
        assert!(matches!(station.next_entry().await, HistoryEntry::Overlay { item, .. } if item.queue_item_id == overlay));
        assert_eq!(
            station.calls()[3..],
            ["overlay missed"],
            "taken once, and nobody waits for the other"
        );
        station.queue.reload_songs(station.songs.clone(), false);

        // The station stops in the middle of one.
        station.engine.send(EngineEvent::OverlayBegun(overlay)).unwrap();
        station.engine.send(EngineEvent::Stopped).unwrap();
        assert!(matches!(station.next_entry().await, HistoryEntry::Overlay { .. }));
        assert!(matches!(station.next_entry().await, HistoryEntry::End));
    }

    #[tokio::test]
    async fn a_jingle_of_the_deck_is_logged_beside_a_song_and_a_dj() {
        let mut station = Station::start();
        let song = station.songs[0].queue_item_id;
        station.play(true, Some(song));
        station.settle().await;
        assert!(matches!(station.next_entry().await, HistoryEntry::Item(..)));

        station.engine.send(EngineEvent::DeckBegun("Applause".into())).unwrap();
        station.settle().await;
        assert!(station.history.is_empty(), "stored once it is over");
        assert_eq!(*station.title.borrow(), metadata("Song", "Band"), "listeners keep the title");
        // It goes on when a DJ takes over.
        station.playback.holds.add_permits(1);
        station.engine.send(EngineEvent::OnAir(dj("Ana"))).unwrap();
        assert!(matches!(station.next_entry().await, HistoryEntry::Live(_)));
        station.engine.send(EngineEvent::DeckOver).unwrap();
        let entry = station.next_entry().await;
        assert!(
            matches!(&entry, HistoryEntry::Deck { title, started_at, ended_at } if title == "Applause" && started_at <= ended_at),
            "{entry:?}"
        );
        assert_eq!(*station.title.borrow(), metadata("Ana", ""));

        // The station stops in the middle of one.
        station.engine.send(EngineEvent::DeckBegun("Bell".into())).unwrap();
        station.engine.send(EngineEvent::Stopped).unwrap();
        assert!(matches!(station.next_entry().await, HistoryEntry::Deck { title, .. } if title == "Bell"));
        assert!(matches!(station.next_entry().await, HistoryEntry::End));
    }

    fn stand_in(title: &str) -> Arc<EmergencyTrack> {
        Arc::new(EmergencyTrack {
            song_id: Uuid::new_v4(),
            title: title.into(),
            artist: "Reserve".into(),
            artists: vec!["Reserve".into()],
            album: String::new(),
            duration: 200,
            has_cover: false,
        })
    }

    fn emergency_of(event: &StatusEvent) -> Option<&str> {
        match event {
            StatusEvent::State { emergency, .. } => emergency.as_ref().map(|song| song.track.title.as_str()),
            StatusEvent::SongChange { .. } => panic!("no state: {event:?}"),
        }
    }

    impl Station {
        fn published(&mut self) -> Vec<&'static str> {
            std::iter::from_fn(|| self.published.try_recv().ok())
                .map(|event| event.data.event_type())
                .collect()
        }
    }

    #[tokio::test]
    async fn a_song_that_stands_in_is_what_listeners_and_the_history_see() {
        let mut station = Station::start();
        let [failed, next] = [0, 1].map(|index| station.songs[index].queue_item_id);
        station.play(true, Some(failed));
        station.settle().await;
        assert!(matches!(station.next_entry().await, HistoryEntry::Item(..)));
        // The pipeline breaks down, which also takes its title away.
        station.play(false, Some(failed));
        station.playout_status.send(state(false, Some(failed), None)).unwrap();
        station.next_status().await;
        assert!(matches!(station.next_entry().await, HistoryEntry::End));

        for title in ["Calm", "Quiet"] {
            station.engine.send(EngineEvent::EmergencyBegun(stand_in(title))).unwrap();
            assert_eq!(emergency_of(&station.next_status().await), Some(title));
            assert_eq!(*station.title.borrow_and_update(), metadata(title, "Reserve"));
            let entry = station.next_entry().await;
            assert!(
                matches!(&entry, HistoryEntry::Emergency(_, track) if track.title == title),
                "{entry:?}"
            );
            // The next attempt fails as well.
            station.playout_title.send_replace(None);
            station.playout_status.send(state(false, Some(failed), None)).unwrap();
            assert_eq!(emergency_of(&station.next_status().await), Some(title));
            station.settle().await;
            assert!(station.history.is_empty(), "the entry of the song stays open");
            assert_eq!(*station.title.borrow_and_update(), metadata(title, "Reserve"));
        }
        assert_eq!(station.published(), ["emergency.started"], "once, not for every song");

        // Playback has started, but is not heard yet.
        station.queue.finish_current().await;
        station.queue.reselect_current();
        station.play(true, Some(next));
        station.playout_title.send_replace(metadata("Second", "Band"));
        station.playout_status.send(song_change(next)).unwrap();
        assert!(matches!(station.next_status().await, StatusEvent::SongChange { .. }));
        assert_eq!(emergency_of(&station.next_status().await), Some("Quiet"));
        assert!(station.history.is_empty());

        station.engine.send(EngineEvent::EmergencyOver).unwrap();
        assert_eq!(emergency_of(&station.next_status().await), None);
        assert!(matches!(station.next_entry().await, HistoryEntry::Item(song, _) if song.queue_item_id == next));
        assert_eq!(*station.title.borrow_and_update(), metadata("Second", "Band"));
        assert_eq!(station.published(), ["emergency.ended"]);
    }

    #[tokio::test]
    async fn a_dj_or_the_end_of_the_station_ends_an_emergency() {
        let mut station = Station::start();
        station.playback.holds.add_permits(1);
        station.engine.send(EngineEvent::EmergencyBegun(stand_in("Calm"))).unwrap();
        assert!(matches!(station.next_entry().await, HistoryEntry::Emergency(..)));
        let ana = dj("Ana");
        station.engine.send(EngineEvent::EmergencyOver).unwrap();
        station.engine.send(EngineEvent::OnAir(ana.clone())).unwrap();
        assert!(matches!(station.next_entry().await, HistoryEntry::End));
        assert!(matches!(station.next_entry().await, HistoryEntry::Live(live) if live == ana));
        assert_eq!(*station.title.borrow_and_update(), metadata("Ana", ""));

        station.engine.send(EngineEvent::Over(ana.broadcast_id)).unwrap();
        assert!(matches!(station.next_entry().await, HistoryEntry::End));
        station.engine.send(EngineEvent::EmergencyBegun(stand_in("Quiet"))).unwrap();
        assert!(matches!(station.next_entry().await, HistoryEntry::Emergency(..)));
        station.engine.send(EngineEvent::Stopped).unwrap();
        assert!(matches!(station.next_entry().await, HistoryEntry::End));
        assert!(in_time(station.history.recv()).await.is_none());
        assert_eq!(
            station.published(),
            ["emergency.started", "emergency.ended", "emergency.started", "emergency.ended"]
        );
    }

    #[tokio::test]
    async fn the_next_song_is_announced_when_the_remainder_is_over() {
        let mut station = Station::start();
        let ana = dj("Ana");
        let next = station.songs[0].queue_item_id;
        station.playback.holds.add_permits(1);
        station.engine.send(EngineEvent::OnAir(ana.clone())).unwrap();
        station.next_status().await;
        station.next_entry().await;

        // The song starts under the DJ, who is still heard.
        station.engine.send(EngineEvent::PlayoutNeeded).unwrap();
        station.called(&["hold", "release"]).await;
        station.play(true, Some(next));
        station.playout_title.send_replace(metadata("Next", "Band"));
        station.playout_status.send(song_change(next)).unwrap();
        station.settle().await;
        assert!(station.status.is_empty(), "only the refresh may be published");
        assert!(station.history.is_empty());
        assert_eq!(*station.title.borrow_and_update(), metadata("Ana", ""));

        // `release` still waits, which must not delay the announcement.
        station.engine.send(EngineEvent::Over(ana.broadcast_id)).unwrap();
        let status = station.next_status().await;
        assert!(matches!(&status, StatusEvent::State { queue_item_id: Some(item), live: None, .. } if *item == next));
        assert!(matches!(station.next_entry().await, HistoryEntry::Item(song, _) if song.queue_item_id == next));
        assert_eq!(*station.title.borrow_and_update(), metadata("Next", "Band"));
    }

    #[tokio::test]
    async fn the_next_dj_waits_for_the_release_before_holding_again() {
        let mut station = Station::start();
        station.playback.holds.add_permits(2);
        station.engine.send(EngineEvent::OnAir(dj("Ana"))).unwrap();
        station.next_status().await;
        station.engine.send(EngineEvent::PlayoutNeeded).unwrap();
        let ben = dj("Ben");
        station.engine.send(EngineEvent::OnAir(ben.clone())).unwrap();
        station.called(&["hold", "release"]).await;

        station.playback.releases.add_permits(1);
        assert_eq!(live_of(&station.next_status().await), Some(&ben));
        assert_eq!(station.calls(), ["hold", "release", "hold"]);
        assert!(matches!(station.next_entry().await, HistoryEntry::Live(live) if live.streamer_name == "Ana"));
        assert!(matches!(station.next_entry().await, HistoryEntry::Live(live) if live.streamer_name == "Ben"));
    }

    #[tokio::test]
    async fn titles_reach_the_mounts_only_from_the_dj_on_air() {
        let mut station = Station::start();
        let ana = dj("Ana");
        station.playback.holds.add_permits(1);
        station.engine.send(EngineEvent::OnAir(ana.clone())).unwrap();
        station.next_status().await;

        let title = |broadcast_id, title: &str| EngineEvent::Title {
            broadcast_id,
            title: title.into(),
            ahead: Duration::from_secs(4),
        };
        station.engine.send(title(Uuid::new_v4(), "Somebody else")).unwrap();
        station.engine.send(title(ana.broadcast_id, "Morning show")).unwrap();
        let status = station.next_status().await;
        assert_eq!(live_of(&status).unwrap().title, "Morning show");
        assert_eq!(*station.title.borrow_and_update(), metadata("Morning show", "Ana"));
        assert!(matches!(station.next_entry().await, HistoryEntry::Live(live) if live.title.is_empty()));
        assert!(matches!(station.next_entry().await, HistoryEntry::Live(live) if live.title == "Morning show"));
        station.settle().await;
        assert!(station.history.is_empty());

        // The track list of the show learns the same, and when it is over.
        station.engine.send(EngineEvent::Over(ana.broadcast_id)).unwrap();
        station.settle().await;
        let mut told = Vec::new();
        while let Ok(Notice { at, news }) = station.shows.try_recv() {
            if matches!(&news, News::Title { title, .. } if !title.is_empty()) {
                assert!(at >= ana.started_at + TimeDelta::seconds(4), "it is still buffered");
            }
            told.push(match news {
                News::Title { broadcast_id, title } if broadcast_id == ana.broadcast_id => title,
                News::Over(broadcast_id) if broadcast_id == ana.broadcast_id => "over".into(),
                other => panic!("{other:?}"),
            });
        }
        assert_eq!(told, ["", "Morning show", "over"]);
    }

    #[tokio::test]
    async fn the_history_follows_what_is_audible() {
        let mut station = Station::start();
        let first = station.songs[0].queue_item_id;

        // Skipping while paused changes the song, but nobody hears it.
        station.play(false, Some(first));
        station.playout_status.send(song_change(first)).unwrap();
        station.next_status().await;
        station.settle().await;
        assert!(station.history.is_empty());

        // Resumed, and announced twice.
        station.play(true, Some(first));
        station.settle().await;
        station.playout_status.send(song_change(first)).unwrap();
        station.next_status().await;
        assert!(matches!(station.next_entry().await, HistoryEntry::Item(song, 0) if song.queue_item_id == first));

        // The queue ran empty while the pipeline still reports the old state.
        station.playout_status.send(state(false, None, None)).unwrap();
        station.next_status().await;
        assert!(matches!(station.next_entry().await, HistoryEntry::End));

        // It goes on later in the song.
        let mut resumed = state(true, Some(first), None);
        if let StatusEvent::State { elapsed, .. } = &mut resumed {
            *elapsed = 17;
        }
        station.play(true, Some(first));
        station.playout_status.send(resumed).unwrap();
        assert!(matches!(station.next_entry().await, HistoryEntry::Item(song, 17) if song.queue_item_id == first));
        station.engine.send(EngineEvent::Stopped).unwrap();
        assert!(matches!(station.next_entry().await, HistoryEntry::End));
        assert!(
            in_time(station.history.recv()).await.is_none(),
            "the history must be complete after a stop"
        );
    }

    #[tokio::test]
    async fn a_hidden_title_leaves_the_announced_song_until_a_dj_or_silence() {
        let mut songs = queued_songs(&["First", "Jingle"]);
        songs[1].kind = QueueItemKind::Jingle;
        songs[1].show_title = false;
        let mut station = Station::with_songs(songs);
        let [first, jingle] = [0, 1].map(|index| station.songs[index].clone());
        let announced = |station: &Station| {
            let announced = station.announced.read().unwrap();
            announced.as_ref().map(|announced| (announced.item.queue_item_id, announced.since))
        };

        station.play(true, Some(first.queue_item_id));
        station.settle().await;
        let since = announced(&station).expect("the song is announced");
        assert_eq!(since.0, first.queue_item_id);
        assert!(matches!(station.next_entry().await, HistoryEntry::Item(song, _) if song.queue_item_id == first.queue_item_id));

        station.queue.finish_current().await;
        station.queue.reselect_current();
        station.play(true, Some(jingle.queue_item_id));
        station.settle().await;
        assert_eq!(announced(&station), Some(since));
        // The history of the panel shows what was really played.
        assert!(matches!(station.next_entry().await, HistoryEntry::Item(song, _) if song.queue_item_id == jingle.queue_item_id));

        station.playback.holds.add_permits(1);
        let ana = dj("Ana");
        station.engine.send(EngineEvent::OnAir(ana.clone())).unwrap();
        station.next_status().await;
        assert_eq!(announced(&station), None);
        station.engine.send(EngineEvent::Over(ana.broadcast_id)).unwrap();
        station.next_status().await;
        assert_eq!(announced(&station), None, "the song before the DJ is long gone");
    }

    #[tokio::test]
    async fn a_pause_is_over_before_the_next_song_is_heard() {
        let mut station = Station::start();
        let (first, second) = (station.songs[0].queue_item_id, station.songs[1].queue_item_id);
        station.play(true, Some(first));
        station.settle().await;
        assert!(matches!(station.next_entry().await, HistoryEntry::Item(..)));

        station.play(false, Some(first));
        station.pauses.send(true).unwrap();
        station.pauses.send(true).unwrap();
        station.settle().await;
        assert!(matches!(station.next_entry().await, HistoryEntry::Paused));
        assert!(matches!(station.next_entry().await, HistoryEntry::End));

        // Resumed with another song.
        station.queue.reload_songs(vec![station.songs[1].clone()], false);
        station.play(true, Some(second));
        station.pauses.send(false).unwrap();
        station.playout_status.send(song_change(second)).unwrap();
        assert!(matches!(station.next_entry().await, HistoryEntry::Resumed));
        assert!(matches!(station.next_entry().await, HistoryEntry::Item(song, _) if song.queue_item_id == second));
        station.pauses.send(false).unwrap();
        station.settle().await;
        assert!(station.history.is_empty());
    }

    #[tokio::test]
    async fn a_refresh_never_overtakes_older_events() {
        let mut station = Station::start();
        let first = station.songs[0].queue_item_id;
        station.play(false, Some(first));
        // Both are waiting when the task gets to run.
        station.refresh.notify_one();
        for _ in 0..3 {
            station.playout_status.send(song_change(first)).unwrap();
        }
        let mut last = station.next_status().await;
        for _ in 0..3 {
            last = station.next_status().await;
        }
        assert!(matches!(last, StatusEvent::State { playing: false, .. }), "got {last:?}");
    }
}
