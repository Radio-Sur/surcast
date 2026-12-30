//! One independent worker per mount: encodes the program, sends it, and
//! reconnects on its own.

use std::convert::Infallible;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Serialize;
use tokio::runtime::Handle;
use tokio::sync::{oneshot, watch, Notify};
use tokio::time::Instant;
use uuid::Uuid;

use super::encoder::{EncodedStream, Encoder, EncoderError};
use super::format::EncoderSpec;
use super::icecast_source::{self, SourceConnection, SourceError, SourceTarget};
use super::PcmBlock;
use crate::events::{EventData, StationEvents};
use crate::icecast::connection::http_client;
use crate::streamer::pipeline::TrackMetadata;

/// Where and how one mount is broadcast.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct MountOutput {
    pub mount_id: Uuid,
    /// `host:port` or a URL, as in the Icecast settings.
    pub endpoint: String,
    pub accept_any_certificate: bool,
    pub source_password: String,
    /// Unencoded, with one leading slash.
    pub path: String,
    pub spec: EncoderSpec,
    pub station_name: String,
    pub description: String,
    pub is_public: bool,
}

/// Leaves out the password.
impl fmt::Debug for MountOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MountOutput")
            .field("mount_id", &self.mount_id)
            .field("endpoint", &self.endpoint)
            .field("accept_any_certificate", &self.accept_any_certificate)
            .field("path", &self.path)
            .field("spec", &self.spec)
            .field("station_name", &self.station_name)
            .field("description", &self.description)
            .field("is_public", &self.is_public)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OutputState {
    /// Not on air yet, and nothing went wrong so far.
    Connecting,
    Connected,
    /// Failed because of `error`. Tries again on its own and stays in this
    /// state until it is connected.
    Retrying,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct OutputStatus {
    pub mount_id: Uuid,
    pub state: OutputState,
    /// Since when it is in this state.
    pub since: DateTime<Utc>,
    /// `<code>: <detail in English>`, see [`Failure`] and [`SourceError`].
    pub error: Option<String>,
}

/// Why a mount went off air.
enum Failure {
    Source(SourceError),
    Encoder(EncoderError),
}

impl From<SourceError> for Failure {
    fn from(error: SourceError) -> Self {
        Self::Source(error)
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(error) => error.fmt(f),
            Self::Encoder(EncoderError::Overflow) => f.write_str("too_slow: the connection does not keep up with the bitrate"),
            Self::Encoder(EncoderError::Unavailable(detail) | EncoderError::Failed(detail)) => write!(f, "encoder: {detail}"),
        }
    }
}

#[derive(Clone, Copy)]
struct Timing {
    source: icecast_source::Timing,
    retry_first: Duration,
    retry_max: Duration,
    /// A connection that lasted this long was not part of a failing series.
    stable: Duration,
    /// A mount that never connected counts as down after this time. Until then
    /// Icecast may still hold the connection of the previous run.
    first_connect: Duration,
}

const TIMING: Timing = Timing {
    source: icecast_source::Timing {
        connect: Duration::from_secs(10),
        answer: Duration::from_secs(10),
        stall: Duration::from_secs(8),
        close: Duration::from_secs(2),
    },
    retry_first: Duration::from_millis(500),
    retry_max: Duration::from_secs(15),
    stable: Duration::from_secs(60),
    first_connect: Duration::from_secs(10),
};

/// Doubles from `first` to `max`.
pub(crate) struct Backoff {
    first: Duration,
    max: Duration,
    next: Duration,
}

impl Backoff {
    pub fn new(first: Duration, max: Duration) -> Self {
        Self { first, max, next: first }
    }

    pub fn delay(&mut self) -> Duration {
        let delay = self.next;
        self.next = (delay * 2).min(self.max);
        delay
    }

    pub fn reset(&mut self) {
        self.next = self.first;
    }
}

/// All mounts of one station.
pub(crate) struct OutputSet {
    state: Mutex<SetState>,
    titles: watch::Receiver<Option<TrackMetadata>>,
    runtime: Handle,
    timing: Timing,
    events: StationEvents,
}

#[derive(Default)]
struct SetState {
    /// The first mounts were handed over.
    configured: bool,
    workers: Vec<Worker>,
    /// Stopped workers that may still hold their mount in Icecast.
    closing: Vec<Closed>,
    shut_down: bool,
}

impl OutputSet {
    /// `metadata` is the title on air; every connected mount that supports it
    /// follows the changes. Must be called within a tokio runtime, which then
    /// runs the workers.
    pub fn new(metadata: watch::Receiver<Option<TrackMetadata>>, events: StationEvents) -> Arc<Self> {
        Self::with_timing(metadata, events, TIMING)
    }

    fn with_timing(titles: watch::Receiver<Option<TrackMetadata>>, events: StationEvents, timing: Timing) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::default(),
            titles,
            runtime: Handle::current(),
            timing,
            events,
        })
    }

    /// Starts, restarts or stops workers so that they match `outputs`.
    /// Mounts whose configuration did not change keep their connection, or
    /// try again at once if they have none. Ignored after [`Self::shutdown`].
    pub fn configure(&self, outputs: Vec<MountOutput>) {
        let mut state = lock(&self.state);
        if state.shut_down {
            return;
        }
        let resumed = self.events.restored && !state.configured;
        state.configured = true;
        let (mut kept, retired): (Vec<_>, Vec<_>) = std::mem::take(&mut state.workers)
            .into_iter()
            .partition(|worker| outputs.contains(&worker.mount.output));
        state.closing.retain(Closed::is_pending);
        state.closing.extend(retired.into_iter().map(Worker::stop));
        state.workers = outputs
            .into_iter()
            .map(
                |output| match kept.iter().position(|worker| worker.mount.output.mount_id == output.mount_id) {
                    Some(index) => {
                        let worker = kept.swap_remove(index);
                        worker.mount.retry_now.notify_waiters();
                        worker
                    }
                    None => self.spawn(output, state.closing.clone(), resumed),
                },
            )
            .collect();
    }

    /// Hands one block to every mount. Never blocks.
    pub fn push(&self, block: &PcmBlock) {
        for worker in &lock(&self.state).workers {
            worker.mount.push(block);
        }
    }

    pub fn status(&self) -> Vec<OutputStatus> {
        lock(&self.state)
            .workers
            .iter()
            .map(|worker| lock(&worker.mount.status).clone())
            .collect()
    }

    /// Disconnects everything for good and waits until Icecast released the
    /// mounts, or for a few seconds if it does not respond.
    pub async fn shutdown(&self) {
        let closing = {
            let mut state = lock(&self.state);
            state.shut_down = true;
            let retired = std::mem::take(&mut state.workers);
            state.closing.extend(retired.into_iter().map(Worker::stop));
            state.closing.clone()
        };
        for closed in closing {
            closed.wait().await;
        }
    }

    /// The worker connects once everything in `previous` has let go, because
    /// one of them may hold the same path. `resumed`: connecting is not news.
    fn spawn(&self, output: MountOutput, previous: Vec<Closed>, resumed: bool) -> Worker {
        let http = http_client(output.accept_any_certificate)
            .timeout(Duration::from_secs(5))
            // The audio does not go through a proxy either.
            .no_proxy()
            .build()
            .expect("metadata HTTP client configuration is valid");
        let mount = Arc::new(Mount {
            status: Mutex::new(OutputStatus {
                mount_id: output.mount_id,
                state: OutputState::Connecting,
                since: Utc::now(),
                error: None,
            }),
            output,
            feed: Mutex::default(),
            retry_now: Notify::new(),
            titles: self.titles.clone(),
            http,
            runtime: self.runtime.clone(),
            timing: self.timing,
            events: self.events.clone(),
            announced: Mutex::new(if resumed { Announced::Up } else { Announced::Nothing }),
        });
        let (stop, stopped) = oneshot::channel();
        let (closed_guard, closed) = watch::channel(());
        let task = mount.clone();
        self.runtime.spawn(async move {
            task.run(previous, stopped).await;
            drop(closed_guard);
        });
        Worker {
            mount,
            stop,
            closed: Closed(closed),
        }
    }
}

/// Dropping it stops the task as well.
struct Worker {
    mount: Arc<Mount>,
    stop: oneshot::Sender<()>,
    closed: Closed,
}

impl Worker {
    fn stop(self) -> Closed {
        drop(self.stop);
        self.closed
    }
}

/// Tells when a worker has finished. Its task holds the sender.
#[derive(Clone)]
struct Closed(watch::Receiver<()>);

impl Closed {
    fn is_pending(&self) -> bool {
        self.0.has_changed().is_ok()
    }

    async fn wait(mut self) {
        while self.0.changed().await.is_ok() {}
    }
}

/// What the readers of the events know about a mount.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Announced {
    Nothing,
    Up,
    Down,
}

/// What the worker's task shares with the [`OutputSet`].
struct Mount {
    output: MountOutput,
    status: Mutex<OutputStatus>,
    /// Takes the program while the mount is connected.
    feed: Mutex<Option<Feed>>,
    /// Cuts the wait before the next attempt short.
    retry_now: Notify,
    titles: watch::Receiver<Option<TrackMetadata>>,
    http: reqwest::Client,
    runtime: Handle,
    timing: Timing,
    events: StationEvents,
    announced: Mutex<Announced>,
}

struct Feed {
    encoder: Encoder,
    /// Taken by the first failure. The encoder stays for the worker to clean
    /// up, because stopping a pipeline can block.
    failed: Option<oneshot::Sender<EncoderError>>,
}

impl Mount {
    fn push(&self, block: &PcmBlock) {
        let mut feed = lock(&self.feed);
        let Some(Feed { encoder, failed }) = feed.as_mut() else { return };
        if failed.is_none() {
            return;
        }
        if let Err(error) = encoder.push(block) {
            let _ = failed.take().expect("checked above").send(error);
        }
    }

    async fn run(&self, previous: Vec<Closed>, stopped: oneshot::Receiver<()>) {
        // Out here, so that a stop in any state can close it properly.
        let mut connection = None;
        tokio::select! {
            _ = stopped => {}
            never = self.broadcast(previous, &mut connection) => match never {},
        }
        if let Some(connection) = connection {
            connection.close().await;
        }
        if *lock(&self.announced) == Announced::Up {
            self.announce_down(None);
        }
    }

    async fn broadcast(&self, previous: Vec<Closed>, connection: &mut Option<SourceConnection>) -> Infallible {
        for closed in previous {
            closed.wait().await;
        }
        let mut backoff = Backoff::new(self.timing.retry_first, self.timing.retry_max);
        let started = Instant::now();
        loop {
            let mut connected_at = None;
            let Err(failure) = self.session(connection, &mut connected_at).await;
            self.set_retrying(failure.to_string());
            if connected_at.is_some() || started.elapsed() >= self.timing.first_connect {
                self.announce_down(Some(failure.to_string()));
            }
            if connected_at.is_some_and(|at: Instant| at.elapsed() >= self.timing.stable) {
                backoff.reset();
            }
            let close = async {
                if let Some(connection) = connection.take() {
                    connection.close().await;
                }
            };
            let wait = async {
                tokio::select! {
                    () = tokio::time::sleep(backoff.delay()) => {}
                    () = self.retry_now.notified() => backoff.reset(),
                }
            };
            tokio::join!(close, wait);
        }
    }

    /// One connection from start to failure, with an encoder of its own: Ogg
    /// streams must begin with their headers.
    async fn session(&self, slot: &mut Option<SourceConnection>, connected_at: &mut Option<Instant>) -> Result<Infallible, Failure> {
        let target = SourceTarget::new(&self.output)?;
        let mut encoding = Encoding::start(self).await.map_err(Failure::Encoder)?;
        let connection = slot.insert(SourceConnection::open(&target, self.timing.source).await?);
        connection.claim(&target, &self.output).await?;
        let failed = encoding.go_live();
        *connected_at = Some(Instant::now());
        self.set_status(OutputState::Connected, None);
        self.announce_up();
        tracing::info!(mount = %self.output.path, "Mount connected");
        tokio::select! {
            result = encoding.pump(connection) => result,
            Ok(error) = failed => Err(Failure::Encoder(error)),
            never = self.follow_titles(&target), if self.output.spec.format.supports_metadata() => match never {},
        }
    }

    /// Keeps the title in Icecast up to date for as long as it is polled.
    async fn follow_titles(&self, target: &SourceTarget) -> Infallible {
        let mut titles = self.titles.clone();
        let mut backoff = Backoff::new(Duration::from_millis(250), Duration::from_secs(5));
        let mut failing = false;
        // A new connection starts without a title.
        let mut has_title = false;
        loop {
            let song = titles.borrow_and_update().as_ref().map(icecast_source::song_title);
            if song.is_some() || has_title {
                has_title = true;
                // Never cancelled for a newer title: the two requests could
                // arrive in the wrong order.
                match icecast_source::update_title(&self.http, target, song.as_deref().unwrap_or_default()).await {
                    Ok(()) => {
                        failing = false;
                        backoff.reset();
                    }
                    Err(error) => {
                        if !failing {
                            tracing::warn!(mount = %self.output.path, %error, "Icecast title update failed; retrying");
                            failing = true;
                        }
                        tokio::select! {
                            () = tokio::time::sleep(backoff.delay()) => {}
                            () = changed(&mut titles) => {}
                        }
                        continue;
                    }
                }
            }
            changed(&mut titles).await;
        }
    }

    fn set_retrying(&self, error: String) {
        if lock(&self.status).error.as_ref() == Some(&error) {
            tracing::debug!(mount = %self.output.path, %error, "Mount failed again");
        } else {
            tracing::warn!(mount = %self.output.path, %error, "Mount failed; retrying");
        }
        self.set_status(OutputState::Retrying, Some(error));
    }

    fn announce_up(&self) {
        if std::mem::replace(&mut *lock(&self.announced), Announced::Up) != Announced::Up {
            self.events.publish(EventData::MountConnected {
                mount_id: self.output.mount_id,
                path: self.output.path.clone(),
            });
        }
    }

    /// `error` is `None` when the mount is disconnected on purpose.
    fn announce_down(&self, error: Option<String>) {
        if std::mem::replace(&mut *lock(&self.announced), Announced::Down) != Announced::Down {
            self.events.publish(EventData::MountDisconnected {
                mount_id: self.output.mount_id,
                path: self.output.path.clone(),
                error,
            });
        }
    }

    fn set_status(&self, state: OutputState, error: Option<String>) {
        let mut status = lock(&self.status);
        if status.state != state {
            status.state = state;
            status.since = Utc::now();
        }
        status.error = error;
    }
}

/// The encoder of one session. Dropping it, also by cancellation, takes the
/// mount off the program.
struct Encoding<'a> {
    mount: &'a Mount,
    /// Until it moves into the feed.
    encoder: Option<Encoder>,
    /// `Some` until dropped.
    stream: Option<EncodedStream>,
}

impl<'a> Encoding<'a> {
    async fn start(mount: &'a Mount) -> Result<Self, EncoderError> {
        let spec = mount.output.spec;
        // Building a pipeline loads plugins.
        let (encoder, stream) = mount
            .runtime
            .spawn_blocking(move || Encoder::start(spec))
            .await
            .map_err(|error| EncoderError::Unavailable(error.to_string()))??;
        Ok(Self {
            mount,
            encoder: Some(encoder),
            stream: Some(stream),
        })
    }

    /// From now on the program is encoded. The receiver gets the failure that
    /// ends it.
    fn go_live(&mut self) -> oneshot::Receiver<EncoderError> {
        let (sender, failed) = oneshot::channel();
        *lock(&self.mount.feed) = self.encoder.take().map(|encoder| Feed {
            encoder,
            failed: Some(sender),
        });
        failed
    }

    async fn pump(&mut self, connection: &mut SourceConnection) -> Result<Infallible, Failure> {
        let stream = self.stream.as_mut().expect("present until dropped");
        loop {
            let chunk = tokio::select! {
                chunk = stream.next() => chunk,
                error = connection.failed() => return Err(error.into()),
            };
            match chunk {
                Some(Ok(bytes)) => connection.write(&bytes).await?,
                Some(Err(error)) => return Err(Failure::Encoder(error)),
                None => return Err(Failure::Encoder(EncoderError::Failed("the encoder stopped".to_owned()))),
            }
        }
    }
}

impl Drop for Encoding<'_> {
    fn drop(&mut self) {
        let feed = lock(&self.mount.feed).take();
        let encoding = (feed, self.encoder.take(), self.stream.take());
        // Stopping a pipeline waits for its threads.
        self.mount.runtime.spawn_blocking(move || drop(encoding));
    }
}

/// Resolves for a new title only, not when the sender is gone.
async fn changed(titles: &mut watch::Receiver<Option<TrackMetadata>>) {
    if titles.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::super::icecast_source::fake::{FakeIcecast, Reply};
    use super::*;
    use crate::broadcast::format::{AudioFormat, Container};
    use crate::broadcast::{BLOCK_SAMPLES, CHANNELS, SAMPLE_RATE};
    use gstreamer as gst;

    const FAST: Timing = Timing {
        source: icecast_source::Timing {
            connect: Duration::from_secs(2),
            answer: Duration::from_millis(500),
            stall: Duration::from_millis(500),
            close: Duration::from_millis(500),
        },
        retry_first: Duration::from_millis(50),
        retry_max: Duration::from_millis(400),
        stable: Duration::from_secs(60),
        first_connect: Duration::from_secs(60),
    };

    fn output(port: u16, path: &str, format: AudioFormat) -> MountOutput {
        MountOutput {
            mount_id: Uuid::new_v4(),
            endpoint: format!("127.0.0.1:{port}"),
            accept_any_certificate: false,
            source_password: "hunter2".to_owned(),
            path: path.to_owned(),
            spec: EncoderSpec {
                format,
                container: Container::Stream,
                bitrate_kbps: format.bitrates().last().copied().unwrap_or(0),
                sample_rate: format.sample_rates()[0],
                channels: 2,
            },
            station_name: "Station".to_owned(),
            description: String::new(),
            is_public: false,
        }
    }

    fn track(title: &str) -> Option<TrackMetadata> {
        Some(TrackMetadata {
            title: title.to_owned(),
            artist: String::new(),
        })
    }

    fn events(restored: bool) -> (StationEvents, tokio::sync::broadcast::Receiver<Arc<crate::events::Event>>) {
        let bus = crate::events::EventBus::new();
        let (_, receiver) = bus.subscribe();
        (StationEvents::new(bus, Uuid::new_v4(), restored), receiver)
    }

    /// A station on air: feeds a tone at real-time pace until dropped.
    struct Station {
        outputs: Arc<OutputSet>,
        titles: watch::Sender<Option<TrackMetadata>>,
        engine: tokio::task::JoinHandle<()>,
    }

    impl Drop for Station {
        fn drop(&mut self) {
            self.engine.abort();
        }
    }

    impl Station {
        fn start(timing: Timing) -> Self {
            Self::publishing_to(events(false).0, timing)
        }

        fn publishing_to(events: StationEvents, timing: Timing) -> Self {
            gst::init().unwrap();
            let (titles, receiver) = watch::channel(None);
            let outputs = OutputSet::with_timing(receiver, events, timing);
            let program = outputs.clone();
            let engine = tokio::spawn(async move {
                let mut ticks = tokio::time::interval(Duration::from_millis(20));
                let mut frame = 0;
                loop {
                    ticks.tick().await;
                    let mut samples = Vec::with_capacity(BLOCK_SAMPLES * 2);
                    for _ in 0..BLOCK_SAMPLES / CHANNELS {
                        let phase = f64::from(frame) * 440.0 * std::f64::consts::TAU / f64::from(SAMPLE_RATE);
                        frame = (frame + 1) % SAMPLE_RATE;
                        for _ in 0..CHANNELS {
                            samples.extend_from_slice(&((phase.sin() * 12_000.0) as i16).to_le_bytes());
                        }
                    }
                    program.push(&gst::Buffer::from_slice(samples));
                }
            });
            Self { outputs, titles, engine }
        }

        async fn until(&self, what: &str, condition: impl Fn(&[OutputStatus]) -> bool) -> Vec<OutputStatus> {
            for _ in 0..1000 {
                let status = self.outputs.status();
                if condition(&status) {
                    return status;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("timed out waiting until {what}: {:?}", self.outputs.status());
        }

        async fn until_connected(&self) -> Vec<OutputStatus> {
            self.until("everything is connected", |status| {
                status.iter().all(|status| status.state == OutputState::Connected)
            })
            .await
        }

        async fn until_retrying(&self, code: &str) -> OutputStatus {
            let failed = |status: &OutputStatus| {
                status.state == OutputState::Retrying && status.error.as_ref().is_some_and(|error| error.starts_with(&format!("{code}: ")))
            };
            let status = self.until(code, |status| status.iter().any(failed)).await;
            status.into_iter().find(failed).unwrap()
        }
    }

    #[test]
    fn backoff_doubles_up_to_the_limit() {
        let mut backoff = Backoff::new(TIMING.retry_first, TIMING.retry_max);
        let delays: Vec<_> = (0..7).map(|_| backoff.delay().as_secs_f64()).collect();
        assert_eq!(delays, [0.5, 1.0, 2.0, 4.0, 8.0, 15.0, 15.0]);
        backoff.reset();
        assert_eq!(backoff.delay(), TIMING.retry_first);
    }

    #[test]
    fn debug_output_hides_the_password() {
        let output = output(8000, "/a", AudioFormat::Mp3);
        assert!(!format!("{output:?}").contains(&output.source_password));
    }

    #[tokio::test]
    async fn a_mount_heals_after_icecast_restarts() {
        let server = FakeIcecast::start(&[]).await;
        let port = server.port;
        let station = Station::start(FAST);
        station.outputs.configure(vec![output(port, "/a.ogg", AudioFormat::Vorbis)]);
        station.until_connected().await;
        server.until("audio arrives", |log| log.audio[0].len() > 1000).await;

        server.kill().await;
        let first = station.until_retrying("unreachable").await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let later = station.until_retrying("unreachable").await;
        assert_eq!(first.since, later.since, "the outage must keep its beginning while attempts repeat");

        let server = FakeIcecast::listen(port, &[]).await;
        assert_eq!(station.until_connected().await[0].error, None);
        server.until("audio arrives again", |log| log.audio[0].len() > 1000).await;
        // Joinable only with the headers of a fresh encoder.
        let log = server.log.lock().unwrap();
        assert!(log.audio[0].starts_with(b"OggS"));
        assert!(log.audio[0].windows(7).any(|window| window == b"\x01vorbis"));
    }

    #[tokio::test]
    async fn an_outage_is_announced_once_however_often_it_is_retried() {
        let server = FakeIcecast::start(&[]).await;
        let port = server.port;
        let mount = output(port, "/a", AudioFormat::Mp3);
        for restored in [false, true] {
            let (publisher, mut events) = events(restored);
            let station = Station::publishing_to(publisher, FAST);
            let mut next = async || {
                let event = tokio::time::timeout(Duration::from_secs(10), events.recv()).await.unwrap().unwrap();
                match &event.data {
                    EventData::MountConnected { path, .. } => format!("{path} up"),
                    EventData::MountDisconnected { path, error, .. } => {
                        let error = error.as_deref().map(|error| error.split(':').next().unwrap());
                        format!("{path} down {}", error.unwrap_or("on purpose"))
                    }
                    other => panic!("unexpected {other:?}"),
                }
            };
            station.outputs.configure(vec![mount.clone()]);
            station.until_connected().await;
            if !restored {
                assert_eq!(next().await, "/a up");
            }
            let connections = server.log.lock().unwrap().sources.len();
            // Refused while the lost connection still counts, then accepted.
            server.kick_sources();
            assert_eq!(next().await, "/a down connection_lost");
            server
                .until("it connects again", |log| {
                    log.sources.len() > connections && log.active.contains("/a")
                })
                .await;
            assert_eq!(next().await, "/a up");
            // A mount added later is news on a restored station, too.
            station.outputs.configure(vec![mount.clone(), output(port, "/b", AudioFormat::Mp3)]);
            assert_eq!(next().await, "/b up");
            station.outputs.configure(vec![mount.clone()]);
            assert_eq!(next().await, "/b down on purpose");
            station.outputs.shutdown().await;
            assert_eq!(next().await, "/a down on purpose");
            assert!(events.is_empty());
        }
    }

    #[tokio::test]
    async fn a_mount_that_never_connects_is_announced_as_down_after_a_while() {
        let (publisher, mut events) = events(false);
        let station = Station::publishing_to(
            publisher,
            Timing {
                first_connect: Duration::from_millis(300),
                ..FAST
            },
        );
        let started = Instant::now();
        station.outputs.configure(vec![output(1, "/a", AudioFormat::Mp3)]);
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv()).await.unwrap().unwrap();
        assert!(started.elapsed() >= Duration::from_millis(300), "the first attempts may fail");
        assert!(matches!(&event.data, EventData::MountDisconnected { error: Some(error), .. } if error.starts_with("unreachable: ")));
        tokio::time::sleep(Duration::from_millis(700)).await;
        station.outputs.shutdown().await;
        assert!(events.is_empty());
    }

    #[tokio::test]
    async fn repeated_failures_are_spaced_out() {
        let server = FakeIcecast::start(&[Reply::Refuse("HTTP/1.0 401 Authentication Required\r\n\r\n"); 100]).await;
        let station = Station::start(FAST);
        station.outputs.configure(vec![output(server.port, "/a", AudioFormat::Mp3)]);
        station.until_retrying("unauthorized").await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        // After 0, 50, 150, 350, 750 and 1150 ms, plus the time of each
        // attempt; without growing delays it would be about 30.
        let attempts = server.log.lock().unwrap().sources.len();
        assert!((3..=7).contains(&attempts), "{attempts} attempts");
    }

    #[tokio::test]
    async fn applying_the_settings_again_retries_at_once() {
        let server = FakeIcecast::start(&[Reply::Refuse("HTTP/1.0 403 Forbidden\r\n\r\ntoo many sources connected")]).await;
        let station = Station::start(Timing {
            retry_first: Duration::from_secs(600),
            ..FAST
        });
        let outputs = vec![output(server.port, "/a", AudioFormat::Mp3)];
        station.outputs.configure(outputs.clone());
        let status = station.until_retrying("refused").await;
        assert_eq!(status.error.unwrap(), "refused: HTTP 403, too many sources connected");
        tokio::time::sleep(Duration::from_millis(100)).await;

        station.outputs.configure(outputs);
        station.until_connected().await;
    }

    #[tokio::test]
    async fn configure_touches_only_what_changed() {
        let server = FakeIcecast::start(&[]).await;
        let station = Station::start(FAST);
        let kept = output(server.port, "/kept", AudioFormat::Mp3);
        let mut left = output(server.port, "/left", AudioFormat::Mp3);
        let mut right = output(server.port, "/right", AudioFormat::Mp3);
        let removed = output(server.port, "/removed", AudioFormat::Mp3);
        station
            .outputs
            .configure(vec![kept.clone(), left.clone(), right.clone(), removed.clone()]);
        let before = station.until_connected().await;

        // Both paths are still taken when the new workers start.
        std::mem::swap(&mut left.path, &mut right.path);
        station.outputs.configure(vec![left.clone(), kept.clone(), right.clone()]);
        let after = station.until_connected().await;
        assert_eq!(
            after.iter().map(|status| status.mount_id).collect::<Vec<_>>(),
            [left.mount_id, kept.mount_id, right.mount_id]
        );
        assert_eq!(after[1].since, before[0].since, "the unchanged mount was restarted");
        server
            .until("the removed mount is free", |log| !log.active.contains("/removed"))
            .await;
        assert_eq!(
            server.log.lock().unwrap().sources.len(),
            6,
            "a mount was requested while it was still taken"
        );

        let mut new_password = kept.clone();
        new_password.source_password = "changed".to_owned();
        station.outputs.configure(vec![new_password]);
        server.until("the new password is used", |log| log.sources.len() == 7).await;
        station.until_connected().await;
        server.until("only one mount is left", |log| log.active.len() == 1).await;
    }

    #[tokio::test]
    async fn titles_reach_mp3_only_and_survive_failures_and_reconnects() {
        let server = FakeIcecast::start(&[]).await;
        server.fail_titles(2);
        let station = Station::start(FAST);
        station.titles.send_replace(track("First"));
        station.outputs.configure(vec![
            output(server.port, "/a", AudioFormat::Mp3),
            output(server.port, "/b", AudioFormat::Opus),
        ]);
        station.until_connected().await;
        server.until("two failures and a success", |log| log.titles.len() == 3).await;

        station.titles.send_replace(track("Second"));
        server.until("the new title is sent", |log| log.titles.len() == 4).await;
        server.kick_sources();
        server
            .until("it is sent again after the reconnect", |log| log.titles.len() == 5)
            .await;
        station.titles.send_replace(None);
        server.until("it is cleared", |log| log.titles.len() == 6).await;

        let log = server.log.lock().unwrap();
        for (request, song) in log.titles.iter().zip(["First", "First", "First", "Second", "Second", "+"]) {
            assert!(
                request.contains(&format!("&mount=%2Fa&song={song} HTTP")),
                "expected {song} in {request}"
            );
        }
    }

    #[tokio::test]
    async fn a_frozen_server_affects_only_its_own_mount() {
        let frozen = FakeIcecast::start(&[Reply::Freeze]).await;
        let healthy = FakeIcecast::start(&[]).await;
        let station = Station::start(FAST);
        // The buffers of both ends take a while to fill in real time, so the
        // program runs faster here.
        station.engine.abort();
        station.outputs.configure(vec![
            output(frozen.port, "/a", AudioFormat::Flac),
            output(healthy.port, "/b", AudioFormat::Mp3),
        ]);
        station.until_connected().await;

        let mut noise = 1_u32;
        let mut slowest = Duration::ZERO;
        let mut lost = None;
        for _ in 0..4000 {
            let samples: Vec<u8> = (0..BLOCK_SAMPLES)
                .flat_map(|_| {
                    noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    ((noise >> 16) as i16).to_le_bytes()
                })
                .collect();
            let block = gst::Buffer::from_slice(samples);
            let started = std::time::Instant::now();
            station.outputs.push(&block);
            slowest = slowest.max(started.elapsed());
            let status = station.outputs.status();
            assert_eq!(status[1].state, OutputState::Connected, "{:?}", status[1].error);
            if status[0].state == OutputState::Retrying {
                lost = status[0].error.clone();
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let error = lost.expect("the frozen server was never noticed");
        assert!(error.starts_with("connection_lost: ") || error.starts_with("too_slow: "), "{error}");
        assert!(slowest < Duration::from_millis(200), "a push took {slowest:?}");
    }

    #[tokio::test]
    async fn nothing_is_encoded_while_disconnected() {
        let server = FakeIcecast::start(&[Reply::Silence]).await;
        let station = Station::start(FAST);
        station.outputs.configure(vec![output(server.port, "/a", AudioFormat::Mp3)]);
        server.until("the request arrived", |log| log.sources.len() == 1).await;
        assert!(lock(&lock(&station.outputs.state).workers[0].mount.feed).is_none());
        station.until_connected().await;
        assert!(lock(&lock(&station.outputs.state).workers[0].mount.feed).is_some());
        server.kick_sources();
        station.until_retrying("connection_lost").await;
        assert!(lock(&lock(&station.outputs.state).workers[0].mount.feed).is_none());
    }

    #[tokio::test]
    async fn shutdown_frees_the_mounts_and_is_final() {
        let server = FakeIcecast::start(&[]).await;
        let station = Station::start(FAST);
        let outputs = vec![
            output(server.port, "/a", AudioFormat::Mp3),
            output(server.port, "/b", AudioFormat::Aac),
        ];
        station.outputs.configure(outputs.clone());
        station.until_connected().await;
        station.outputs.shutdown().await;
        assert!(server.log.lock().unwrap().active.is_empty(), "a mount is still taken");
        station.outputs.configure(outputs.clone());
        assert!(station.outputs.status().is_empty());

        // An immediate restart gets every mount at the first attempt.
        let restarted = Station::start(FAST);
        restarted.outputs.configure(outputs);
        restarted.until_connected().await;
        assert_eq!(server.log.lock().unwrap().sources.len(), 4);
    }

    #[tokio::test]
    async fn shutdown_does_not_wait_for_a_dead_server() {
        let server = FakeIcecast::start(&[Reply::Silence, Reply::Freeze]).await;
        let station = Station::start(TIMING);
        station.outputs.configure(vec![
            output(server.port, "/a", AudioFormat::Mp3),
            output(server.port, "/b", AudioFormat::Mp3),
        ]);
        server.until("both requests arrived", |log| log.sources.len() == 2).await;
        tokio::time::timeout(Duration::from_secs(4), station.outputs.shutdown())
            .await
            .expect("shutdown hangs");
    }

    struct RealIcecast {
        process: std::process::Child,
        dir: tempfile::TempDir,
        port: u16,
    }

    impl Drop for RealIcecast {
        fn drop(&mut self) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }

    impl RealIcecast {
        async fn start() -> Self {
            let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().display();
            let config = format!(
                "<icecast><limits><sources>10</sources><source-timeout>10</source-timeout></limits>\
                 <authentication><source-password>hunter2</source-password></authentication>\
                 <hostname>localhost</hostname>\
                 <listen-socket><port>{port}</port><bind-address>127.0.0.1</bind-address></listen-socket>\
                 <paths><logdir>{path}</logdir><webroot>{path}</webroot><adminroot>{path}</adminroot></paths></icecast>"
            );
            std::fs::write(dir.path().join("icecast.xml"), config).unwrap();
            let process = Self::spawn(dir.path());
            Self { process, dir, port }
        }

        /// `ICECAST` selects another version than the one in the toolchain.
        fn spawn(dir: &Path) -> std::process::Child {
            std::process::Command::new(std::env::var_os("ICECAST").unwrap_or_else(|| "icecast".into()))
                .arg("-c")
                .arg(dir.join("icecast.xml"))
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap()
        }

        fn restart(&mut self) {
            self.process.kill().unwrap();
            self.process.wait().unwrap();
            self.process = Self::spawn(self.dir.path());
        }
    }

    /// Seconds of audio and the codec that ffmpeg gets out of a mount.
    async fn listen(port: u16, path: &str) -> (f64, String) {
        let url = format!("http://127.0.0.1:{port}{}", path.replace(' ', "%20"));
        let probe = tokio::process::Command::new("ffprobe")
            .args(["-v", "error", "-show_entries", "stream=codec_name", "-of", "csv=p=0", &url])
            .output();
        // ffmpeg starts at 0 and jumps to the real position with the next Ogg
        // page. Counting samples instead keeps `-t` honest.
        let decode = tokio::process::Command::new("ffmpeg")
            .args(["-v", "error", "-i", &url, "-af", "asetpts=N/SR/TB", "-t", "2"])
            .args(["-f", "s16le", "-ar", "8000", "-ac", "1", "-"])
            .output();
        let (probe, decode) = tokio::time::timeout(Duration::from_secs(30), async { tokio::join!(probe, decode) })
            .await
            .unwrap_or_else(|_| panic!("{path} delivers nothing"));
        let samples = decode.unwrap().stdout;
        let loudest = samples
            .as_chunks::<2>()
            .0
            .iter()
            .map(|sample| i16::from_le_bytes(*sample).unsigned_abs())
            .max();
        assert!(loudest > Some(5_000), "{path} is silent: {loudest:?}");
        let codec = String::from_utf8(probe.unwrap().stdout).unwrap().trim().to_owned();
        (samples.len() as f64 / 16_000.0, codec)
    }

    async fn icy_title(port: u16, path: &str) -> String {
        let mut response = reqwest::Client::new()
            .get(format!("http://127.0.0.1:{port}{path}"))
            .header("Icy-MetaData", "1")
            .send()
            .await
            .unwrap();
        let mut received = Vec::new();
        while received.len() < 60_000 {
            received.extend_from_slice(&response.chunk().await.unwrap().unwrap());
        }
        let received = String::from_utf8_lossy(&received).into_owned();
        let start = received.rfind("StreamTitle='").expect("no title in the stream") + "StreamTitle='".len();
        received[start..].split("';").next().unwrap().to_owned()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "starts a real Icecast"]
    async fn a_real_icecast_serves_every_format() {
        let mut server = RealIcecast::start().await;
        let station = Station::start(TIMING);
        station.titles.send_replace(track("Zażółć gęślą jaźń"));
        let expected = [
            ("/a b.mp3", AudioFormat::Mp3, "mp3"),
            ("/a.aac", AudioFormat::Aac, "aac"),
            ("/vorbis.ogg", AudioFormat::Vorbis, "vorbis"),
            ("/opus.ogg", AudioFormat::Opus, "opus"),
            ("/flac.ogg", AudioFormat::Flac, "flac"),
        ];
        let outputs: Vec<_> = expected
            .iter()
            .map(|(path, format, _)| output(server.port, path, *format))
            .collect();
        let port = server.port;
        let check = || async {
            let heard = futures::future::join_all(expected.iter().map(|(path, _, _)| listen(port, path))).await;
            for ((path, _, codec), (seconds, heard_codec)) in expected.iter().zip(heard) {
                assert_eq!(heard_codec, *codec, "{path}");
                assert!((1.8..=2.1).contains(&seconds), "{path}: {seconds} s");
            }
        };

        station.outputs.configure(outputs.clone());
        station.until_connected().await;
        check().await;
        assert_eq!(icy_title(port, "/a%20b.mp3").await, "Zażółć gęślą jaźń");
        assert_eq!(icy_title(port, "/a.aac").await, "Zażółć gęślą jaźń");

        server.restart();
        station
            .until("the restart is noticed", |status| {
                status.iter().all(|status| status.state == OutputState::Retrying)
            })
            .await;
        let started = Instant::now();
        station.until_connected().await;
        assert!(started.elapsed() < Duration::from_secs(4), "healing took {:?}", started.elapsed());
        check().await;

        let mut intruder = outputs[0].clone();
        intruder.mount_id = Uuid::new_v4();
        let mut stranger = intruder.clone();
        stranger.source_password = "wrong".to_owned();
        let other = Station::start(TIMING);
        other.outputs.configure(vec![intruder]);
        other.until_retrying("mount_in_use").await;
        other.outputs.configure(vec![stranger]);
        other.until_retrying("unauthorized").await;
        other.outputs.shutdown().await;

        // Restarting right after a shutdown must never meet a taken mount.
        let mut station = station;
        for round in 0..20 {
            station.outputs.shutdown().await;
            station = Station::start(TIMING);
            station.outputs.configure(outputs.clone());
            station
                .until("all mounts connect again", |status| {
                    for status in status {
                        assert_eq!(status.error, None, "round {round}");
                    }
                    status.iter().all(|status| status.state == OutputState::Connected)
                })
                .await;
        }
        station.outputs.shutdown().await;
    }
}
