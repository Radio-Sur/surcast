//! Writes audio to a file while it is on air: shows (`shows`), and the whole
//! program (`program_recording`).

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use tokio::fs::{self, File, OpenOptions};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufWriter, SeekFrom};
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::repository::{StoredRecording, PARTIAL_SUFFIX};
use crate::broadcast::encoder::{EncodedStream, Encoder};
use crate::broadcast::format::{AudioFormat, EncoderSpec};
use crate::broadcast::{PcmBlock, CHANNELS, SAMPLE_RATE};

const WRITE_BUFFER: usize = 32 * 1024;
/// What is written this often survives a crash.
const FLUSH_INTERVAL: Duration = Duration::from_secs(1);
/// PostgreSQL and the broadcast itself may need the same disk.
pub(crate) const MIN_FREE_BYTES: u64 = 1024 * 1024 * 1024;
const LOW_SPACE: &str = "less than 1 GB is free on the disk of the recordings";

/// Looks up how much space is left for a path.
pub(crate) type FreeBytes = Arc<dyn Fn(&Path) -> Result<u64, String> + Send + Sync>;

pub(crate) fn free_bytes() -> FreeBytes {
    Arc::new(|path: &Path| crate::backups::free_bytes(path).map_err(|error| error.to_string()))
}

/// Why nothing is recorded. Displayed as `<code>: <detail>`.
pub(crate) enum Problem {
    LowSpace,
    Failed(String),
}

impl Problem {
    pub fn detail(&self) -> &str {
        match self {
            Self::LowSpace => LOW_SPACE,
            Self::Failed(reason) => reason,
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let code = match self {
            Self::LowSpace => "low_space",
            Self::Failed(_) => "failed",
        };
        write!(f, "{code}: {}", self.detail())
    }
}

/// Whether there is room for a recording below `root`, which is created when
/// it is missing.
pub(crate) async fn check_space(free_bytes: FreeBytes, root: PathBuf) -> Result<(), Problem> {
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

pub(crate) struct Recorder {
    /// `None` once the recording failed.
    encoder: Option<Encoder>,
    /// Returns what went wrong.
    writer: JoinHandle<Option<String>>,
    error: Option<String>,
    format: AudioFormat,
    /// Shared with the writer.
    frames: Arc<AtomicU64>,
    root: PathBuf,
    /// Relative to `root`, ends in [`PARTIAL_SUFFIX`].
    partial: String,
}

impl Recorder {
    pub async fn start(root: &Path, station_id: Uuid, show: &str, started_at: DateTime<Local>, spec: EncoderSpec) -> Result<Self, String> {
        let base = format!("{station_id}/{}_{}", started_at.format("%Y-%m-%d_%H-%M-%S"), file_name_part(show));
        Self::create(root, &base, spec).await
    }

    /// Records to `<base>.<extension>` below `root`.
    pub async fn create(root: &Path, base: &str, spec: EncoderSpec) -> Result<Self, String> {
        if let Some(folder) = root.join(base).parent() {
            fs::create_dir_all(folder)
                .await
                .map_err(|error| format!("cannot create the recordings folder: {error}"))?;
        }
        let (file, partial) = create_file(root, base, spec.format.extension())
            .await
            .map_err(|error| format!("cannot create the recording: {error}"))?;
        Self::record_to(file, root, partial, spec)
    }

    fn record_to(file: File, root: &Path, partial: String, spec: EncoderSpec) -> Result<Self, String> {
        let (encoder, stream) = Encoder::start(spec).map_err(|error| error.to_string())?;
        let frames = Arc::<AtomicU64>::default();
        let flac_length = (spec.format == AudioFormat::Flac).then(|| (root.join(&partial), frames.clone()));
        Ok(Self {
            encoder: Some(encoder),
            writer: tokio::spawn(write(stream, file, flac_length)),
            error: None,
            format: spec.format,
            frames,
            root: root.to_owned(),
            partial,
        })
    }

    /// The state to store while the recording is running.
    pub fn in_progress(&self) -> StoredRecording {
        StoredRecording {
            path: Some(self.partial.clone()),
            format: self.format,
            bytes: 0,
            error: None,
            duration_ms: None,
        }
    }

    /// Whether the disk or the encoder is far behind. Pushing more would soon
    /// fail the recording. `false` once it failed.
    pub fn is_behind(&self) -> bool {
        !self.writer.is_finished() && self.encoder.as_ref().is_some_and(Encoder::is_behind)
    }

    /// Never blocks. `false` means the recording failed and has to be
    /// finished.
    pub fn push(&mut self, block: &PcmBlock) -> bool {
        let Some(encoder) = &mut self.encoder else {
            return false;
        };
        // The writer only stops early after an error, which it will report.
        if let Err(error) = encoder.push(block) {
            self.error = Some(error.to_string());
        } else if !self.writer.is_finished() {
            self.frames.fetch_add((block.size() / (CHANNELS * 2)) as u64, Ordering::Relaxed);
            return true;
        }
        self.encoder = None;
        false
    }

    /// Writes the rest and gives the file its final name. A failed recording
    /// keeps what was written until then.
    pub async fn finish(mut self) -> StoredRecording {
        self.encoder = None;
        let written = self.writer.await.unwrap_or_else(|error| Some(error.to_string()));
        // A failed write also makes the encoder fail; the write is the cause.
        let mut error = written.or(self.error);
        let partial = self.root.join(&self.partial);
        let frames = self.frames.load(Ordering::Relaxed);
        if error.is_none() && self.format == AudioFormat::Flac {
            error = write_flac_length(&partial, frames)
                .await
                .err()
                .map(|error| format!("cannot complete the recording: {error}"));
        }
        let (path, bytes) = match publish(&self.root, &self.partial).await {
            Ok(published) => published,
            Err(cause) => {
                error.get_or_insert_with(|| format!("cannot rename the recording: {cause}"));
                // Still marked as partial, so the next start tries again.
                (Some(self.partial), 0)
            }
        };
        // What a failure cut off is unknown.
        let is_whole = error.is_none() && path.is_some();
        StoredRecording {
            path,
            format: self.format,
            bytes,
            error,
            duration_ms: is_whole.then(|| (frames * 1000 / u64::from(SAMPLE_RATE)) as i64),
        }
    }
}

/// `flac_length` names the file whose header is kept up to date, and counts
/// the frames that belong into it.
async fn write(mut stream: EncodedStream, file: File, flac_length: Option<(PathBuf, Arc<AtomicU64>)>) -> Option<String> {
    let mut file = BufWriter::with_capacity(WRITE_BUFFER, file);
    let mut flushed_at = Instant::now();
    while let Some(chunk) = stream.next().await {
        let result = match chunk {
            Ok(chunk) => file.write_all(&chunk).await.map_err(|error| write_error(&error)),
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = result {
            // Keeps what still fits.
            let _ = file.flush().await;
            return Some(error);
        }
        if flushed_at.elapsed() >= FLUSH_INTERVAL {
            flushed_at = Instant::now();
            if let Err(error) = file.flush().await {
                return Some(write_error(&error));
            }
            if let Some((path, frames)) = &flac_length {
                // The header may not be there yet, and `finish` reports what
                // stays wrong.
                let _ = write_flac_length(path, frames.load(Ordering::Relaxed)).await;
            }
        }
    }
    let finished = match file.flush().await {
        Ok(()) => file.get_ref().sync_all().await,
        error => error,
    };
    finished.err().map(|error| write_error(&error))
}

fn write_error(error: &std::io::Error) -> String {
    format!("cannot write the recording: {error}")
}

/// Creates `<base>.<extension>.part`, numbered when the name is taken.
async fn create_file(root: &Path, base: &str, extension: &str) -> std::io::Result<(File, String)> {
    let mut number = 1;
    loop {
        let name = if number == 1 {
            format!("{base}.{extension}")
        } else {
            format!("{base}-{number}.{extension}")
        };
        let partial = format!("{name}{PARTIAL_SUFFIX}");
        match OpenOptions::new().write(true).create_new(true).open(root.join(&partial)).await {
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
            Ok(file) => {
                // Checked last: a recording may be getting its final name just now.
                if !fs::try_exists(root.join(&name)).await? {
                    return Ok((file, partial));
                }
                fs::remove_file(root.join(&partial)).await?;
            }
        }
        number += 1;
    }
}

/// Gives a partial file its final name. Returns the new relative path and the
/// size; an empty file is deleted.
pub(super) async fn publish(root: &Path, partial: &str) -> std::io::Result<(Option<String>, i64)> {
    let path = root.join(partial);
    let bytes = fs::metadata(&path).await?.len();
    if bytes == 0 {
        fs::remove_file(&path).await?;
        return Ok((None, 0));
    }
    let name = partial.strip_suffix(PARTIAL_SUFFIX).unwrap_or(partial);
    fs::rename(&path, root.join(name)).await?;
    Ok((Some(name.to_owned()), bytes as i64))
}

/// The encoder cannot go back to fill in the length, and without it players
/// show no duration and cannot seek. It is the last 36 bits of the eight
/// bytes at offset 18 (`STREAMINFO`).
async fn write_flac_length(path: &Path, frames: u64) -> std::io::Result<()> {
    const OFFSET: SeekFrom = SeekFrom::Start(18);
    let mut file = OpenOptions::new().read(true).write(true).open(path).await?;
    file.seek(OFFSET).await?;
    let fields = file.read_u64().await?;
    let mask = (1 << 36) - 1;
    file.seek(OFFSET).await?;
    file.write_u64((fields & !mask) | (frames & mask)).await?;
    file.flush().await
}

/// The name of a show reduced to what every file system and URL takes.
pub(crate) fn file_name_part(name: &str) -> String {
    name.chars()
        .take(60)
        .map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broadcast::format::Container;
    use crate::broadcast::BLOCK_SAMPLES;
    use crate::live::testsupport::{duration_of, tone};

    fn spec(format: AudioFormat) -> EncoderSpec {
        EncoderSpec {
            format,
            container: Container::File,
            bitrate_kbps: 128,
            sample_rate: format.sample_rates()[0],
            channels: 2,
        }
    }

    async fn start(root: &Path, dj: &str, format: AudioFormat) -> Recorder {
        Recorder::start(root, Uuid::nil(), dj, Local::now(), spec(format)).await.unwrap()
    }

    #[tokio::test]
    async fn a_finished_recording_has_the_length_of_the_show() {
        let dir = tempfile::tempdir().unwrap();
        for format in AudioFormat::ALL {
            let mut recorder = start(dir.path(), "Żaneta & co/..", format).await;
            let partial = dir.path().join(recorder.in_progress().path.unwrap());
            for _ in 0..150 {
                assert!(recorder.push(&tone(BLOCK_SAMPLES)));
            }
            assert!(partial.exists());
            let stored = recorder.finish().await;
            assert_eq!((stored.error, stored.duration_ms), (None, Some(3_000)));
            assert!(!partial.exists());
            let relative = stored.path.unwrap();
            assert!(relative.ends_with(&format!("_Żaneta___co___.{}", format.extension())), "{relative}");
            let file = dir.path().join(&relative);
            assert_eq!(stored.bytes as u64, std::fs::metadata(&file).unwrap().len());
            let (decoded, _) = duration_of(&file);
            assert!((2.9..3.2).contains(&decoded), "{format:?}: {decoded} s");
        }
    }

    #[tokio::test]
    async fn a_flac_recording_announces_its_length() {
        let dir = tempfile::tempdir().unwrap();
        let mut recorder = start(dir.path(), "dj", AudioFormat::Flac).await;
        for _ in 0..100 {
            recorder.push(&tone(BLOCK_SAMPLES));
        }
        let stored = recorder.finish().await;
        let (_, announced) = duration_of(&dir.path().join(stored.path.unwrap()));
        assert_eq!(announced, Some(2.0));
    }

    #[tokio::test]
    async fn a_crash_costs_the_last_seconds_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut recorders = Vec::new();
        for format in AudioFormat::ALL {
            recorders.push(start(dir.path(), "dj", format).await);
        }
        let mut ticks = tokio::time::interval(Duration::from_millis(20));
        for _ in 0..160 {
            ticks.tick().await;
            for recorder in &mut recorders {
                assert!(recorder.push(&tone(BLOCK_SAMPLES)));
            }
        }
        // As the next start finds it, without anything being finished.
        for recorder in &recorders {
            let left = dir.path().join(format!("left.{}", recorder.format.extension()));
            std::fs::copy(dir.path().join(&recorder.partial), &left).unwrap();
            let (decoded, announced) = duration_of(&left);
            assert!((1.5..=3.3).contains(&decoded), "{:?}: {decoded} of 3.2 s", recorder.format);
            if recorder.format == AudioFormat::Flac {
                assert!(
                    (announced.unwrap() - decoded).abs() < 0.5,
                    "{announced:?} s announced for {decoded} s"
                );
            }
        }
    }

    #[tokio::test]
    async fn two_shows_in_the_same_second_get_their_own_files() {
        let dir = tempfile::tempdir().unwrap();
        let now = Local::now();
        let mut paths = Vec::new();
        for _ in 0..3 {
            let mut recorder = Recorder::start(dir.path(), Uuid::nil(), "dj", now, spec(AudioFormat::Mp3))
                .await
                .unwrap();
            for _ in 0..50 {
                recorder.push(&tone(BLOCK_SAMPLES));
            }
            paths.push(recorder.finish().await.path.unwrap());
        }
        paths.dedup();
        assert_eq!(paths.len(), 3);
    }

    #[tokio::test]
    async fn a_full_disk_stops_only_the_recording() {
        let dir = tempfile::tempdir().unwrap();
        let full = OpenOptions::new().write(true).open("/dev/full").await.unwrap();
        std::fs::write(dir.path().join("x.mp3.part"), "").unwrap();
        let mut recorder = Recorder::record_to(full, dir.path(), "x.mp3.part".into(), spec(AudioFormat::Mp3)).unwrap();
        let block = tone(SAMPLE_RATE as usize * CHANNELS);
        let mut alive = true;
        for _ in 0..200 {
            alive = recorder.push(&block);
            if !alive {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(!alive, "the failure was not noticed");
        assert!(!recorder.push(&block));
        let stored = recorder.finish().await;
        assert!(stored.error.unwrap().contains("No space left"));
        assert_eq!((stored.path, stored.bytes, stored.duration_ms), (None, 0, None));
    }

    #[tokio::test]
    async fn an_encoder_that_falls_behind_keeps_the_recording_so_far() {
        let dir = tempfile::tempdir().unwrap();
        let mut recorder = start(dir.path(), "dj", AudioFormat::Mp3).await;
        // The test never yields, so nothing is written meanwhile.
        let block = tone(SAMPLE_RATE as usize * CHANNELS);
        let pushed = (0..10_000).take_while(|_| recorder.push(&block)).count();
        assert!(pushed < 10_000);
        let stored = recorder.finish().await;
        assert!(stored.error.unwrap().contains("not consumed fast enough"));
        assert!(stored.bytes > 0);
        assert!(dir.path().join(stored.path.unwrap()).exists());
    }

    #[tokio::test]
    async fn an_unusable_folder_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        let result = Recorder::start(&file, Uuid::nil(), "dj", Local::now(), spec(AudioFormat::Mp3)).await;
        assert!(result.is_err_and(|error| error.contains("recordings folder")));
    }
}
