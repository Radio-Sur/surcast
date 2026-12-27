//! A station that really plays, recorded.

use std::path::PathBuf;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::Json;

use super::models::{ProgramFile, ProgramSettings, ProgramState};
use super::{handlers, repository};
use crate::events::testsupport::Radio;
use crate::live::testsupport::duration_of;
use crate::stations::handlers::stream::StationCommand;
use crate::test_db::run_with_test_db;

async fn command(radio: &Radio, command: StationCommand) {
    command.execute(&radio.state, None, radio.station, Ok(())).await.unwrap();
}

async fn save(radio: &Radio, settings: ProgramSettings) {
    let state = radio.state.clone();
    let _ = handlers::update_settings(
        State(state.db),
        State(state.config),
        State(state.streamers),
        State(state.lifecycle),
        Path(radio.station.to_string()),
        Json(settings),
    )
    .await
    .unwrap();
}

async fn state_of(radio: &Radio) -> ProgramState {
    let state = radio.state.clone();
    let settings = handlers::get_settings(State(state.db), State(state.streamers), Path(radio.station.to_string())).await;
    settings.unwrap().0.state
}

async fn until_recording(radio: &Radio) {
    for _ in 0..500 {
        if state_of(radio).await == ProgramState::Recording {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the station is not recorded");
}

async fn files(radio: &Radio) -> Vec<ProgramFile> {
    let mut files = repository::list(&radio.state.db, radio.station, None, 10, 0).await.unwrap();
    files.reverse();
    files
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_started_station_is_recorded_from_the_switch_to_its_stop() {
    run_with_test_db(async |db| {
        let radio = Radio::new(&db.pool).await;
        let root = PathBuf::from(&radio.state.config.recordings_dir);
        radio.state.lifecycle.recordings_dir.set(root.clone()).unwrap();
        let on = ProgramSettings {
            enabled: true,
            ..ProgramSettings::default()
        };

        command(&radio, StationCommand::Start).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(state_of(&radio).await, ProgramState::Off);
        assert!(!root.exists(), "nobody turned it on");

        // Without a restart, and also through a pause.
        save(&radio, on.clone()).await;
        until_recording(&radio).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        command(&radio, StationCommand::Pause).await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(state_of(&radio).await, ProgramState::Recording);
        command(&radio, StationCommand::Stop).await;
        assert_eq!(state_of(&radio).await, ProgramState::Stopped);
        let stopped = files(&radio).await;
        // Two, should the test run over a full hour.
        assert!((1..=2).contains(&stopped.len()), "{stopped:?}");
        let mut seconds = 0.0;
        for file in &stopped {
            assert!(file.ended_at.is_some() && file.error.is_none() && file.bytes > 0, "{file:?}");
            seconds += duration_of(&root.join(&file.path)).0;
        }
        assert!(seconds > 1.9, "only {seconds} s were recorded");

        // The next start goes on by itself.
        command(&radio, StationCommand::Start).await;
        until_recording(&radio).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        save(&radio, ProgramSettings::default()).await;
        assert_eq!(state_of(&radio).await, ProgramState::Off);
        radio.shut_down().await;
        let all = files(&radio).await;
        assert!(all.len() > stopped.len(), "{all:?}");
        assert!(all.iter().all(|file| file.ended_at.is_some()), "{all:?}");
        std::fs::remove_dir_all(&root).unwrap();
    })
    .await;
}
