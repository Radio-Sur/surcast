//! What the steps of an import share.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use uuid::Uuid;

use super::archive::Contents;
use super::error::ImportError;
use super::models::{Counts, Notice, NoticeCode, Phase, Selection};
use super::source::{Source, Station};
use crate::config::Config;
use crate::jingles::NewJingle;
use crate::live::repository::StoredRecording;

/// Read by every step, changed by none.
pub(super) struct Job {
    pub archive: PathBuf,
    /// The SQL dump, unpacked.
    pub dump: PathBuf,
    /// Files in the archive.
    pub contents: Contents,
    pub source: Source,
    pub selection: Selection,
    pub config: Config,
    /// The administrator who imports. New stations and playlists belong to
    /// this account.
    pub user_id: Uuid,
    /// The new station for each chosen one, decided before anything is saved,
    /// because folders have its name.
    pub station_ids: HashMap<i64, Uuid>,
    pub monitor: Arc<Monitor>,
}

impl Job {
    /// The chosen stations, their choice and their new ids.
    pub fn stations(&self) -> impl Iterator<Item = (&Station, &super::models::StationSelection, Uuid)> {
        self.selection.stations.iter().filter_map(|choice| {
            let station = self.source.station(choice.id)?;
            Some((station, choice, *self.station_ids.get(&choice.id)?))
        })
    }
}

/// Files that are in their final place already. Made by [`super::media`].
#[derive(Default)]
pub(super) struct Files {
    /// The song for each media number, added now or known before.
    pub songs: HashMap<i64, Uuid>,
    /// Decoded jingles of each chosen jingle playlist, by its number, in its
    /// order.
    pub jingles: HashMap<i64, Vec<NewJingle>>,
    /// By the number of the broadcast.
    pub recordings: HashMap<i64, StoredRecording>,
    /// Passed on by [`super::stations`], which decides the names of stations.
    pub notices: Vec<FileNotice>,
}

/// See [`Monitor::notice`] and [`Monitor::notice_count`].
pub(super) struct FileNotice {
    /// The number of the station, whose name is not unique.
    pub station: i64,
    pub code: NoticeCode,
    pub name: Option<String>,
    /// `None` for a notice without a number.
    pub count: Option<u64>,
}

/// What was saved so far, by the numbers of AzuraCast.
#[derive(Default)]
pub(super) struct Saved {
    /// Names of the new stations, which can differ from the old ones.
    pub station_names: HashMap<i64, String>,
    pub mounts: HashMap<i64, Uuid>,
    /// Only playlists that became playlists, no jingle sets and no clocks.
    pub playlists: HashMap<i64, Uuid>,
    pub streamers: HashMap<i64, Uuid>,
}

/// Progress, notices and the wish to stop. Shared with the panel.
pub(super) struct Monitor {
    phase: Mutex<Phase>,
    current: Mutex<Option<String>>,
    done: AtomicU64,
    total: AtomicU64,
    cancelled: AtomicBool,
    counts: Mutex<Counts>,
    notices: Mutex<BTreeMap<NoticeKey, u64>>,
}

/// Station, code, name, and whether the notice has a number.
type NoticeKey = (Option<String>, NoticeCode, Option<String>, bool);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

impl Monitor {
    pub fn new() -> Self {
        Self {
            phase: Mutex::new(Phase::Reading),
            current: Mutex::default(),
            done: AtomicU64::new(0),
            total: AtomicU64::new(0),
            cancelled: AtomicBool::new(false),
            counts: Mutex::default(),
            notices: Mutex::default(),
        }
    }

    /// Begins a phase. `total` is 0 when it is not known.
    pub fn begin(&self, phase: Phase, total: u64) {
        *lock(&self.phase) = phase;
        *lock(&self.current) = None;
        self.done.store(0, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
    }

    pub fn advance(&self, by: u64) {
        self.done.fetch_add(by, Ordering::Relaxed);
    }

    pub fn show(&self, current: &str) {
        *lock(&self.current) = Some(current.to_owned());
    }

    /// Phase, done, total and the current file.
    pub fn progress(&self) -> (Phase, u64, u64, Option<String>) {
        (
            *lock(&self.phase),
            self.done.load(Ordering::Relaxed),
            self.total.load(Ordering::Relaxed),
            lock(&self.current).clone(),
        )
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// To be asked between files and between batches of rows.
    pub fn check(&self) -> Result<(), ImportError> {
        if self.is_cancelled() {
            Err(ImportError::Cancelled)
        } else {
            Ok(())
        }
    }

    pub fn count(&self, change: impl FnOnce(&mut Counts)) {
        change(&mut lock(&self.counts));
    }

    pub fn counts(&self) -> Counts {
        *lock(&self.counts)
    }

    /// Notes something about a station, or about the server without one. The
    /// same notice is kept once.
    pub fn notice(&self, station: Option<&str>, code: NoticeCode, name: Option<&str>) {
        let key = (station.map(str::to_owned), code, name.map(str::to_owned), false);
        lock(&self.notices).entry(key).or_insert(0);
    }

    /// The same with a number, which adds up. 0 notes nothing.
    pub fn notice_count(&self, station: Option<&str>, code: NoticeCode, name: Option<&str>, count: u64) {
        if count > 0 {
            let key = (station.map(str::to_owned), code, name.map(str::to_owned), true);
            *lock(&self.notices).entry(key).or_insert(0) += count;
        }
    }

    /// Those of the server first, then by station.
    pub fn notices(&self) -> Vec<Notice> {
        lock(&self.notices)
            .iter()
            .map(|((station, code, name, has_count), count)| Notice {
                code: *code,
                station: station.clone(),
                name: name.clone(),
                count: has_count.then_some(*count),
            })
            .collect()
    }
}
