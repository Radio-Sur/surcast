//! The program of a station from start to end, with a stand-in for it.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use super::program::{self, CheckError, Software};
use super::session::{Processing, ProcessingState, ProcessingStatus, Settings, Timing};
use super::testsupport::{is_alive, stand_in, started, LICENSE_KEY};
use super::{repository, sync_all, Installation};
use crate::broadcast::format::{AudioFormat, Container, EncoderSpec};
use crate::broadcast::icecast_source::fake::FakeIcecast;
use crate::broadcast::mixer::PcmSource;
use crate::broadcast::output::MountOutput;
use crate::broadcast::processing::Samples;
use crate::broadcast::{BLOCK_FRAMES, BLOCK_SAMPLES, CHANNELS};
use crate::events::testsupport::{station, user};
use crate::events::{EventBus, StationEvents};
use crate::stations::handlers::stream::tests::recording_streamer;
use crate::stations::handlers::stream::StationLifecycleLocks;
use crate::streamer::pipeline::{PipelineConfig, PipelineError, PipelineEvent, PipelineInstance, PlaybackPipelineFactory, TrackMetadata};
use crate::streamer::testsupport::RecordingPipeline;
use crate::streamer::StationStreamer;

const FAST: Timing = Timing {
    start: Duration::from_secs(3),
    stall: Duration::from_millis(700),
    retry_first: Duration::from_millis(50),
    retry_max: Duration::from_millis(100),
    stable: Duration::from_secs(60),
};

/// Every frame tells its position, and the stand-in negates it.
const NEGATE: &str = "[Stand-in]\ngain=-1\ndelay=4096\n";
const POSITIONS: usize = 16_000;

fn numbered(position: usize) -> [i16; CHANNELS] {
    [(position % POSITIONS) as i16 + 1, (position / POSITIONS) as i16 + 1]
}

/// A stretch of the program that is heard without an interruption.
#[derive(Debug, PartialEq, Eq)]
struct Stretch {
    processed: bool,
    /// In frames, compared with the first stretch.
    delay: i64,
}

fn original(delay: i64) -> Stretch {
    Stretch { processed: false, delay }
}

fn processed(delay: i64) -> Stretch {
    Stretch { processed: true, delay }
}

/// Takes apart what was heard. Nothing but crossfades may lie in between.
fn stretches(heard: &[i16]) -> Vec<Stretch> {
    let mut found: Vec<(Stretch, usize)> = Vec::new();
    let mut gap = 0;
    let mut frames = heard.as_chunks::<CHANNELS>().0.iter().enumerate().peekable();
    let decode = |frame: &[i16; CHANNELS]| {
        let sign = frame[0].signum();
        let position = i64::from(frame[1] * sign - 1) * POSITIONS as i64 + i64::from(frame[0] * sign - 1);
        (sign < 0, position)
    };
    while let Some((index, frame)) = frames.next() {
        let (is_processed, position) = decode(frame);
        let mut length = 1;
        while frames
            .next_if(|(_, frame)| decode(frame) == (is_processed, position + length))
            .is_some()
        {
            length += 1;
        }
        if (length as usize) < BLOCK_FRAMES / 2 {
            gap += length as usize;
            continue;
        }
        assert!(gap <= 3 * BLOCK_FRAMES, "{gap} unknown frames before {index}");
        gap = 0;
        let stretch = Stretch {
            processed: is_processed,
            delay: index as i64 - position,
        };
        if found.last().is_none_or(|(last, _)| *last != stretch) {
            found.push((stretch, index));
        }
    }
    let first = found.first().map_or(0, |(stretch, _)| stretch.delay);
    found
        .into_iter()
        .map(|(stretch, _)| Stretch {
            delay: stretch.delay - first,
            ..stretch
        })
        .collect()
}

/// The audio thread of a station.
struct Station {
    processing: Processing,
    heard: Arc<Mutex<Vec<i16>>>,
    slowest: Arc<Mutex<Duration>>,
    stopped: Arc<AtomicBool>,
    home: tempfile::TempDir,
}

impl Drop for Station {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
    }
}

impl Station {
    fn start() -> Self {
        let (processing, mut processor) = Processing::with_timing(Uuid::new_v4(), FAST);
        let (heard, slowest, stopped) = (Arc::default(), Arc::default(), Arc::new(AtomicBool::new(false)));
        std::thread::spawn({
            let (heard, slowest, stopped): (Arc<Mutex<Vec<i16>>>, Arc<Mutex<Duration>>, _) =
                (Arc::clone(&heard), Arc::clone(&slowest), Arc::clone(&stopped));
            move || {
                let mut position = 0;
                while !stopped.load(Ordering::Relaxed) {
                    let mut samples: Samples = [0; BLOCK_SAMPLES];
                    for frame in samples.as_chunks_mut::<CHANNELS>().0 {
                        *frame = numbered(position);
                        position += 1;
                    }
                    let started = Instant::now();
                    processor.process(&mut samples);
                    let mut slowest = slowest.lock().unwrap();
                    *slowest = started.elapsed().max(*slowest);
                    drop(slowest);
                    heard.lock().unwrap().extend_from_slice(&samples);
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        });
        Self {
            processing,
            heard,
            slowest,
            stopped,
            home: tempfile::tempdir().unwrap(),
        }
    }

    fn settings(&self, preset: &str, license_key: &str) -> Settings {
        settings(self.home.path(), preset, license_key)
    }

    async fn until(&self, what: &str, condition: impl Fn(&ProcessingStatus) -> bool) -> ProcessingStatus {
        until(what, || self.processing.status(), condition).await
    }

    async fn until_running(&self) -> ProcessingStatus {
        self.until("it is heard", |status| status.state == ProcessingState::Running).await
    }

    async fn until_failed(&self, code: &str) -> String {
        let status = self
            .until(code, |status| {
                status.state == ProcessingState::Bypassed && status.error.as_ref().is_some_and(|error| error.starts_with(code))
            })
            .await;
        status.error.unwrap()
    }

    /// Long enough to end up in the recording.
    async fn listen(&self) {
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    fn stretches(&self) -> Vec<Stretch> {
        stretches(&self.heard.lock().unwrap())
    }

    fn started(&self) -> Vec<u32> {
        started(self.home.path())
    }
}

fn settings(home: &Path, preset: &str, license_key: &str) -> Settings {
    let path = home.join(format!("{}.sts", Uuid::new_v4()));
    std::fs::write(&path, preset).unwrap();
    Settings {
        software: Software {
            program: stand_in("good"),
            home: home.to_owned(),
            license_key: license_key.to_owned(),
        },
        preset: Some(path),
        installed_at: None,
        changed_at: Utc::now(),
    }
}

async fn until<T: std::fmt::Debug>(what: &str, read: impl Fn() -> T, condition: impl Fn(&T) -> bool) -> T {
    for _ in 0..1500 {
        let value = read();
        if condition(&value) {
            return value;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting until {what}: {:?}", read());
}

async fn until_dead(pid: u32) {
    until("the process is gone", || is_alive(pid), |alive| !alive).await;
}

fn frames(delay: Duration) -> i64 {
    (delay.as_millis() as usize * BLOCK_FRAMES / 20) as i64
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_it_on_and_off_leaves_no_gap() {
    let station = Station::start();
    station.listen().await;
    station.processing.configure(Some(station.settings(NEGATE, "")));
    let running = station.until_running().await;
    assert!(running.delay >= Duration::from_millis(4096 * 1000 / 44_100), "{:?}", running.delay);
    station.listen().await;
    let pid = station.started()[0];
    assert!(is_alive(pid));

    station.processing.configure(None);
    station
        .until("it is off", |status| status.state == ProcessingState::Off && status.delay.is_zero())
        .await;
    until_dead(pid).await;
    station.listen().await;
    assert_eq!(station.stretches(), [original(0), processed(frames(running.delay)), original(0)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn new_settings_replace_the_program_without_another_delay() {
    let station = Station::start();
    let first = station.settings(NEGATE, "");
    station.processing.configure(Some(first.clone()));
    let delay = frames(station.until_running().await.delay);
    station.processing.configure(Some(first));
    station.listen().await;
    assert_eq!(station.started().len(), 1, "the same settings must not restart it");

    station
        .processing
        .configure(Some(station.settings("[Stand-in]\ngain=-1\ndelay=1024\n", LICENSE_KEY)));
    station
        .until("it starts again", |status| status.state == ProcessingState::Starting)
        .await;
    station.until_running().await;
    station.listen().await;
    let started = station.started();
    assert_eq!(started.len(), 2);
    assert!(!is_alive(started[0]) && is_alive(started[1]));
    assert_eq!(
        station.stretches(),
        [original(0), processed(delay), original(delay), processed(delay)]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_is_bridged_and_explained_until_it_is_given_up() {
    let station = Station::start();
    // Dies after two seconds, so that it is heard each time.
    let settings = station.settings("[Stand-in]\ngain=-1\ndelay=4096\nfail=1\nafter=100000\n", LICENSE_KEY);
    station.processing.configure(Some(settings.clone()));
    let delay = frames(station.until_running().await.delay);
    let error = station.until_failed("ended").await;
    assert_eq!(error, "ended: out of ideas, key <hidden> (exit status: 3)");
    station.until_running().await;
    station.listen().await;
    assert_eq!(
        station.stretches(),
        [original(0), processed(delay), original(delay), processed(delay)]
    );

    for _ in 0..4 {
        station.until_failed("ended").await;
        station.until("the next attempt or none", |_| station.started().len() == 5).await;
    }
    until_dead(station.started()[4]).await;
    station.until_failed("ended").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(station.started().len(), 5, "it must not be started forever");
    // Saving again is a new chance.
    station.processing.configure(Some(settings));
    station.until_running().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_hangs_never_blocks_the_station() {
    let station = Station::start();
    let settings = station.settings("[Stand-in]\ngain=-1\nfail=2\nafter=132300\n", "");
    station.processing.configure(Some(settings));
    let delay = frames(station.until_running().await.delay);
    let hanging = station.started()[0];
    station.until_failed("too_slow").await;
    station.until_failed("stalled").await;
    until_dead(hanging).await;
    station.listen().await;
    assert_eq!(station.stretches()[..3], [original(0), processed(delay), original(delay)]);
    let slowest = *station.slowest.lock().unwrap();
    assert!(slowest < Duration::from_millis(15), "a block took {slowest:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_floods_its_output_is_stopped_unheard() {
    let station = Station::start();
    station
        .processing
        .configure(Some(station.settings("[Stand-in]\nfail=3\nafter=0\n", "")));
    let error = station.until_failed("output").await;
    assert_eq!(error, "output: the program returns more audio than it gets");
    station.listen().await;
    assert_eq!(station.stretches(), [original(0)]);
    assert!(station.heard.lock().unwrap().iter().all(|sample| *sample > 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_program_is_reported() {
    let station = Station::start();
    let mut settings = station.settings(NEGATE, LICENSE_KEY);
    settings.software.program = station.home.path().join("nothing");
    station.processing.configure(Some(settings));
    station.until_failed("start").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_licence_key_arrives_but_is_not_in_the_process_list() {
    let station = Station::start();
    station.processing.configure(Some(station.settings(NEGATE, LICENSE_KEY)));
    station.until_running().await;
    let seen = std::fs::read_to_string(station.home.path().join("key")).unwrap();
    assert_eq!(seen, LICENSE_KEY);
    let pid = station.started()[0];
    let listed = String::from_utf8(std::fs::read(format!("/proc/{pid}/cmdline")).unwrap()).unwrap();
    assert!(listed.contains("--key\0<hidden>\0"), "{listed}");
    assert!(!listed.contains(LICENSE_KEY));

    station.processing.configure(Some(station.settings(NEGATE, "<wrong>")));
    let error = station.until_failed("license_key").await;
    assert!(!error.contains("wrong"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_the_station_ends_the_program() {
    for drop_it in [false, true] {
        let mut station = Station::start();
        station.processing.configure(Some(station.settings(NEGATE, "")));
        station.until_running().await;
        let pid = station.started()[0];
        if drop_it {
            station.processing = Processing::with_timing(Uuid::new_v4(), FAST).0;
        } else {
            station.processing.stop();
        }
        until_dead(pid).await;
    }
}

const HOME_VARIABLE: &str = "SURCAST_TEST_HOME";

#[tokio::test(flavor = "multi_thread")]
#[ignore = "the other half of the_program_dies_with_the_server"]
async fn server_that_gets_killed() {
    let home = std::env::var(HOME_VARIABLE).unwrap();
    let hangs = settings(Path::new(&home), "[Stand-in]\nfail=2\nafter=0\n", LICENSE_KEY);
    let _running = program::Running::start(&hangs.software, hangs.preset.as_deref()).await.unwrap();
    tokio::time::sleep(Duration::from_secs(60)).await;
}

#[tokio::test]
async fn the_program_dies_with_the_server() {
    let home = tempfile::tempdir().unwrap();
    let mut server = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "stereo_tool::tests::server_that_gets_killed"])
        .env(HOME_VARIABLE, home.path())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = until("it runs", || started(home.path()), |pids| !pids.is_empty()).await[0];
    assert!(is_alive(pid));
    server.kill().unwrap();
    server.wait().unwrap();
    until_dead(pid).await;
}

#[tokio::test]
async fn an_uploaded_program_must_answer() {
    let home = tempfile::tempdir().unwrap();
    let check = async |name: &str, license_key: &str| {
        program::check(&Software {
            program: stand_in(name),
            home: home.path().to_owned(),
            license_key: license_key.to_owned(),
        })
        .await
    };
    assert_eq!(check("good", "").await.unwrap(), "99.01");
    assert_eq!(check("good", LICENSE_KEY).await.unwrap(), "99.01");
    assert!(matches!(check("good", "<wrong>").await, Err(CheckError::KeyRejected)));
    let Err(CheckError::Unusable(reason)) = check("other", "").await else {
        panic!("another program is accepted")
    };
    assert_eq!(reason, "it is a different program");
    let Err(CheckError::Unusable(reason)) = check("broken", "").await else {
        panic!("a program that fails is accepted")
    };
    assert_eq!(reason, "Usage: (exit status: 7)");
    assert!(started(home.path()).is_empty(), "a check must not process audio");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the path of the real program in STEREO_TOOL"]
async fn the_real_program_works() {
    let station = Station::start();
    let mut settings = station.settings("[Bass Boost]\nOn=0\n", "");
    settings.software.program = std::env::var_os("STEREO_TOOL").unwrap().into();
    let begin = Instant::now();
    let version = program::check(&settings.software).await.unwrap();
    println!("version {version} after {:?}", begin.elapsed());
    let invalid = Software {
        license_key: "<1f8a653de4>".to_owned(),
        ..settings.software.clone()
    };
    let refused = program::check(&invalid).await;
    assert!(matches!(refused, Err(CheckError::KeyRejected)), "{refused:?}");

    station.processing.configure(Some(settings));
    let begin = Instant::now();
    println!("delay {:?} after {:?}", station.until_running().await.delay, begin.elapsed());
    tokio::time::sleep(Duration::from_secs(10)).await;
    let status = station.processing.status();
    assert_eq!((status.state, status.error), (ProcessingState::Running, None));
}

/// Plays numbered frames instead of songs.
struct Numbered(usize);

impl PcmSource for Numbered {
    fn read(&mut self, out: &mut [i16]) -> usize {
        for frame in out.as_chunks_mut::<CHANNELS>().0 {
            *frame = numbered(self.0);
            self.0 += 1;
        }
        out.len()
    }
}

struct Songs {
    title: watch::Sender<Option<TrackMetadata>>,
    events: Mutex<Option<mpsc::UnboundedReceiver<PipelineEvent>>>,
}

#[async_trait]
impl PlaybackPipelineFactory for Songs {
    async fn create(&self, _config: PipelineConfig) -> Result<PipelineInstance, PipelineError> {
        Ok(PipelineInstance {
            pipeline: Arc::new(RecordingPipeline::new()),
            events: self.events.lock().unwrap().take().unwrap(),
            program: Box::new(Numbered(0)),
            metadata: self.title.subscribe(),
        })
    }
}

fn mount(port: u16, path: &str, format: AudioFormat) -> MountOutput {
    MountOutput {
        mount_id: Uuid::new_v4(),
        endpoint: format!("127.0.0.1:{port}"),
        source_password: "hunter2".to_owned(),
        path: path.to_owned(),
        spec: EncoderSpec {
            format,
            container: Container::Stream,
            bitrate_kbps: format.bitrates().last().copied().unwrap_or(0),
            sample_rate: 44_100,
            channels: 2,
        },
        station_name: "Station".to_owned(),
        description: String::new(),
        is_public: false,
        accept_any_certificate: false,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_mount_gets_the_processed_program_and_its_titles_in_time() {
    crate::test_db::run_with_test_db(async |db| {
        let home = tempfile::tempdir().unwrap();
        let server = FakeIcecast::start(&[]).await;
        let (_events, receiver) = mpsc::unbounded_channel();
        let songs = Arc::new(Songs {
            title: watch::channel(None).0,
            events: Mutex::new(Some(receiver)),
        });
        let mounts = vec![
            mount(server.port, "/lossless", AudioFormat::Flac),
            mount(server.port, "/titles", AudioFormat::Mp3),
        ];
        let events = StationEvents::new(EventBus::new(), Uuid::new_v4(), false);
        let station = StationStreamer::new(Vec::new(), events, db.pool.clone(), 1024, "/tmp", songs.clone())
            .await
            .unwrap();
        station.configure_outputs(mounts);
        server
            .until("both mounts get audio", |log| {
                log.audio.len() == 2 && log.audio.iter().all(|audio| audio.len() > 1000)
            })
            .await;

        station.configure_processing(Some(settings(home.path(), "[Stand-in]\ngain=-1\ndelay=16384\n", "")));
        let running = until(
            "it is heard",
            || station.processing_status(),
            |status| status.state == ProcessingState::Running,
        )
        .await;
        let changed = Instant::now();
        songs.title.send_replace(Some(TrackMetadata {
            title: "Late".to_owned(),
            artist: String::new(),
        }));
        server
            .until("the title arrives", |log| {
                log.titles.iter().any(|title| title.contains("song=Late"))
            })
            .await;
        let late = changed.elapsed();
        assert!(running.delay > Duration::from_millis(370), "{:?}", running.delay);
        assert!(
            (running.delay..running.delay + Duration::from_millis(300)).contains(&late),
            "{late:?} instead of {:?}",
            running.delay
        );

        station.configure_processing(None);
        until("it is off", || station.processing_status(), |status| status.delay.is_zero()).await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        station.shutdown().await;

        let log = server.log.lock().unwrap();
        assert_eq!(log.sources.len(), 2, "no mount may reconnect");
        let lossless = log.sources.iter().position(|head| head.contains("/lossless")).unwrap();
        let file = home.path().join("heard.ogg");
        std::fs::write(&file, &log.audio[lossless]).unwrap();
        let decoded = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&file)
            .args(["-f", "s16le", "-"])
            .output()
            .unwrap();
        let heard: Vec<i16> = decoded
            .stdout
            .as_chunks::<2>()
            .0
            .iter()
            .map(|sample| i16::from_le_bytes(*sample))
            .collect();
        assert_eq!(stretches(&heard), [original(0), processed(frames(running.delay)), original(0)]);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_program_reaches_the_stations_beside_one_that_hangs() {
    crate::test_db::run_with_test_db(async |db| {
        let home = tempfile::tempdir().unwrap();
        let installation = Installation::new(home.path());
        installation.create().await.unwrap();
        std::os::unix::fs::symlink(stand_in("good"), installation.program()).unwrap();
        let owner = user(&db.pool, "owner", "user").await;
        let mut running = HashMap::new();
        let mut pipelines = Vec::new();
        for name in ["One", "Two", "Three"] {
            let id = station(&db.pool, name, owner).await;
            repository::set_enabled(&db.pool, id, true).await.unwrap();
            let (streamer, events) = recording_streamer(&db.pool, id, Arc::new(RecordingPipeline::new())).await;
            running.insert(id, streamer);
            pipelines.push(events);
        }
        // The one that would have its turn first.
        let stuck = *running.keys().next().unwrap();
        let streamers = Arc::new(Mutex::new(running.clone()));
        let lifecycle = Arc::new(StationLifecycleLocks::default());
        let held = lifecycle.lock(stuck).await;
        let sync = tokio::spawn({
            let (db, streamers, lifecycle, installation) = (db.pool.clone(), streamers.clone(), lifecycle.clone(), installation.clone());
            async move { sync_all(&db, &streamers, &lifecycle, &installation).await }
        });
        for (id, streamer) in &running {
            if *id != stuck {
                let is_on = |status: &ProcessingStatus| status.state != ProcessingState::Off;
                until("the program starts", || streamer.processing_status(), is_on).await;
            }
        }
        assert_eq!(running[&stuck].processing_status().state, ProcessingState::Off);
        drop(held);
        sync.await.unwrap().unwrap();
        for streamer in running.values() {
            streamer.shutdown().await;
        }
    })
    .await;
}
