//! Writes what a station broadcasts into files, one after another.
//!
//! The audio thread hands its blocks over through [`Tap`] and never waits.
//! Every block carries the time at which it was on air, so files are cut at
//! the right place even while the disk is behind.

use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, FixedOffset, Local, TimeDelta, Timelike, Utc};
use sqlx::PgPool;
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{sleep, timeout, Instant};
use uuid::Uuid;

use super::models::{ProgramFile, ProgramSettings, ProgramState};
use super::{files, repository};
use crate::broadcast::output::Backoff;
use crate::broadcast::PcmBlock;
use crate::live::recorder::Recorder;

const BLOCK_MS: i64 = 20;
/// 10 s: how far the disk may be behind before blocks are dropped.
const QUEUE_BLOCKS: usize = 500;
/// PostgreSQL and the broadcast itself may need the same disk.
const MIN_FREE_BYTES: u64 = 1024 * 1024 * 1024;
/// How often the disk is checked, while recording and while it is too full.
const CHECK_INTERVAL: Duration = Duration::from_secs(30);
/// The longest wait before another attempt after a failure.
const MAX_RETRY: Duration = Duration::from_secs(10 * 60);
/// A file that got this long was not part of a failing series.
const STABLE_MINUTES: i64 = 10;
/// A disk that hangs must not keep the station from stopping.
const FINISH_TIMEOUT: Duration = Duration::from_secs(10);

struct Block {
    /// When it was on air.
    at: DateTime<Utc>,
    /// Blocks dropped right before this one.
    missed: u32,
    pcm: PcmBlock,
}

/// The end of the audio thread.
pub(crate) struct Tap {
    enabled: Arc<AtomicBool>,
    blocks: mpsc::Sender<Block>,
    missed: u32,
}

impl Tap {
    /// Never blocks. Does nothing while the recording is off. `at` is when
    /// the block is on air.
    pub fn push(&mut self, pcm: &PcmBlock, at: DateTime<Utc>) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        let block = Block {
            at,
            missed: self.missed,
            // Shares the samples.
            pcm: pcm.clone(),
        };
        self.missed = match self.blocks.try_send(block) {
            Ok(()) => 0,
            Err(_) => self.missed.saturating_add(1),
        };
    }
}

/// Where and how a station is recorded.
#[derive(Clone, Debug)]
pub(crate) struct Setup {
    pub(super) root: PathBuf,
    pub(super) settings: ProgramSettings,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Report {
    pub(super) state: ProgramState,
    /// See [`Problem`].
    pub(super) error: Option<String>,
}

/// Why nothing is recorded.
enum Problem {
    LowSpace,
    Failed(String),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LowSpace => f.write_str("low_space: less than 1 GB is free on the disk of the recordings"),
            Self::Failed(reason) => write!(f, "failed: {reason}"),
        }
    }
}

type FreeBytes = Arc<dyn Fn(&Path) -> Result<u64, String> + Send + Sync>;

struct Disk {
    free_bytes: FreeBytes,
    check_interval: Duration,
}

impl Default for Disk {
    fn default() -> Self {
        Self {
            free_bytes: Arc::new(|path: &Path| crate::backups::free_bytes(path).map_err(|error| error.to_string())),
            check_interval: CHECK_INTERVAL,
        }
    }
}

/// The recording of one station's program.
pub(crate) struct ProgramRecording {
    setup: watch::Sender<Option<Setup>>,
    report: watch::Receiver<Report>,
    /// Taken by [`Self::finish`].
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl ProgramRecording {
    /// Off until it is configured. The tap belongs on the station's audio
    /// thread; the recording ends with it. Must be called within a tokio
    /// runtime.
    pub fn new(station_id: Uuid, db: PgPool) -> (Self, Tap) {
        Self::on_disk(station_id, db, Disk::default())
    }

    fn on_disk(station_id: Uuid, db: PgPool, disk: Disk) -> (Self, Tap) {
        let (setup, changes) = watch::channel(None);
        let (blocks, queue) = mpsc::channel(QUEUE_BLOCKS);
        let (sender, report) = watch::channel(Report {
            state: ProgramState::Starting,
            error: None,
        });
        let enabled = Arc::new(AtomicBool::new(false));
        let worker = Worker {
            station_id,
            db,
            report: sender,
            setup: None,
            segment: None,
            background: JoinSet::new(),
            backoff: Backoff::new(disk.check_interval, MAX_RETRY),
            retry_at: None,
            checked_at: Instant::now(),
            disk,
        };
        let recording = Self {
            setup,
            report,
            worker: Mutex::new(Some(tokio::spawn(worker.run(changes, enabled.clone(), queue)))),
        };
        let tap = Tap {
            enabled,
            blocks,
            missed: 0,
        };
        (recording, tap)
    }

    /// Applies at once; `None` turns the recording off.
    pub fn configure(&self, setup: Option<Setup>) {
        self.setup.send_replace(setup);
    }

    pub fn status(&self) -> Report {
        self.report.borrow().clone()
    }

    /// Resolves once the last file is complete. The program must have ended.
    pub fn finish(&self) -> impl Future<Output = ()> + Send + 'static {
        let worker = self.worker.lock().unwrap_or_else(|error| error.into_inner()).take();
        async move {
            if let Some(worker) = worker {
                if timeout(FINISH_TIMEOUT, worker).await.is_err() {
                    tracing::warn!("the recording of a program takes long to complete");
                }
            }
        }
    }
}

/// The file that is being written.
struct Segment {
    recorder: Recorder,
    root: PathBuf,
    file: ProgramFile,
    /// When its last block was on air.
    last: DateTime<Utc>,
    missed: u64,
    /// Saves it as running.
    listed: JoinHandle<()>,
}

impl Segment {
    /// Returns what went wrong with the file.
    async fn complete(self, db: PgPool, ended_at: DateTime<Utc>) -> Option<String> {
        let Self {
            recorder,
            root,
            mut file,
            missed,
            listed,
            ..
        } = self;
        let stored = recorder.finish().await;
        let _ = listed.await;
        let station_id = file.station_id;
        file.missing_ms = missed as i64 * BLOCK_MS;
        if missed > 0 {
            tracing::warn!(%station_id, file = file.path, missing_ms = file.missing_ms, "the disk is too slow; parts of the program were not recorded");
        }
        if let Some(error) = &stored.error {
            tracing::error!(%station_id, file = file.path, error, "a recording of the program failed");
        }
        let saved = match stored.path {
            Some(path) => {
                file.path = path;
                file.bytes = stored.bytes;
                file.ended_at = Some(ended_at);
                file.error.clone_from(&stored.error);
                repository::save(&db, &file).await
            }
            None => repository::forget(&db, file.id).await,
        };
        // Errors are logged where they are made. The next start looks again.
        if saved.is_ok() {
            let _ = files::prune(&db, &root, station_id).await;
        }
        stored.error
    }
}

struct Worker {
    station_id: Uuid,
    db: PgPool,
    disk: Disk,
    report: watch::Sender<Report>,
    /// `None` while the recording is off.
    setup: Option<Setup>,
    segment: Option<Segment>,
    /// Files that are being completed, and looking after the others.
    background: JoinSet<()>,
    backoff: Backoff,
    /// Nothing is recorded until then.
    retry_at: Option<Instant>,
    checked_at: Instant,
}

impl Worker {
    /// Ends with the audio thread.
    async fn run(mut self, mut changes: watch::Receiver<Option<Setup>>, enabled: Arc<AtomicBool>, mut blocks: mpsc::Receiver<Block>) {
        let mut configurable = true;
        loop {
            tokio::select! {
                biased;
                changed = changes.changed(), if configurable => {
                    if changed.is_ok() {
                        let setup = changes.borrow_and_update().clone();
                        enabled.store(setup.is_some(), Ordering::Relaxed);
                        self.apply(setup);
                    } else {
                        configurable = false;
                    }
                }
                block = blocks.recv() => match block {
                    Some(block) => self.record(block).await,
                    None => break,
                },
            }
        }
        self.close(None);
        while self.background.join_next().await.is_some() {}
    }

    fn apply(&mut self, setup: Option<Setup>) {
        let continues = match (&self.setup, &setup) {
            (Some(old), Some(new)) => old.root == new.root && old.settings.spec() == new.settings.spec(),
            _ => false,
        };
        self.setup = setup;
        self.retry_at = None;
        if !continues {
            self.close(None);
            self.report(ProgramState::Starting, None);
        }
    }

    fn report(&self, state: ProgramState, error: Option<String>) {
        self.report.send_replace(Report { state, error });
    }

    async fn record(&mut self, block: Block) {
        // Off, but the audio thread had not noticed yet.
        let Some(setup) = &self.setup else { return };
        let minutes = setup.settings.segment_minutes as u32;
        if let Some(last) = self.segment.as_ref().map(|segment| segment.last) {
            if crosses_cut(local(last), local(block.at), minutes) {
                self.close(Some(block.at));
                self.backoff.reset();
            } else if is_set_back(last, block.at, minutes) {
                // It cannot end before it began.
                self.close(None);
            }
        }
        if self.checked_at.elapsed() >= self.disk.check_interval {
            self.check().await;
        }
        if self.segment.is_none() {
            self.begin(block.at).await;
        }
        let Some(segment) = &mut self.segment else { return };
        segment.missed += u64::from(block.missed);
        // Meanwhile the queue fills up, and then the tap drops blocks.
        while segment.recorder.is_behind() {
            sleep(Duration::from_millis(BLOCK_MS as u64)).await;
        }
        if segment.recorder.push(&block.pcm) {
            segment.last = segment.last.max(block.at);
        } else {
            self.fail().await;
        }
    }

    /// Starts a file, unless it is too early for another attempt.
    async fn begin(&mut self, at: DateTime<Utc>) {
        if self.retry_at.is_some_and(|retry_at| Instant::now() < retry_at) {
            return;
        }
        let Some(setup) = self.setup.clone() else { return };
        match self.open(setup, at).await {
            Ok(segment) => {
                self.segment = Some(segment);
                self.retry_at = None;
                self.checked_at = Instant::now();
                self.report(ProgramState::Recording, None);
            }
            Err(problem) => self.give_way(&problem),
        }
    }

    async fn open(&mut self, setup: Setup, at: DateTime<Utc>) -> Result<Segment, Problem> {
        let Setup { root, settings } = setup;
        check_space(self.disk.free_bytes.clone(), root.clone()).await?;
        let base = files::base_name(self.station_id, at);
        let recorder = Recorder::create(&root, &base, settings.spec()).await.map_err(Problem::Failed)?;
        let file = ProgramFile {
            id: Uuid::new_v4(),
            station_id: self.station_id,
            path: recorder.in_progress().path.unwrap_or_default(),
            format: settings.format,
            started_at: at,
            ended_at: None,
            bytes: 0,
            missing_ms: 0,
            error: None,
        };
        // A slow database does not hold the recording up.
        let listed = tokio::spawn({
            let (db, file) = (self.db.clone(), file.clone());
            async move {
                let _ = repository::save(&db, &file).await;
            }
        });
        Ok(Segment {
            recorder,
            root,
            file,
            last: at,
            missed: 0,
            listed,
        })
    }

    /// Stops while the disk is too full, notes how far the file has grown and
    /// deletes what is beyond the limits.
    async fn check(&mut self) {
        self.checked_at = Instant::now();
        while self.background.try_join_next().is_some() {}
        let current = self.segment.as_ref().map(|segment| (segment.root.clone(), segment.file.clone()));
        let Some((root, file)) = current else { return };
        if let Err(problem) = check_space(self.disk.free_bytes.clone(), root.clone()).await {
            self.close(None);
            self.give_way(&problem);
            return;
        }
        let db = self.db.clone();
        self.background.spawn(async move {
            if let Ok(metadata) = tokio::fs::metadata(root.join(&file.path)).await {
                let _ = repository::save_size(&db, file.id, metadata.len() as i64).await;
                let _ = files::prune(&db, &root, file.station_id).await;
            }
        });
    }

    /// The file ends here. By default with its last block, otherwise where the
    /// next one begins.
    fn close(&mut self, ended_at: Option<DateTime<Utc>>) {
        if let Some(segment) = self.segment.take() {
            let ended_at = ended_at.unwrap_or_else(|| segment.last + TimeDelta::milliseconds(BLOCK_MS));
            let completion = segment.complete(self.db.clone(), ended_at);
            self.background.spawn(async move {
                let _ = completion.await;
            });
        }
    }

    /// The file cannot be written any further.
    async fn fail(&mut self) {
        let Some(segment) = self.segment.take() else { return };
        if segment.last - segment.file.started_at >= TimeDelta::minutes(STABLE_MINUTES) {
            self.backoff.reset();
        }
        let ended_at = segment.last;
        let reason = segment.complete(self.db.clone(), ended_at).await;
        self.give_way(&Problem::Failed(reason.unwrap_or_else(|| "the file could not be written".into())));
    }

    /// Discards the program until the next attempt.
    fn give_way(&mut self, problem: &Problem) {
        let pause = match problem {
            Problem::LowSpace => self.disk.check_interval,
            Problem::Failed(_) => self.backoff.delay(),
        };
        self.retry_at = Some(Instant::now() + pause);
        let error = Some(problem.to_string());
        if self.report.borrow().error != error {
            tracing::error!(station_id = %self.station_id, error = %problem, "the program is not recorded");
        }
        self.report(ProgramState::Failed, error);
    }
}

async fn check_space(free_bytes: FreeBytes, root: PathBuf) -> Result<(), Problem> {
    let checked = tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&root).map_err(|error| format!("cannot create the recordings folder: {error}"))?;
        free_bytes(root.as_path())
    })
    .await;
    match checked.unwrap_or_else(|error| Err(error.to_string())) {
        Ok(free) if free < MIN_FREE_BYTES => Err(Problem::LowSpace),
        Ok(_) => Ok(()),
        Err(reason) => Err(Problem::Failed(reason)),
    }
}

fn local(moment: DateTime<Utc>) -> DateTime<FixedOffset> {
    moment.with_timezone(&Local).fixed_offset()
}

/// Whether the clock was wrong by more than a file. Waiting until it reaches
/// the last block again would make this one grow for as long.
fn is_set_back(last: DateTime<Utc>, now: DateTime<Utc>, minutes: u32) -> bool {
    last - now > TimeDelta::minutes(minutes.into())
}

/// Whether the clock passed a full multiple of `minutes` since midnight. After
/// a small correction it passes nothing twice; see [`is_set_back`] for others.
fn crosses_cut(before: DateTime<FixedOffset>, now: DateTime<FixedOffset>, minutes: u32) -> bool {
    // The offset tells the hour that is repeated in autumn from the first one.
    let part = |moment: DateTime<FixedOffset>| {
        let minute = moment.hour() * 60 + moment.minute();
        (*moment.offset(), moment.date_naive(), minute / minutes)
    };
    now > before && part(before) != part(now)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU64;

    use chrono::TimeZone;

    use super::*;
    use crate::broadcast::format::AudioFormat;
    use crate::broadcast::BLOCK_SAMPLES;
    use crate::events::testsupport::{station, user};
    use crate::live::testsupport::{duration_of, tone};

    fn at(text: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(text).unwrap()
    }

    #[test]
    fn files_are_cut_at_clock_times() {
        let crosses = |before: &str, now: &str, minutes| {
            crosses_cut(
                at(&format!("2026-01-15T{before}+01:00")),
                at(&format!("2026-01-15T{now}+01:00")),
                minutes,
            )
        };
        assert!(crosses("14:59:59.990", "15:00:00.010", 60));
        assert!(crosses("14:59:59.980", "15:00:00", 60));
        assert!(!crosses("15:00:00", "15:00:00.020", 60));
        assert!(!crosses("14:14:00", "14:59:59", 60));
        assert!(crosses("14:14:59", "14:15:00", 15));
        assert!(!crosses("13:59:59", "14:00:00", 180));
        assert!(crosses("14:59:59", "15:00:00", 180));
        // Also when the program paused over it.
        assert!(crosses("14:20:00", "16:20:00", 60));
        // The clock was set back over the cut.
        assert!(!crosses("15:00:00.010", "14:59:59.900", 60));
    }

    #[test]
    fn midnight_and_the_repeated_hour_begin_a_new_file() {
        assert!(crosses_cut(at("2026-01-15T23:59:59+01:00"), at("2026-01-16T00:00:00+01:00"), 180));
        assert!(crosses_cut(at("2026-01-15T10:00:00+01:00"), at("2026-01-16T10:00:00+01:00"), 60));
        // In Warsaw 02:59:59 was followed by 02:00:00.
        assert!(crosses_cut(at("2026-10-25T02:59:59+02:00"), at("2026-10-25T02:00:00+01:00"), 60));
    }

    #[test]
    fn a_full_queue_drops_and_counts_blocks_without_waiting() {
        let (blocks, mut queue) = mpsc::channel(4);
        let mut tap = Tap {
            enabled: Arc::new(AtomicBool::new(true)),
            blocks,
            missed: 0,
        };
        let pcm = tone(BLOCK_SAMPLES);
        // Would wait forever: nobody reads.
        for _ in 0..10 {
            tap.push(&pcm, hour());
        }
        for _ in 0..4 {
            assert_eq!(queue.try_recv().unwrap().missed, 0);
        }
        tap.push(&pcm, hour());
        tap.push(&pcm, hour());
        assert_eq!(queue.try_recv().unwrap().missed, 6);
        assert_eq!(queue.try_recv().unwrap().missed, 0);

        tap.enabled.store(false, Ordering::Relaxed);
        tap.push(&pcm, hour());
        assert!(queue.try_recv().is_err());
        tap.enabled.store(true, Ordering::Relaxed);
        drop(queue);
        tap.push(&pcm, hour());
    }

    /// 15:00 on the clock of the server.
    fn hour() -> DateTime<Utc> {
        Local.with_ymd_and_hms(2026, 1, 15, 15, 0, 0).earliest().unwrap().to_utc()
    }

    struct Fixture {
        db: PgPool,
        station: Uuid,
        dir: tempfile::TempDir,
        free: Arc<AtomicU64>,
        recording: ProgramRecording,
        tap: Tap,
        /// Moves on with every block, and only then.
        now: DateTime<Utc>,
    }

    impl Fixture {
        async fn new(db: PgPool) -> Self {
            let owner = user(&db, "owner", "user").await;
            let station = station(&db, "Radio", owner).await;
            // The files of these tests may be old.
            repository::save_settings(&db, station, &settings(AudioFormat::Flac)).await.unwrap();
            let free = Arc::new(AtomicU64::new(MIN_FREE_BYTES));
            let disk = Disk {
                free_bytes: Arc::new({
                    let free = free.clone();
                    move |_: &Path| Ok::<u64, String>(free.load(Ordering::Relaxed))
                }),
                check_interval: Duration::from_millis(20),
            };
            let (recording, tap) = ProgramRecording::on_disk(station, db.clone(), disk);
            Self {
                db,
                station,
                dir: tempfile::tempdir().unwrap(),
                free,
                recording,
                tap,
                now: hour(),
            }
        }

        fn configure(&self, format: AudioFormat) {
            self.recording.configure(Some(Setup {
                root: self.dir.path().join("recordings"),
                settings: settings(format),
            }));
        }

        /// Waits until the audio thread would hand its blocks over.
        async fn enabled(&self) {
            while !self.tap.enabled.load(Ordering::Relaxed) {
                sleep(Duration::from_millis(1)).await;
            }
        }

        fn push(&mut self, pcm: &PcmBlock) {
            self.tap.push(pcm, self.now);
            self.now += TimeDelta::milliseconds(BLOCK_MS);
        }

        async fn play(&mut self, blocks: usize) {
            for _ in 0..blocks {
                self.push(&tone(BLOCK_SAMPLES));
                sleep(Duration::from_millis(5)).await;
            }
        }

        async fn play_until(&mut self, state: ProgramState) {
            for _ in 0..2_000 {
                if self.recording.status().state == state {
                    return;
                }
                self.play(1).await;
            }
            panic!("not {state:?}, but {:?}", self.recording.status());
        }

        fn names(&self) -> Vec<String> {
            let folder = self.dir.path().join(format!("recordings/{}/program", self.station));
            let entries = std::fs::read_dir(folder).into_iter().flatten();
            entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect()
        }

        /// Ends the program. The oldest file comes first.
        async fn end(self) -> (Vec<ProgramFile>, tempfile::TempDir) {
            drop(self.tap);
            self.recording.finish().await;
            let mut files = repository::list(&self.db, self.station, None, 100, 0).await.unwrap();
            files.reverse();
            (files, self.dir)
        }
    }

    fn settings(format: AudioFormat) -> ProgramSettings {
        ProgramSettings {
            enabled: true,
            format,
            keep_days: 0,
            max_gb: 0,
            ..ProgramSettings::default()
        }
    }

    fn samples(file: &Path) -> Vec<u8> {
        let decoded = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(file)
            .args(["-f", "s16le", "-"])
            .output()
            .unwrap();
        decoded.stdout
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn nothing_is_written_until_it_is_turned_on(db: PgPool) {
        let mut fixture = Fixture::new(db).await;
        fixture.play(50).await;
        let (files, dir) = fixture.end().await;
        assert!(files.is_empty(), "{files:?}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    /// The hour passes exactly between the 50th and the 51st block.
    #[sqlx::test(migrations = "./migrations")]
    async fn the_cut_neither_loses_nor_repeats_a_sample(db: PgPool) {
        let mut fixture = Fixture::new(db).await;
        fixture.configure(AudioFormat::Flac);
        fixture.enabled().await;
        gstreamer::init().unwrap();
        let hour = hour();
        fixture.now = hour - TimeDelta::seconds(1);
        let mut played = Vec::new();
        for index in 0..200 {
            let block: Vec<u8> = (0..BLOCK_SAMPLES)
                .flat_map(|sample| (((index * BLOCK_SAMPLES + sample) % 30_011) as i16).to_le_bytes())
                .collect();
            played.extend_from_slice(&block);
            fixture.push(&gstreamer::Buffer::from_slice(block));
        }
        let (files, dir) = fixture.end().await;
        let [before, after] = &files[..] else { panic!("{files:?}") };
        assert_eq!((before.started_at, before.ended_at), (hour - TimeDelta::seconds(1), Some(hour)));
        assert_eq!((after.started_at, after.ended_at), (hour, Some(hour + TimeDelta::seconds(3))));
        assert!(before.path.ends_with("/program/2026-01-15_14-59-59.flac"), "{}", before.path);
        assert!(after.path.ends_with("/program/2026-01-15_15-00-00.flac"), "{}", after.path);
        assert_eq!((&before.error, before.missing_ms), (&None, 0));

        let root = dir.path().join("recordings");
        let (first, second) = (samples(&root.join(&before.path)), samples(&root.join(&after.path)));
        assert_eq!((first.len() * 3, first.len() + second.len()), (second.len(), played.len()));
        assert!([first, second].concat() == played, "the files differ from the program");
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn what_a_slow_disk_misses_is_counted(db: PgPool) {
        let mut fixture = Fixture::new(db).await;
        fixture.configure(AudioFormat::Flac);
        fixture.enabled().await;
        let pcm = tone(BLOCK_SAMPLES);
        // The worker does not get a turn in between.
        for _ in 0..2_000 {
            fixture.push(&pcm);
        }
        while fixture.tap.blocks.capacity() == 0 {
            sleep(Duration::from_millis(5)).await;
        }
        fixture.push(&pcm);
        let (files, dir) = fixture.end().await;
        let [file] = &files[..] else { panic!("{files:?}") };
        assert_eq!(file.missing_ms, (2_000 - QUEUE_BLOCKS as i64) * BLOCK_MS);
        assert_eq!(file.error, None);
        let (seconds, _) = duration_of(&dir.path().join("recordings").join(&file.path));
        assert!((10.0..10.1).contains(&seconds), "{seconds} s");
    }

    /// The last file gets the name of the first one, which must survive.
    #[sqlx::test(migrations = "./migrations")]
    async fn a_clock_that_is_set_far_back_begins_a_new_file(db: PgPool) {
        let mut fixture = Fixture::new(db).await;
        fixture.configure(AudioFormat::Flac);
        fixture.enabled().await;
        let pcm = tone(BLOCK_SAMPLES);
        let hour = hour();
        let next = hour + TimeDelta::hours(1);
        let length = TimeDelta::milliseconds(5 * BLOCK_MS);
        for start in [hour, next, hour] {
            fixture.now = start;
            for _ in 0..5 {
                fixture.push(&pcm);
            }
        }
        let (files, dir) = fixture.end().await;
        let mut periods: Vec<_> = files.iter().map(|file| (file.started_at, file.ended_at.unwrap())).collect();
        periods.sort();
        assert_eq!(periods, [(hour, hour + length), (hour, next), (next, next + length)]);
        let mut paths: Vec<_> = files.iter().map(|file| &file.path).collect();
        paths.sort();
        paths.dedup();
        assert_eq!(paths.len(), 3, "{files:?}");
        for path in paths {
            assert_eq!(samples(&dir.path().join("recordings").join(path)).len(), 5 * pcm.size(), "{path}");
        }
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_small_correction_of_the_clock_does_not_cut_twice(db: PgPool) {
        let mut fixture = Fixture::new(db).await;
        fixture.configure(AudioFormat::Flac);
        fixture.enabled().await;
        let pcm = tone(BLOCK_SAMPLES);
        let hour = hour();
        fixture.now = hour - TimeDelta::seconds(1);
        for _ in 0..60 {
            fixture.push(&pcm);
        }
        // Passes the hour again.
        fixture.now -= TimeDelta::seconds(5);
        for _ in 0..400 {
            fixture.push(&pcm);
        }
        let end = fixture.now;
        let (files, _dir) = fixture.end().await;
        let [before, after] = &files[..] else { panic!("{files:?}") };
        assert_eq!(before.ended_at, Some(hour));
        assert_eq!((after.started_at, after.ended_at), (hour, Some(end)));
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_full_disk_pauses_the_recording_until_there_is_space(db: PgPool) {
        let mut fixture = Fixture::new(db).await;
        fixture.configure(AudioFormat::Mp3);
        fixture.play_until(ProgramState::Recording).await;
        fixture.play(20).await;
        fixture.free.store(MIN_FREE_BYTES - 1, Ordering::Relaxed);
        fixture.play_until(ProgramState::Failed).await;
        let error = fixture.recording.status().error.unwrap();
        assert!(error.starts_with("low_space: "), "{error}");
        fixture.play(50).await;
        assert_eq!(fixture.names().len(), 1);

        fixture.free.store(MIN_FREE_BYTES, Ordering::Relaxed);
        fixture.play_until(ProgramState::Recording).await;
        assert_eq!(fixture.recording.status().error, None);
        fixture.play(20).await;
        let (files, _dir) = fixture.end().await;
        assert_eq!(files.len(), 2, "{files:?}");
        for file in files {
            assert!(
                file.ended_at.is_some() && file.error.is_none() && file.path.ends_with(".mp3"),
                "{file:?}"
            );
        }
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn changed_settings_apply_at_once(db: PgPool) {
        let mut fixture = Fixture::new(db).await;
        fixture.configure(AudioFormat::Flac);
        fixture.play_until(ProgramState::Recording).await;
        // Nothing that concerns the file.
        fixture.configure(AudioFormat::Flac);
        fixture.play(20).await;
        assert_eq!(fixture.names().len(), 1);
        fixture.configure(AudioFormat::Opus);
        // Otherwise the next change could overtake this one.
        while !fixture.names().iter().any(|name| name.contains(".opus")) {
            fixture.play(1).await;
        }
        fixture.play(20).await;
        fixture.recording.configure(None);
        fixture.play(20).await;
        let (files, _dir) = fixture.end().await;
        let formats: Vec<_> = files.iter().map(|file| file.format).collect();
        assert_eq!(formats, [AudioFormat::Flac, AudioFormat::Opus]);
        assert!(files.iter().all(|file| file.ended_at.is_some()), "{files:?}");
    }

    /// The folder cannot be created, because a file has its name.
    #[sqlx::test(migrations = "./migrations")]
    async fn a_folder_that_cannot_be_used_is_reported_and_tried_again(db: PgPool) {
        let mut fixture = Fixture::new(db).await;
        let root = fixture.dir.path().join("recordings");
        std::fs::write(&root, "in the way").unwrap();
        fixture.configure(AudioFormat::Mp3);
        fixture.play_until(ProgramState::Failed).await;
        let error = fixture.recording.status().error.unwrap();
        assert!(error.starts_with("failed: cannot create the recordings folder"), "{error}");
        std::fs::remove_file(&root).unwrap();
        fixture.play_until(ProgramState::Recording).await;
        fixture.play(20).await;
        let (files, _dir) = fixture.end().await;
        assert_eq!(files.len(), 1);
    }
}
