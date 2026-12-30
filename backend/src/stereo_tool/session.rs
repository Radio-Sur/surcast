//! Keeps the program of one station running and connected to its audio thread.

use std::convert::Infallible;
use std::fmt;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::{timeout, Instant};
use uuid::Uuid;

use super::program::{Ended, Running, Software};
use crate::broadcast::output::Backoff;
use crate::broadcast::processing::{Command, Heard, Link, Processor, Samples};
use crate::broadcast::{BLOCK_SAMPLES, CHANNELS, SAMPLE_RATE};

const BLOCK_BYTES: usize = BLOCK_SAMPLES * size_of::<i16>();
/// 10 s of audio: more than a program may take to start or to recover.
const INPUT_BLOCKS: usize = 500;
const OUTPUT_BLOCKS: usize = 64;

/// What one station's program runs with. A change restarts it.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Settings {
    pub(super) software: Software,
    pub(super) preset: Option<PathBuf>,
    /// When the program and the preset were replaced last; their paths stay
    /// the same.
    pub(super) installed_at: Option<DateTime<Utc>>,
    pub(super) changed_at: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProcessingState {
    Off,
    Starting,
    Running,
    /// Should be running, but listeners get the original because of `error`.
    Bypassed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProcessingStatus {
    pub state: ProcessingState,
    /// `<code>: <detail in English>`, see [`Failure`].
    pub error: Option<String>,
    /// How far the mounts are behind the mixer.
    pub delay: Duration,
}

/// Why listeners do not get the processed signal.
enum Failure {
    Start(io::Error),
    Ended(Ended),
    Stalled,
    TooSlow,
    NotAudio,
    TooMuchAudio,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Start(error) => write!(f, "start: {error}"),
            Self::Ended(Ended::KeyRejected) => f.write_str("license_key: the program rejects the licence key"),
            Self::Ended(Ended::Other(reason)) => write!(f, "ended: {reason}"),
            Self::Stalled => f.write_str("stalled: the program does not answer"),
            Self::TooSlow => f.write_str("too_slow: the program does not keep up with the station"),
            Self::NotAudio => f.write_str("output: the program does not return WAV audio"),
            Self::TooMuchAudio => f.write_str("output: the program returns more audio than it gets"),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Timing {
    /// Until the first audio.
    pub start: Duration,
    /// Between two pieces of audio.
    pub stall: Duration,
    pub retry_first: Duration,
    pub retry_max: Duration,
    /// A program that ran this long was not part of a failing series.
    pub stable: Duration,
}

const TIMING: Timing = Timing {
    start: Duration::from_secs(8),
    stall: Duration::from_secs(5),
    retry_first: Duration::from_secs(1),
    retry_max: Duration::from_secs(15),
    stable: Duration::from_secs(60),
};
/// So many failures in a row are the last.
const MAX_FAILURES: u32 = 5;

#[derive(Clone)]
struct Report {
    state: ProcessingState,
    error: Option<String>,
    given_up: bool,
}

impl Report {
    fn new(state: ProcessingState, error: Option<String>) -> Self {
        Self {
            state,
            error,
            given_up: false,
        }
    }
}

/// The sound processing of one station.
pub(crate) struct Processing {
    settings: watch::Sender<Option<Settings>>,
    report: watch::Receiver<Report>,
    heard: watch::Receiver<Heard>,
    supervisor: JoinHandle<()>,
}

impl Processing {
    /// Off until it is configured. The processor belongs on the station's
    /// audio thread. Must be called within a tokio runtime.
    pub fn new(station_id: Uuid) -> (Self, Processor) {
        Self::with_timing(station_id, TIMING)
    }

    pub(super) fn with_timing(station_id: Uuid, timing: Timing) -> (Self, Processor) {
        let (processor, engine, heard) = Processor::new();
        let (settings, changes) = watch::channel(None);
        let (sender, report) = watch::channel(Report::new(ProcessingState::Off, None));
        let supervisor = Supervisor {
            station_id,
            engine,
            heard: heard.clone(),
            report: sender,
            timing,
            link: 0,
        };
        let processing = Self {
            settings,
            report,
            heard,
            supervisor: tokio::spawn(supervisor.run(changes)),
        };
        (processing, processor)
    }

    /// Starts, replaces or, with `None`, ends the program. The same settings
    /// again have an effect only after it was given up.
    pub fn configure(&self, settings: Option<Settings>) {
        let given_up = self.report.borrow().given_up;
        self.settings.send_if_modified(|current| {
            let changed = given_up || *current != settings;
            *current = settings;
            changed
        });
    }

    pub fn status(&self) -> ProcessingStatus {
        let Report { state, error, .. } = self.report.borrow().clone();
        ProcessingStatus {
            state,
            error,
            delay: self.heard.borrow().delay,
        }
    }

    pub fn heard(&self) -> watch::Receiver<Heard> {
        self.heard.clone()
    }

    /// Kills the program for good.
    pub fn stop(&self) {
        self.supervisor.abort();
    }
}

impl Drop for Processing {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Supervisor {
    station_id: Uuid,
    engine: mpsc::UnboundedSender<Command>,
    heard: watch::Receiver<Heard>,
    report: watch::Sender<Report>,
    timing: Timing,
    /// The last link.
    link: u64,
}

impl Supervisor {
    async fn run(mut self, mut settings: watch::Receiver<Option<Settings>>) {
        // Out here, so that a change in any state can end it properly.
        let mut running = None;
        loop {
            let current = settings.borrow_and_update().clone();
            tokio::select! {
                changed = settings.changed() => if changed.is_err() {
                    return;
                },
                never = self.keep_running(current, &mut running) => match never {},
            }
            // Two programs at once could be too many for the licence.
            if let Some(running) = running.take() {
                running.stop().await;
            }
        }
    }

    async fn keep_running(&mut self, settings: Option<Settings>, slot: &mut Option<Running>) -> Infallible {
        match settings {
            Some(settings) => self.run_until_given_up(&settings, slot).await,
            None => {
                self.report.send_replace(Report::new(ProcessingState::Off, None));
                let _ = self.engine.send(Command::Off);
            }
        }
        // Until the settings change.
        std::future::pending().await
    }

    async fn run_until_given_up(&mut self, settings: &Settings, slot: &mut Option<Running>) {
        self.report.send_replace(Report::new(ProcessingState::Starting, None));
        let mut backoff = Backoff::new(self.timing.retry_first, self.timing.retry_max);
        let mut failures = 0;
        loop {
            let started = Instant::now();
            let failure = self.run_once(settings, slot).await;
            if let Some(running) = slot.take() {
                running.stop().await;
            }
            if started.elapsed() >= self.timing.stable {
                backoff.reset();
                failures = 0;
            }
            failures += 1;
            let given_up = failures == MAX_FAILURES;
            tracing::warn!(station_id = %self.station_id, error = %failure, failures, given_up, "Stereo Tool failed; the original signal is on air");
            self.report.send_replace(Report {
                given_up,
                ..Report::new(ProcessingState::Bypassed, Some(failure.to_string()))
            });
            if given_up {
                return;
            }
            tokio::time::sleep(backoff.delay()).await;
        }
    }

    /// Runs the program until it fails.
    async fn run_once(&mut self, settings: &Settings, slot: &mut Option<Running>) -> Failure {
        let running = match Running::start(&settings.software, settings.preset.as_deref()).await {
            Ok(running) => slot.insert(running),
            Err(error) => return Failure::Start(error),
        };
        let (stdin, stdout) = running.pipes().expect("taken only here");
        let (input, blocks) = mpsc::channel(INPUT_BLOCKS);
        let (answers, output) = mpsc::channel(OUTPUT_BLOCKS);
        self.link += 1;
        let _ = self.engine.send(Command::Connect(Link {
            id: self.link,
            input,
            output,
        }));
        let sent = AtomicU64::new(0);
        let broken = tokio::select! {
            broken = send(stdin, blocks, &sent) => broken,
            broken = receive(stdout, answers, &sent, self.timing) => broken,
            broken = self.watch() => broken,
        };
        match broken {
            Broken::Pipe => Failure::Ended(slot.take().expect("inserted above").explain().await),
            Broken::Because(failure) => failure,
        }
    }

    /// Reports when the answers begin and cease to be heard.
    async fn watch(&self) -> Broken {
        let mut heard = self.heard.clone();
        let is_heard = |heard: &Heard| heard.link == Some(self.link);
        loop {
            // Longer than a program without any answer gets: that is reported
            // as what it is.
            let patience = self.timing.start + self.timing.stall;
            let began = timeout(patience, heard.wait_for(is_heard)).await;
            match began.map(|heard| heard.map(|heard| heard.delay)) {
                Err(_) => return Broken::Because(Failure::TooSlow),
                // The audio thread ended, and this soon will.
                Ok(Err(_)) => return std::future::pending().await,
                Ok(Ok(delay)) => {
                    tracing::info!(station_id = %self.station_id, delay_ms = delay.as_millis(), "Stereo Tool is on air");
                }
            }
            self.report.send_replace(Report::new(ProcessingState::Running, None));
            if heard.wait_for(|heard| !is_heard(heard)).await.is_err() {
                return std::future::pending().await;
            }
            self.report
                .send_replace(Report::new(ProcessingState::Bypassed, Some(Failure::TooSlow.to_string())));
        }
    }
}

enum Broken {
    /// The program closed its end, most likely because it ended.
    Pipe,
    Because(Failure),
}

/// A WAV header for a stream without an end.
fn wav_header() -> [u8; 44] {
    const FRAME: u16 = (CHANNELS * size_of::<i16>()) as u16;
    let mut header = [0xff; 44];
    let mut put = |at: usize, bytes: &[u8]| header[at..at + bytes.len()].copy_from_slice(bytes);
    put(0, b"RIFF");
    put(8, b"WAVEfmt ");
    put(16, &16_u32.to_le_bytes());
    put(20, &1_u16.to_le_bytes());
    put(22, &(CHANNELS as u16).to_le_bytes());
    put(24, &SAMPLE_RATE.to_le_bytes());
    put(28, &(SAMPLE_RATE * u32::from(FRAME)).to_le_bytes());
    put(32, &FRAME.to_le_bytes());
    put(34, &16_u16.to_le_bytes());
    put(36, b"data");
    header
}

/// Passes the program on. `sent` counts the blocks.
async fn send(mut stdin: ChildStdin, mut blocks: mpsc::Receiver<Samples>, sent: &AtomicU64) -> Broken {
    if stdin.write_all(&wav_header()).await.is_err() {
        return Broken::Pipe;
    }
    let mut bytes = vec![0; BLOCK_BYTES];
    while let Some(block) = blocks.recv().await {
        for (bytes, sample) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(block) {
            *bytes = sample.to_le_bytes();
        }
        // First, because the answer can arrive before the call returns.
        sent.fetch_add(1, Ordering::Relaxed);
        if stdin.write_all(&bytes).await.is_err() {
            return Broken::Pipe;
        }
    }
    // The audio thread hung up because the queue was full.
    Broken::Because(Failure::TooSlow)
}

/// Collects the answers.
async fn receive(stdout: ChildStdout, answers: mpsc::Sender<Samples>, sent: &AtomicU64, timing: Timing) -> Broken {
    let mut stdout = BufReader::with_capacity(4 * BLOCK_BYTES, stdout);
    match timeout(timing.start, skip_header(&mut stdout)).await {
        Ok(Ok(true)) => {}
        Ok(Ok(false)) => return Broken::Because(Failure::NotAudio),
        Ok(Err(_)) => return Broken::Pipe,
        Err(_) => return Broken::Because(Failure::Stalled),
    }
    let mut bytes = vec![0; BLOCK_BYTES];
    let mut patience = timing.start;
    let mut received = 0;
    loop {
        match timeout(patience, stdout.read_exact(&mut bytes)).await {
            Ok(Ok(_)) => {}
            Ok(Err(_)) => return Broken::Pipe,
            Err(_) => return Broken::Because(Failure::Stalled),
        }
        patience = timing.stall;
        received += 1;
        if received > sent.load(Ordering::Relaxed) {
            return Broken::Because(Failure::TooMuchAudio);
        }
        let mut block = [0; BLOCK_SAMPLES];
        for (sample, bytes) in block.iter_mut().zip(bytes.as_chunks::<2>().0) {
            *sample = i16::from_le_bytes(*bytes);
        }
        if answers.send(block).await.is_err() {
            // The audio thread hung up: see `send`.
            return Broken::Because(Failure::TooSlow);
        }
    }
}

/// Reads up to the first sample. `false`: this is no WAV file.
async fn skip_header(stdout: &mut (impl AsyncRead + Unpin)) -> io::Result<bool> {
    const LONGEST_CHUNK: u32 = 64 * 1024;
    let mut head = [0; 12];
    stdout.read_exact(&mut head).await?;
    if &head[..4] != b"RIFF" || &head[8..] != b"WAVE" {
        return Ok(false);
    }
    loop {
        let mut name = [0; 4];
        stdout.read_exact(&mut name).await?;
        let length = stdout.read_u32_le().await?;
        if &name == b"data" {
            return Ok(true);
        }
        if length > LONGEST_CHUNK {
            return Ok(false);
        }
        // Chunks are padded to an even length.
        stdout.read_exact(&mut vec![0; length.next_multiple_of(2) as usize]).await?;
    }
}
