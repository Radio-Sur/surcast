use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use tracing_subscriber::{reload, EnvFilter, Registry};

const DETAILED: &str = "surcast_backend=debug,tower_http=debug";

/// How much the log of the panel contains. The console is not affected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Detail {
    /// As the server was started.
    Default,
    Debug,
}

struct Filter {
    handle: reload::Handle<EnvFilter, Registry>,
    default: fn() -> EnvFilter,
}

/// Changes the level of the running program, until its next start.
#[derive(Default)]
pub struct LevelControl {
    /// `None` when nothing listens to `tracing`.
    filter: Option<Filter>,
    debug: AtomicBool,
}

impl LevelControl {
    pub fn new(handle: reload::Handle<EnvFilter, Registry>, default: fn() -> EnvFilter) -> Self {
        Self {
            filter: Some(Filter { handle, default }),
            debug: AtomicBool::new(false),
        }
    }

    pub fn get(&self) -> Detail {
        if self.debug.load(Ordering::Relaxed) {
            Detail::Debug
        } else {
            Detail::Default
        }
    }

    pub fn set(&self, detail: Detail) -> Result<(), reload::Error> {
        if let Some(Filter { handle, default }) = &self.filter {
            handle.reload(match detail {
                Detail::Default => default(),
                Detail::Debug => EnvFilter::new(DETAILED),
            })?;
        }
        self.debug.store(detail == Detail::Debug, Ordering::Relaxed);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::Layer;

    use super::*;
    use crate::logs::entry::{Filter as EntryFilter, Source};
    use crate::logs::layer::PanelLayer;
    use crate::logs::store::LogStore;

    #[test]
    fn more_detail_can_be_switched_on_and_off_while_running() {
        let dir = tempfile::tempdir().unwrap();
        let default = || EnvFilter::new("surcast_backend=info");
        let (filter, handle) = reload::Layer::new(default());
        let logs = Arc::new(LogStore::new(Some(dir.path().into())).with_level(LevelControl::new(handle, default)));
        let subscriber = tracing_subscriber::registry().with(PanelLayer(logs.clone()).with_filter(filter));
        tracing::subscriber::with_default(subscriber, || {
            for (detail, text) in [(Detail::Default, "first"), (Detail::Debug, "second"), (Detail::Default, "third")] {
                logs.level().set(detail).unwrap();
                assert_eq!(logs.level().get(), detail);
                tracing::debug!("{text}");
            }
        });
        logs.flush();
        let page = logs.search(Source::App, &EntryFilter::default(), None, 10, &AtomicBool::new(false));
        let messages: Vec<_> = page.entries.iter().map(|entry| entry.message.as_str()).collect();
        assert_eq!(messages, ["second"]);
    }
}
