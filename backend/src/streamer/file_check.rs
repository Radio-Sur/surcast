//! Tells one bad file from a storage that is gone, for the item that playback
//! fails at.
//!
//! A network share may never answer. So every file is opened in a thread of its
//! own that nobody waits for; until it has answered, the file counts as
//! unreadable.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use uuid::Uuid;

struct Check {
    item: Uuid,
    /// Whether any of the files can be read. Every thread at work holds it.
    is_readable: Arc<AtomicBool>,
}

impl Check {
    fn is_running(&self) -> bool {
        Arc::strong_count(&self.is_readable) > 1
    }
}

#[derive(Default)]
pub(super) struct FileCheck(Option<Check>);

impl FileCheck {
    /// Looks at `paths` on behalf of `item`, unless that has been done, or an
    /// earlier check still waits for its answer: threads must not pile up.
    pub fn begin(&mut self, item: Uuid, paths: Vec<PathBuf>) {
        if self.0.as_ref().is_some_and(|check| check.item == item || check.is_running()) {
            return;
        }
        let is_readable = Arc::new(AtomicBool::new(false));
        for path in paths {
            let is_readable = is_readable.clone();
            let look = move || {
                if can_read(&path) {
                    is_readable.store(true, Ordering::Release);
                }
            };
            if let Err(error) = thread::Builder::new().name("file-check".into()).spawn(look) {
                tracing::error!(%error, "cannot check whether a file is readable");
            }
        }
        self.0 = Some(Check { item, is_readable });
    }

    /// Whether any of the files of `item` was readable, as far as is known.
    /// The next check looks again.
    pub fn take(&mut self, item: Uuid) -> bool {
        let is_readable = self
            .0
            .as_ref()
            .is_some_and(|check| check.item == item && check.is_readable.load(Ordering::Acquire));
        self.forget();
        is_readable
    }

    /// Drops an answer that is not wanted any more.
    pub fn forget(&mut self) {
        self.0.take_if(|check| !check.is_running());
    }

    #[cfg(test)]
    pub fn is_running(&self) -> bool {
        self.0.as_ref().is_some_and(Check::is_running)
    }
}

fn can_read(path: &Path) -> bool {
    File::open(path).and_then(|mut file| file.read(&mut [0; 1])).is_ok()
}
