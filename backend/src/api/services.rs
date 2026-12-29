use std::sync::Arc;

use axum::extract::FromRef;

use super::AppState;
use crate::azuracast::AzuracastService;
use crate::backups::BackupService;
use crate::config::Config;
use crate::events::EventBus;
use crate::logs::LogStore;
use crate::tts::TtsService;
use crate::web::TlsService;

/// Process-wide services shared by handlers and background tasks.
#[derive(Clone)]
pub struct Services {
    pub tts: Arc<TtsService>,
    pub azuracast: Arc<AzuracastService>,
    pub events: Arc<EventBus>,
    pub logs: Arc<LogStore>,
    pub backups: Arc<BackupService>,
    pub tls: Arc<TlsService>,
}

impl Services {
    /// With a log that does not listen to `tracing`: see [`crate::logs::init`].
    pub fn new(config: &Config) -> Self {
        Self::with_logs(config, LogStore::detached())
    }

    pub fn with_logs(config: &Config, logs: Arc<LogStore>) -> Self {
        Self {
            tts: TtsService::new(&config.tts_dir),
            azuracast: AzuracastService::new(config),
            events: EventBus::new(),
            logs,
            backups: BackupService::new(config),
            tls: TlsService::new(),
        }
    }
}

macro_rules! extractable {
    ($($field:ident: $service:ty),+ $(,)?) => {
        $(impl FromRef<AppState> for Arc<$service> {
            fn from_ref(state: &AppState) -> Self {
                state.services.$field.clone()
            }
        })+
    };
}

extractable!(
    tts: TtsService,
    azuracast: AzuracastService,
    events: EventBus,
    logs: LogStore,
    backups: BackupService,
    tls: TlsService,
);
