//! Keeps entries: the latest ones in memory, all of them in files. A thread of
//! its own does the work, so whoever logs only puts the entry into a queue.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use chrono::{DateTime, Days, Local, NaiveDate, Utc};
use serde_json::Map;
use tokio::sync::broadcast;

use super::audit::AuditLog;
use super::entry::{Entry, Filter, Level, Source};
use super::files::{self, Disk, DiskChange, Limits, LogFile};
use super::level::LevelControl;

/// Messages of the log about itself. The layer leaves them out: the log puts
/// them into memory on its own, and writing about writing would never end.
pub const OWN_TARGET: &str = "surcast_backend::logs::store";

/// Entries that wait for the thread; more at once are dropped and counted.
const QUEUE: usize = 4096;
/// Entries a live view may fall behind before it loses some.
const LIVE_BUFFER: usize = 1024;

const LIMITS: Limits = Limits {
    file_bytes: 16 * 1024 * 1024,
    source_bytes: |source| match source {
        Source::App => 256 * 1024 * 1024,
        Source::IcecastError | Source::IcecastAccess => 64 * 1024 * 1024,
    },
};

struct Recent {
    entries: Mutex<VecDeque<Arc<Entry>>>,
    capacity: usize,
    live: broadcast::Sender<Arc<Entry>>,
}

impl Recent {
    fn new(source: Source) -> Self {
        Self {
            entries: Mutex::default(),
            capacity: match source {
                Source::App => 2000,
                Source::IcecastError | Source::IcecastAccess => 500,
            },
            live: broadcast::Sender::new(LIVE_BUFFER),
        }
    }

    fn lock(&self) -> MutexGuard<'_, VecDeque<Arc<Entry>>> {
        self.entries.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn push(&self, entry: Entry) {
        let entry = Arc::new(entry);
        let mut entries = self.lock();
        if entries.len() == self.capacity {
            entries.pop_front();
        }
        entries.push_back(entry.clone());
        // Under the lock, so that `LogStore::follow` sees both or neither.
        let _ = self.live.send(entry);
    }
}

struct Shared {
    recent: [Recent; Source::ALL.len()],
    dropped: AtomicU64,
    /// Why nothing is written to files at the moment.
    disk_error: Mutex<Option<String>>,
}

impl Shared {
    fn recent(&self, source: Source) -> &Recent {
        &self.recent[source as usize]
    }

    fn disk_error(&self) -> MutexGuard<'_, Option<String>> {
        self.disk_error.lock().unwrap_or_else(|error| error.into_inner())
    }
}

enum Message {
    Entry(Source, Entry),
    Flush(mpsc::Sender<()>),
}

#[derive(Debug)]
pub struct Page {
    /// Newest first.
    pub entries: Vec<Entry>,
    pub has_more: bool,
}

/// Recent messages of the backend and of Icecast, and the way into the audit
/// log.
pub struct LogStore {
    shared: Arc<Shared>,
    writer: Option<(PathBuf, SyncSender<Message>)>,
    audit: AuditLog,
    level: LevelControl,
}

impl LogStore {
    /// Keeps nothing on disk and does not listen to `tracing`.
    pub fn detached() -> Arc<Self> {
        Arc::new(Self::new(None))
    }

    /// Keeps entries in `dir` as well.
    pub fn open(dir: impl Into<PathBuf>) -> Arc<Self> {
        Arc::new(Self::new(Some(dir.into())))
    }

    pub(super) fn new(dir: Option<PathBuf>) -> Self {
        let shared = Arc::new(Shared {
            recent: Source::ALL.map(Recent::new),
            dropped: AtomicU64::new(0),
            disk_error: Mutex::default(),
        });
        let writer = dir.map(|dir| {
            let (sender, queue) = mpsc::sync_channel(QUEUE);
            let writer = Writer {
                shared: shared.clone(),
                // Entries of the previous run must stay below the new ones.
                last_id: files::last_id(&dir).unwrap_or_default(),
                disk: Disk::new(dir.clone(), LIMITS),
            };
            std::thread::Builder::new()
                .name("logs".into())
                .spawn(move || writer.run(&queue))
                .expect("a thread can be started");
            (dir, sender)
        });
        Self {
            shared,
            writer,
            audit: AuditLog::default(),
            level: LevelControl::default(),
        }
    }

    pub(super) fn with_level(mut self, level: LevelControl) -> Self {
        self.level = level;
        self
    }

    pub fn audit(&self) -> &AuditLog {
        &self.audit
    }

    pub fn level(&self) -> &LevelControl {
        &self.level
    }

    fn dir(&self) -> Option<&Path> {
        self.writer.as_ref().map(|(dir, _)| dir.as_path())
    }

    /// Never blocks: any thread may log, the real-time one included.
    pub fn record(&self, source: Source, entry: Entry) {
        if let Some((_, queue)) = &self.writer {
            if queue.try_send(Message::Entry(source, entry)).is_err() {
                self.shared.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Waits until everything recorded so far is stored and shown on the
    /// console, though not for long: a dead disk or a stopped console never
    /// takes it.
    pub fn flush(&self) {
        if let Some((_, queue)) = &self.writer {
            super::flush_queue(queue, Message::Flush, super::FLUSH_PATIENCE);
        }
        super::flush_console();
    }

    pub fn disk_error(&self) -> Option<String> {
        self.shared.disk_error().clone()
    }

    /// One page of the entries older than `before`. Reads files, so it does
    /// not belong on an async thread.
    pub fn search(&self, source: Source, filter: &Filter, before: Option<u64>, limit: usize, cancelled: &AtomicBool) -> Page {
        let mut before = before.unwrap_or(u64::MAX);
        // One more than asked for tells whether there is another page.
        let wanted = limit + 1;
        let mut entries: Vec<Entry> = Vec::new();
        {
            let recent = self.shared.recent(source).lock();
            let older = recent.iter().rev().skip_while(|entry| entry.id >= before);
            entries.extend(
                older
                    .filter(|entry| filter.matches(entry))
                    .take(wanted)
                    .map(|entry| Entry::clone(entry)),
            );
            // What is in memory is not read again from the files.
            before = recent.front().map_or(before, |oldest| oldest.id.min(before));
        }
        if let Some(dir) = self.dir().filter(|_| entries.len() < wanted) {
            match files::search(dir, source, filter, before, wanted - entries.len(), cancelled) {
                Ok(found) => entries.extend(found),
                Err(error) => tracing::warn!(target: OWN_TARGET, %error, "cannot read the log files"),
            }
        }
        let has_more = entries.len() > limit;
        entries.truncate(limit);
        Page { entries, has_more }
    }

    /// Entries in memory after the one with the id `after`, oldest first, and
    /// everything that follows them.
    pub fn follow(&self, source: Source, after: Option<u64>) -> (Vec<Arc<Entry>>, broadcast::Receiver<Arc<Entry>>) {
        let recent = self.shared.recent(source);
        let entries = recent.lock();
        let missed = after.map_or_else(Vec::new, |after| entries.iter().filter(|entry| entry.id > after).cloned().collect());
        (missed, recent.live.subscribe())
    }

    /// The stored files of a source, oldest first.
    pub fn files(&self, source: Source) -> std::io::Result<Vec<LogFile>> {
        self.dir().map_or_else(|| Ok(Vec::new()), |dir| files::list(dir, source))
    }

    /// Forgets what is older than `days`; 0 keeps everything.
    pub fn prune(&self, days: i32) {
        self.prune_at(days, Utc::now());
    }

    fn prune_at(&self, days: i32, now: DateTime<Utc>) {
        let days = Days::new(days.max(0) as u64);
        let (Some(oldest_day), Some(oldest)) = (local_day(now).checked_sub_days(days), now.checked_sub_days(days)) else {
            return;
        };
        if days == Days::new(0) {
            return;
        }
        for recent in &self.shared.recent {
            recent.lock().retain(|entry| entry.time >= oldest);
        }
        let Some(dir) = self.dir() else { return };
        match files::delete_before(dir, oldest_day) {
            Ok(0) => {}
            Ok(files) => tracing::info!("Deleted {files} expired log files"),
            Err(error) => tracing::error!(%error, "failed to delete expired log files"),
        }
    }
}

fn local_day(time: DateTime<Utc>) -> NaiveDate {
    time.with_timezone(&Local).date_naive()
}

struct Writer {
    shared: Arc<Shared>,
    disk: Disk,
    last_id: u64,
}

impl Writer {
    fn run(mut self, queue: &Receiver<Message>) {
        while let Ok(message) = queue.recv() {
            match message {
                Message::Entry(source, entry) => self.store(source, entry),
                Message::Flush(done) => {
                    let _ = done.send(());
                }
            }
            let dropped = self.shared.dropped.swap(0, Ordering::Relaxed);
            if dropped > 0 {
                let mut entry = own_entry(Level::Warn, "Too many messages at once, some are missing here");
                entry.fields.insert("missing".into(), dropped.into());
                self.store(Source::App, entry);
            }
        }
    }

    fn store(&mut self, source: Source, mut entry: Entry) {
        entry.remove_secrets();
        entry.id = self.next_id();
        let change = self.disk.write(source, &entry, local_day(Utc::now()), Instant::now());
        self.shared.recent(source).push(entry);
        let mut note = match change {
            None => return,
            Some(DiskChange::Failed(error)) => {
                tracing::warn!(target: OWN_TARGET, %error, "Logs cannot be written to disk and are kept in memory only");
                let mut note = own_entry(Level::Warn, "Logs cannot be written to disk and are kept in memory only");
                note.fields.insert("error".into(), error.to_string().into());
                *self.shared.disk_error() = Some(error.to_string());
                note
            }
            Some(DiskChange::Recovered) => {
                tracing::info!(target: OWN_TARGET, "Logs are written to disk again");
                *self.shared.disk_error() = None;
                own_entry(Level::Info, "Logs are written to disk again")
            }
        };
        note.id = self.next_id();
        self.shared.recent(Source::App).push(note);
    }

    /// Starts with the time in microseconds, which is exact in JavaScript, and
    /// never goes back.
    fn next_id(&mut self) -> u64 {
        let now = u64::try_from(Utc::now().timestamp_micros()).unwrap_or_default();
        self.last_id = now.max(self.last_id + 1);
        self.last_id
    }
}

fn own_entry(level: Level, message: &str) -> Entry {
    Entry::new(level, OWN_TARGET, message.into(), Map::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn say(store: &LogStore, message: &str) {
        store.record(Source::App, Entry::new(Level::Info, "test", message.into(), Map::new()));
    }

    fn messages(store: &LogStore) -> Vec<String> {
        let page = store.search(Source::App, &Filter::default(), None, 10_000, &AtomicBool::new(false));
        page.entries.into_iter().map(|entry| entry.message).collect()
    }

    #[test]
    fn pages_join_memory_and_files_of_earlier_runs() {
        let dir = tempfile::tempdir().unwrap();
        let first = LogStore::open(dir.path());
        for number in 0..2500 {
            say(&first, &number.to_string());
            if number % 1000 == 0 {
                first.flush();
            }
        }
        first.flush();
        drop(first);
        let store = LogStore::open(dir.path());
        for number in 2500..2510 {
            say(&store, &number.to_string());
        }
        store.flush();

        let mut before = None;
        let mut seen = Vec::new();
        loop {
            let page = store.search(Source::App, &Filter::default(), before, 300, &AtomicBool::new(false));
            before = page.entries.last().map(|entry| entry.id);
            seen.extend(page.entries.into_iter().map(|entry| entry.message));
            if !page.has_more {
                break;
            }
        }
        assert_eq!(seen, (0..2510).rev().map(|number| number.to_string()).collect::<Vec<_>>());
    }

    #[test]
    fn an_unusable_directory_costs_one_warning_and_no_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs");
        std::fs::write(&path, "a file in the way").unwrap();
        let store = LogStore::open(path);
        for message in ["a", "b", "c"] {
            say(&store, message);
        }
        store.flush();
        assert_eq!(
            messages(&store),
            ["c", "b", "Logs cannot be written to disk and are kept in memory only", "a"]
        );
        assert!(store.disk_error().is_some());
    }

    #[test]
    fn expired_entries_leave_memory_and_disk() {
        let dir = tempfile::tempdir().unwrap();
        let store = LogStore::open(dir.path());
        say(&store, "today");
        store.flush();
        store.prune_at(0, Utc::now() + chrono::Duration::days(1000));
        store.prune_at(3, Utc::now() + chrono::Duration::days(2));
        assert_eq!(messages(&store), ["today"]);
        store.prune_at(3, Utc::now() + chrono::Duration::days(5));
        assert!(messages(&store).is_empty());
        assert!(store.files(Source::App).unwrap().is_empty());
    }

    #[test]
    fn a_dead_disk_does_not_keep_the_program_from_ending() {
        let mut store = LogStore::new(None);
        // Nobody reads the queue, and it is full.
        let (sender, _queue) = mpsc::sync_channel(1);
        store.writer = Some((PathBuf::new(), sender));
        say(&store, "a");
        let (_, queue) = store.writer.as_ref().unwrap();
        assert!(!crate::logs::flush_queue(
            queue,
            Message::Flush,
            std::time::Duration::from_millis(20)
        ));
    }

    #[tokio::test]
    async fn a_live_view_continues_where_the_list_ended() {
        let dir = tempfile::tempdir().unwrap();
        let store = LogStore::open(dir.path());
        for message in ["a", "b", "c"] {
            say(&store, message);
        }
        store.flush();
        let oldest = store.shared.recent(Source::App).lock().front().unwrap().id;
        let (missed, mut live) = store.follow(Source::App, Some(oldest));
        assert_eq!(missed.iter().map(|entry| entry.message.as_str()).collect::<Vec<_>>(), ["b", "c"]);
        say(&store, "d");
        assert_eq!(live.recv().await.unwrap().message, "d");
        assert!(store.follow(Source::App, None).0.is_empty());
    }
}
