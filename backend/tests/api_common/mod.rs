use axum::Router;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use surcast_backend::api::router;
use surcast_backend::config::Config;
use surcast_backend::icecast::IcecastManager;
use surcast_backend::listeners::ListenersState;

pub fn test_config() -> Config {
    // Keep each app's files isolated for its full lifetime.
    let music_base = tempfile::tempdir().expect("test music dir");
    let music_dir = music_base.path().join("music").to_string_lossy().to_string();
    std::mem::forget(music_base);
    Config::for_tests(music_dir)
}

#[allow(dead_code)]
pub fn create_test_app(pool: PgPool) -> Router {
    create_test_app_with_config(pool, test_config())
}

pub fn create_test_app_with_config(pool: PgPool, config: Config) -> Router {
    let icecast_manager = IcecastManager::new(std::path::Path::new(&config.music_dir).join(".icecast-test"));
    let listeners = ListenersState::new();
    let lifecycle = Arc::new(surcast_backend::stations::handlers::stream::StationLifecycleLocks::default());
    router::create_router(
        pool,
        config,
        Arc::new(Mutex::new(HashMap::new())),
        lifecycle,
        icecast_manager,
        listeners,
    )
}

/// A square wave between two stretches of silence, 8 kHz mono.
#[allow(dead_code)]
pub fn wav(silence_before: f64, sound: f64, silence_after: f64) -> Vec<u8> {
    let samples = |seconds: f64| (seconds * 8_000.0) as usize;
    let mut audio = vec![0i16; samples(silence_before)];
    audio.extend((0..samples(sound)).map(|index| if index % 16 < 8 { 8_000 } else { -8_000 }));
    audio.resize(audio.len() + samples(silence_after), 0);
    let bytes = audio.len() as u32 * 2;
    let mut wav = b"RIFF".to_vec();
    wav.extend_from_slice(&(36 + bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend_from_slice(&8_000u32.to_le_bytes());
    wav.extend_from_slice(&16_000u32.to_le_bytes());
    wav.extend_from_slice(b"\x02\0\x10\0data");
    wav.extend_from_slice(&bytes.to_le_bytes());
    wav.extend(audio.into_iter().flat_map(i16::to_le_bytes));
    wav
}
