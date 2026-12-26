//! Alone in its process, because the subscriber is global.

use surcast_backend::config::Config;
use surcast_backend::logs::{self, Source};

#[test]
fn messages_of_the_program_end_up_in_its_log_without_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let config = Config::for_tests(dir.path().join("music").to_string_lossy());
    let logs = logs::init(&config);
    tracing::info!(target: "surcast_backend::test", "connected to postgres://surcast:hunter2@db/surcast");
    tracing::debug!(target: "surcast_backend::test", "too detailed");
    tracing::info!(target: "sqlx::query", "not ours");
    // sqlx asks this for every notice of the database.
    assert!(!log::log_enabled!(target: "sqlx::postgres::notice", log::Level::Info));
    tracing::info!(target: "surcast_backend::test", "after a question about something else");
    logs.flush();

    let (entries, _) = logs.follow(Source::App, Some(0));
    let messages: Vec<&str> = entries.iter().map(|entry| entry.message.as_str()).collect();
    assert_eq!(
        messages,
        ["connected to postgres://***@db/surcast", "after a question about something else"]
    );
    let files = std::fs::read_dir(&config.log_dir).unwrap();
    let text: String = files.map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap()).collect();
    assert_eq!(text.lines().count(), 2);
    assert!(!text.contains("hunter2"));
}
