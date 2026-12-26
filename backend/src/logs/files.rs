//! The log files: one JSON object per line, one or more files per day and
//! source, named `<source>-<date>.<part>.jsonl`.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, Days, Local, NaiveDate};

use super::entry::{Entry, Filter, Source};

const CHUNK: usize = 64 * 1024;
/// Entries are far shorter; a longer line is damaged and skipped.
const MAX_LINE: usize = 1024 * 1024;
/// How long a failing disk is left alone.
const RETRY: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LogFile {
    pub date: NaiveDate,
    part: u32,
    pub path: PathBuf,
    pub bytes: u64,
}

/// The files of a source, oldest first. None if there is no directory yet.
pub fn list(dir: &Path, source: Source) -> io::Result<Vec<LogFile>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Some((date, part)) = entry.file_name().to_str().and_then(|name| parse_name(name, source)) else {
            continue;
        };
        // Deleted in the meantime.
        let Ok(metadata) = entry.metadata() else { continue };
        files.push(LogFile {
            date,
            part,
            path: entry.path(),
            bytes: metadata.len(),
        });
    }
    files.sort_unstable();
    Ok(files)
}

fn parse_name(name: &str, source: Source) -> Option<(NaiveDate, u32)> {
    let rest = name.strip_prefix(source.as_str())?.strip_prefix('-')?.strip_suffix(".jsonl")?;
    let (date, part) = rest.split_once('.')?;
    Some((date.parse().ok()?, part.parse().ok()?))
}

fn file_path(dir: &Path, source: Source, date: NaiveDate, part: u32) -> PathBuf {
    dir.join(format!("{}-{date}.{part}.jsonl", source.as_str()))
}

/// Deletes the files of days before `oldest`.
pub fn delete_before(dir: &Path, oldest: NaiveDate) -> io::Result<usize> {
    let mut deleted = 0;
    for source in Source::ALL {
        for file in list(dir, source)?.into_iter().take_while(|file| file.date < oldest) {
            fs::remove_file(file.path)?;
            deleted += 1;
        }
    }
    Ok(deleted)
}

#[derive(Clone, Copy)]
pub struct Limits {
    /// A new file is begun above this size.
    pub file_bytes: u64,
    /// The oldest files of a source are deleted above this size.
    pub source_bytes: fn(Source) -> u64,
}

struct OpenFile {
    file: File,
    date: NaiveDate,
    bytes: u64,
}

/// What changed about the disk with the last entry.
#[derive(Debug)]
pub enum DiskChange {
    Failed(io::Error),
    Recovered,
}

/// Appends entries. A failure is reported once; until the disk works again,
/// entries are only tried once a minute.
pub struct Disk {
    dir: PathBuf,
    limits: Limits,
    open: [Option<OpenFile>; Source::ALL.len()],
    retry_at: Option<Instant>,
}

impl Disk {
    pub fn new(dir: PathBuf, limits: Limits) -> Self {
        Self {
            dir,
            limits,
            open: [const { None }; Source::ALL.len()],
            retry_at: None,
        }
    }

    pub fn write(&mut self, source: Source, entry: &Entry, today: NaiveDate, now: Instant) -> Option<DiskChange> {
        if self.retry_at.is_some_and(|at| now < at) {
            return None;
        }
        match self.append(source, entry, today) {
            Ok(()) => self.retry_at.take().map(|_| DiskChange::Recovered),
            Err(error) => {
                // Part of the line may have been written.
                self.open[source as usize] = None;
                let first = self.retry_at.replace(now + RETRY).is_none();
                first.then_some(DiskChange::Failed(error))
            }
        }
    }

    fn append(&mut self, source: Source, entry: &Entry, today: NaiveDate) -> io::Result<()> {
        let slot = &mut self.open[source as usize];
        let fits = |open: &OpenFile| open.date >= today && open.bytes < self.limits.file_bytes;
        if !slot.as_ref().is_some_and(fits) {
            *slot = None;
            *slot = Some(open_file(&self.dir, source, today, self.limits)?);
        }
        let open = slot.as_mut().expect("just opened");
        let mut line = serde_json::to_vec(entry)?;
        line.push(b'\n');
        open.file.write_all(&line)?;
        open.bytes += line.len() as u64;
        Ok(())
    }
}

/// The file for the next entry. The day never goes back, also when the clock
/// or the time zone does, so that the files stay in the order of the ids.
fn open_file(dir: &Path, source: Source, today: NaiveDate, limits: Limits) -> io::Result<OpenFile> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let files = list(dir, source)?;
    let (date, part) = match files.last() {
        Some(last) if last.date >= today && last.bytes < limits.file_bytes => (last.date, last.part),
        Some(last) if last.date >= today => (last.date, last.part + 1),
        _ => (today, 1),
    };
    let path = file_path(dir, source, date, part);
    let mut file = OpenOptions::new().create(true).read(true).append(true).mode(0o600).open(&path)?;
    let mut bytes = file.metadata()?.len();
    if bytes > 0 {
        // The last line may have been cut off by a full disk or a crash.
        file.seek(SeekFrom::End(-1))?;
        let mut end = [0];
        file.read_exact(&mut end)?;
        if end != *b"\n" {
            file.write_all(b"\n")?;
            bytes += 1;
        }
    }

    let mut total: u64 = files.iter().map(|file| file.bytes).sum();
    for old in files.iter().filter(|file| file.path != path) {
        if total <= (limits.source_bytes)(source) {
            break;
        }
        fs::remove_file(&old.path)?;
        total -= old.bytes;
    }
    Ok(OpenFile { file, date, bytes })
}

/// Lines of a file from the last to the first.
struct ReverseLines {
    file: File,
    /// Where `buffer` begins in the file.
    start: u64,
    buffer: Vec<u8>,
}

impl ReverseLines {
    fn open(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let start = file.seek(SeekFrom::End(0))?;
        Ok(Self {
            file,
            start,
            buffer: Vec::new(),
        })
    }

    fn next(&mut self) -> io::Result<Option<Vec<u8>>> {
        // Only what was not searched before.
        let mut searched = 0;
        loop {
            let unsearched = self.buffer.len() - searched;
            if let Some(newline) = self.buffer[..unsearched].iter().rposition(|byte| *byte == b'\n') {
                let line = self.buffer.split_off(newline + 1);
                self.buffer.truncate(newline);
                if line.is_empty() {
                    searched = 0;
                    continue;
                }
                return Ok(Some(line));
            }
            if self.start == 0 {
                let line = std::mem::take(&mut self.buffer);
                return Ok((!line.is_empty()).then_some(line));
            }
            if self.buffer.len() > MAX_LINE {
                self.buffer.clear();
            }
            searched = self.buffer.len();
            let size = self.start.min(CHUNK as u64);
            self.start -= size;
            let mut chunk = vec![0; size as usize];
            self.file.seek(SeekFrom::Start(self.start))?;
            self.file.read_exact(&mut chunk)?;
            chunk.append(&mut self.buffer);
            self.buffer = chunk;
        }
    }
}

/// The id of a stored line, without reading the rest of it.
fn line_id(line: &[u8]) -> Option<u64> {
    let digits = line.strip_prefix(br#"{"id":"#)?;
    let end = digits.iter().position(|byte| !byte.is_ascii_digit())?;
    std::str::from_utf8(&digits[..end]).ok()?.parse().ok()
}

fn first_id(path: &Path) -> io::Result<Option<u64>> {
    let mut line = Vec::new();
    BufReader::new(File::open(path)?.take(64)).read_until(b'\n', &mut line)?;
    Ok(line_id(&line))
}

/// The highest id stored so far.
pub fn last_id(dir: &Path) -> io::Result<u64> {
    let mut last = 0;
    for source in Source::ALL {
        for file in list(dir, source)?.iter().rev() {
            let mut lines = ReverseLines::open(&file.path)?;
            let mut found = None;
            while let Some(line) = lines.next()? {
                found = line_id(&line);
                if found.is_some() {
                    break;
                }
            }
            if let Some(id) = found {
                last = last.max(id);
                break;
            }
        }
    }
    Ok(last)
}

/// Up to `limit` matching entries older than `before`, newest first. Reads
/// backwards in small pieces, whatever the size of the files.
pub fn search(dir: &Path, source: Source, filter: &Filter, before: u64, limit: usize, cancelled: &AtomicBool) -> io::Result<Vec<Entry>> {
    let mut found = Vec::new();
    // Dates of files are local days and may lag behind the clock.
    let day = |time: DateTime<chrono::Utc>| time.with_timezone(&Local).date_naive();
    let last_day = [i64::try_from(before).ok().and_then(DateTime::from_timestamp_micros), filter.to]
        .into_iter()
        .flatten()
        .min()
        .and_then(|time| day(time).checked_add_days(Days::new(2)));
    let first_day = filter.from.and_then(|time| day(time).checked_sub_days(Days::new(2)));
    for file in list(dir, source)?.iter().rev() {
        if last_day.is_some_and(|last| file.date > last) {
            continue;
        }
        if first_day.is_some_and(|first| file.date < first) {
            break;
        }
        let mut lines = match ReverseLines::open(&file.path) {
            Ok(lines) => lines,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if first_id(&file.path)?.is_some_and(|first| first >= before) {
            continue;
        }
        while let Some(line) = lines.next()? {
            if cancelled.load(Ordering::Relaxed) {
                return Ok(found);
            }
            if line_id(&line).is_none_or(|id| id >= before) {
                continue;
            }
            let Ok(entry) = serde_json::from_slice::<Entry>(&line) else {
                continue;
            };
            if filter.matches(&entry) {
                found.push(entry);
                if found.len() == limit {
                    return Ok(found);
                }
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logs::entry::Level;
    use serde_json::Map;

    const SMALL: Limits = Limits {
        file_bytes: 400,
        source_bytes: |_| 1200,
    };
    const LARGE: Limits = Limits {
        file_bytes: u64::MAX,
        source_bytes: |_| u64::MAX,
    };

    fn date(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 3, day).unwrap()
    }

    fn entry(id: u64, message: &str) -> Entry {
        Entry {
            id,
            ..Entry::new(Level::Info, "test", message.into(), Map::new())
        }
    }

    fn names(dir: &Path) -> Vec<String> {
        let files = list(dir, Source::App).unwrap();
        files
            .iter()
            .map(|file| file.path.file_name().unwrap().to_str().unwrap().to_owned())
            .collect()
    }

    fn ids(dir: &Path, filter: &Filter, before: u64, limit: usize) -> Vec<u64> {
        let found = search(dir, Source::App, filter, before, limit, &AtomicBool::new(false)).unwrap();
        found.iter().map(|entry| entry.id).collect()
    }

    #[test]
    fn every_day_has_its_own_file_and_the_day_never_goes_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut disk = Disk::new(dir.path().join("logs"), LARGE);
        for (id, day) in [(1, 1), (2, 1), (3, 2), (4, 1)] {
            assert!(disk.write(Source::App, &entry(id, "x"), date(day), Instant::now()).is_none());
        }
        // Another run, after the clock was corrected.
        let mut disk = Disk::new(dir.path().join("logs"), LARGE);
        assert!(disk.write(Source::App, &entry(5, "x"), date(1), Instant::now()).is_none());
        let dir = dir.path().join("logs");
        assert_eq!(names(&dir), ["app-2026-03-01.1.jsonl", "app-2026-03-02.1.jsonl"]);
        assert_eq!(ids(&dir, &Filter::default(), u64::MAX, 10), [5, 4, 3, 2, 1]);
        assert_eq!(last_id(&dir).unwrap(), 5);
    }

    #[test]
    fn the_oldest_files_go_when_a_source_grows_too_large() {
        let dir = tempfile::tempdir().unwrap();
        let mut disk = Disk::new(dir.path().into(), SMALL);
        disk.write(Source::IcecastError, &entry(1, "other"), date(1), Instant::now());
        for id in 1..=60 {
            disk.write(Source::App, &entry(id, "some message"), date(1 + (id / 30) as u32), Instant::now());
        }
        let files = list(dir.path(), Source::App).unwrap();
        assert!(files.iter().map(|file| file.bytes).sum::<u64>() < 1200 + 2 * 400);
        assert!(files.iter().all(|file| file.date >= date(2)), "{files:?}");
        let kept = ids(dir.path(), &Filter::default(), u64::MAX, 100);
        assert_eq!(kept.first(), Some(&60));
        assert!(kept.windows(2).all(|pair| pair[0] == pair[1] + 1), "without gaps: {kept:?}");
        assert_eq!(list(dir.path(), Source::IcecastError).unwrap().len(), 1);
    }

    #[test]
    fn old_days_are_deleted_and_foreign_files_stay() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "app-2026-03-01.1.jsonl",
            "app-2026-03-01.2.jsonl",
            "app-2026-03-02.1.jsonl",
            "icecast_access-2026-02-01.1.jsonl",
            "app-2026-02-01.txt",
        ] {
            fs::write(dir.path().join(name), "").unwrap();
        }
        assert_eq!(delete_before(dir.path(), date(2)).unwrap(), 3);
        assert_eq!(names(dir.path()), ["app-2026-03-02.1.jsonl"]);
        assert!(dir.path().join("app-2026-02-01.txt").exists());
        assert_eq!(delete_before(&dir.path().join("missing"), date(2)).unwrap(), 0);
    }

    #[test]
    fn pages_continue_across_files_without_gaps_or_repeats() {
        let dir = tempfile::tempdir().unwrap();
        let mut disk = Disk::new(
            dir.path().into(),
            Limits {
                file_bytes: 1000,
                source_bytes: |_| u64::MAX,
            },
        );
        // Ids are times, by which files are left out.
        let id = |number: u64| (date(1).and_hms_opt(12, 0, 0).unwrap().and_utc().timestamp_micros()) as u64 + number * 6 * 3_600_000_000;
        // Long lines cross the borders of the chunks that are read.
        for number in 0..40 {
            let message = "ż".repeat(if number % 7 == 0 { CHUNK } else { 10 });
            disk.write(
                Source::App,
                &entry(id(number), &message),
                date(1 + number as u32 / 4),
                Instant::now(),
            );
        }
        let mut all = Vec::new();
        let mut before = u64::MAX;
        loop {
            let page = ids(dir.path(), &Filter::default(), before, 7);
            // New entries do not move the pages.
            disk.write(Source::App, &entry(id(100) + all.len() as u64, "later"), date(26), Instant::now());
            let Some(last) = page.last() else { break };
            before = *last;
            all.extend(page);
        }
        assert_eq!(all, (0..40).rev().map(id).collect::<Vec<_>>());
    }

    #[test]
    fn a_cut_off_line_costs_only_itself() {
        let dir = tempfile::tempdir().unwrap();
        let mut disk = Disk::new(dir.path().into(), LARGE);
        disk.write(Source::App, &entry(1, "x"), date(1), Instant::now());
        let path = dir.path().join("app-2026-03-01.1.jsonl");
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(br#"{"id":2,"time":"2026-"#)
            .unwrap();
        assert_eq!(ids(dir.path(), &Filter::default(), u64::MAX, 10), [1]);
        let mut disk = Disk::new(dir.path().into(), LARGE);
        disk.write(Source::App, &entry(3, "x"), date(1), Instant::now());
        assert_eq!(ids(dir.path(), &Filter::default(), u64::MAX, 10), [3, 1]);
    }

    #[test]
    fn a_broken_disk_is_reported_once_and_tried_again_later() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs");
        fs::write(&path, "a file in the way").unwrap();
        let mut disk = Disk::new(path.clone(), LARGE);
        let start = Instant::now();
        assert!(matches!(
            disk.write(Source::App, &entry(1, "x"), date(1), start),
            Some(DiskChange::Failed(_))
        ));
        assert!(disk.write(Source::App, &entry(2, "x"), date(1), start).is_none());
        assert!(disk.write(Source::App, &entry(3, "x"), date(1), start + RETRY).is_none());
        fs::remove_file(&path).unwrap();
        assert!(disk.write(Source::App, &entry(4, "x"), date(1), start + RETRY).is_none());
        assert!(matches!(
            disk.write(Source::App, &entry(5, "x"), date(1), start + 2 * RETRY),
            Some(DiskChange::Recovered)
        ));
        assert_eq!(ids(&path, &Filter::default(), u64::MAX, 10), [5]);
    }
}
