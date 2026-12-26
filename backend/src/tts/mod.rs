//! Text-to-speech blocks: templates and scripts rendered to audio before
//! they are due, played from the station queue like songs.
pub mod assist;
pub mod cleanup;
mod context;
pub mod handlers;
pub mod models;
pub mod providers;
pub mod python;
pub mod queue;
pub(crate) mod render;
pub mod repository;
pub mod template;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use uuid::Uuid;

use self::python::PythonEnv;

const ELEVENLABS_URL: &str = "https://api.elevenlabs.io";

/// Process-wide TTS resources shared by the API and the worker.
pub struct TtsService {
    dir: PathBuf,
    pub python: Arc<PythonEnv>,
    pub(crate) assistant: assist::Assistant,
    pub(crate) http: reqwest::Client,
    pub(crate) elevenlabs_url: String,
    /// Clips whose loudness could not be measured. They get another try after
    /// a restart.
    unmeasurable: Mutex<HashSet<Uuid>>,
}

impl TtsService {
    pub fn new(dir: impl Into<PathBuf>) -> Arc<Self> {
        Self::with_elevenlabs_url(dir, ELEVENLABS_URL)
    }

    /// Lets tests point the ElevenLabs client at a local server.
    pub fn with_elevenlabs_url(dir: impl Into<PathBuf>, url: &str) -> Arc<Self> {
        let dir = dir.into();
        Arc::new(Self {
            python: Arc::new(PythonEnv::new(dir.join("python"))),
            assistant: assist::Assistant::default(),
            http: reqwest::Client::new(),
            elevenlabs_url: url.trim_end_matches('/').to_owned(),
            unmeasurable: Mutex::default(),
            dir,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn clips_dir(&self) -> PathBuf {
        self.dir.join("clips")
    }
}
