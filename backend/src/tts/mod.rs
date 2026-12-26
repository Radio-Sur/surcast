//! Text-to-speech blocks: templates and scripts rendered to audio before
//! they are due, played from the station queue like songs.
pub mod assist;
pub mod cleanup;
mod context;
pub mod handlers;
pub mod models;
mod plan;
pub mod providers;
pub mod python;
pub mod queue;
pub mod repository;
pub mod template;
pub mod worker;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use self::python::PythonEnv;

const ELEVENLABS_URL: &str = "https://api.elevenlabs.io";

/// Process-wide TTS resources shared by the API and the worker.
pub struct TtsService {
    dir: PathBuf,
    pub python: Arc<PythonEnv>,
    pub(crate) assistant: assist::Assistant,
    pub(crate) http: reqwest::Client,
    pub(crate) elevenlabs_url: String,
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
