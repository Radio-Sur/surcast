//! Tells one bad file from a storage that is gone, for the item that playback
//! fails at.
//!
//! A network share may never answer. So every file is opened in a thread of its
//! own that nobody waits for; until it has answered, the file counts as
//! unreadable. GStreamer hangs at such a file as well, without telling at which
//! one.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use uuid::Uuid;

/// A file that takes longer hangs. The next start comes later than that, unless
/// somebody asks for it.
const PATIENCE: Duration = Duration::from_millis(500);

#[derive(Clone)]
struct Look {
    path: PathBuf,
    begun_at: Instant,
    /// Whether the file can be read, once that is known.
    answer: Arc<OnceLock<bool>>,
}

impl Look {
    fn is_readable(&self) -> bool {
        self.answer.get() == Some(&true)
    }

    fn is_running(&self) -> bool {
        self.answer.get().is_none()
    }

    fn hangs(&self) -> bool {
        self.is_running() && self.begun_at.elapsed() >= PATIENCE
    }
}

pub(super) struct Suspects {
    pub item: Uuid,
    pub file: PathBuf,
    /// What is started along with the item.
    pub follower: Option<PathBuf>,
    /// Other files of the same storage.
    pub neighbours: Vec<PathBuf>,
}

struct Check {
    item: Uuid,
    file: Look,
    follower: Option<Look>,
    neighbours: Vec<Look>,
}

/// As far as is known.
#[derive(Default)]
pub(super) struct Findings {
    /// The item or one of its neighbours can be read.
    pub is_storage_there: bool,
    /// The file of the item does not answer.
    pub item_hangs: bool,
    /// The item can be read, but the file of its follower does not answer.
    pub only_follower_hangs: bool,
}

#[derive(Default)]
pub(super) struct FileCheck {
    check: Option<Check>,
    /// Files that have not answered yet. They are not opened again, so threads
    /// pile up only with the files that hang.
    waiting: Vec<Look>,
}

impl FileCheck {
    /// Looks at the files, unless that has begun for the same item.
    pub fn begin(&mut self, suspects: Suspects) {
        let Suspects {
            item,
            file,
            follower,
            neighbours,
        } = suspects;
        if self.check.as_ref().is_some_and(|check| check.item == item) {
            return;
        }
        self.check = Some(Check {
            item,
            file: self.look(file),
            follower: follower.map(|file| self.look(file)),
            neighbours: neighbours.into_iter().map(|file| self.look(file)).collect(),
        });
    }

    fn look(&mut self, path: PathBuf) -> Look {
        self.waiting.retain(Look::is_running);
        if let Some(look) = self.waiting.iter().find(|look| look.path == path) {
            return look.clone();
        }
        let look = Look {
            path,
            begun_at: Instant::now(),
            answer: Arc::default(),
        };
        let Look { path, answer, .. } = look.clone();
        let open = move || {
            let _ = answer.set(can_read(&path));
        };
        if let Err(error) = thread::Builder::new().name("file-check".into()).spawn(open) {
            tracing::error!(%error, "cannot check whether a file is readable");
            let _ = look.answer.set(false);
        }
        self.waiting.push(look.clone());
        look
    }

    /// What was found out for `item`. The next check looks again.
    pub fn take(&mut self, item: Uuid) -> Findings {
        let Some(check) = self.check.take().filter(|check| check.item == item) else {
            return Findings::default();
        };
        let is_readable = check.file.is_readable();
        Findings {
            is_storage_there: is_readable || check.neighbours.iter().any(Look::is_readable),
            item_hangs: check.file.hangs(),
            only_follower_hangs: is_readable && check.follower.is_some_and(|look| look.hangs()),
        }
    }

    /// Whether this file was opened and has not answered to this day.
    pub fn hangs(&self, path: &str) -> bool {
        self.waiting.iter().any(|look| look.path == Path::new(path) && look.hangs())
    }

    /// Drops an answer that is not wanted any more.
    pub fn forget(&mut self) {
        self.check = None;
    }

    #[cfg(test)]
    pub fn is_running(&self) -> bool {
        self.waiting.iter().any(Look::is_running)
    }
}

fn can_read(path: &Path) -> bool {
    File::open(path).and_then(|mut file| file.read(&mut [0; 1])).is_ok()
}
