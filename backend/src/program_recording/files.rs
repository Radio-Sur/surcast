//! The files of program recordings: names, limits, and repair after a crash.

use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::Path;

use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use super::models::ProgramFile;
use super::repository;
use crate::broadcast::format::AudioFormat;
use crate::errors::AppError;
use crate::live::recordings::{delete_file, recover_file, Recovered, INTERRUPTED};
use crate::live::repository::PARTIAL_SUFFIX;

/// Within the folder of a station, next to the shows of its DJs.
const FOLDER: &str = "program";
const NAME: &str = "%Y-%m-%d_%H-%M-%S";
/// Characters of a [`NAME`].
const NAME_LENGTH: usize = 19;

/// Path of a new file below the recordings directory, without the extension.
pub(super) fn base_name(station_id: Uuid, started_at: DateTime<Utc>) -> String {
    format!("{station_id}/{FOLDER}/{}", started_at.with_timezone(&Local).format(NAME))
}

/// The opposite of [`base_name`], for the name of a complete file.
fn parse_name(name: &str) -> Option<(DateTime<Utc>, AudioFormat)> {
    let (base, extension) = name.rsplit_once('.')?;
    let format = AudioFormat::ALL.into_iter().find(|format| format.extension() == extension)?;
    let started_at = NaiveDateTime::parse_from_str(base.get(..NAME_LENGTH)?, NAME).ok()?;
    Some((Local.from_local_datetime(&started_at).earliest()?.to_utc(), format))
}

/// Whether a path below the recordings directory belongs to this module
/// instead of to a DJ.
pub(crate) fn is_program_file(relative: &Path) -> bool {
    relative.iter().nth(1).is_some_and(|folder| folder == FOLDER)
}

pub(super) async fn delete(db: &PgPool, root: &Path, id: Uuid, path: &str) -> Result<(), AppError> {
    delete_file(root, path).await?;
    repository::forget(db, id).await
}

/// Deletes the oldest finished files of a station until it is within its
/// limits.
pub(super) async fn prune(db: &PgPool, root: &Path, station_id: Uuid) -> Result<(), AppError> {
    let settings = repository::load_settings(db, station_id).await?;
    for (id, path) in repository::find_surplus(db, station_id, settings.keep_days, settings.max_bytes()).await? {
        // Logged already; the others are still worth deleting.
        let _ = delete(db, root, id, &path).await;
    }
    Ok(())
}

/// Completes what a crash interrupted. Must run before a station starts.
pub(super) async fn recover(db: &PgPool, root: &Path) -> Result<(), AppError> {
    for mut file in repository::find_unfinished(db).await? {
        match recover_file(root, &file.path).await {
            Ok(Some(Recovered {
                path: Some(path),
                bytes,
                modified,
            })) => {
                tracing::info!(station_id = %file.station_id, path, "completed a program recording interrupted by a server stop");
                file.path = path;
                file.bytes = bytes;
                // The last write is the best guess of when it ended.
                file.ended_at = Some(file.ended_at.unwrap_or(modified).max(file.started_at));
                file.error.get_or_insert_with(|| INTERRUPTED.into());
                repository::save(db, &file).await?;
            }
            // Nothing had been written yet.
            Ok(_) => repository::forget(db, file.id).await?,
            Err(error) => tracing::warn!(path = file.path, %error, "failed to recover a program recording"),
        }
    }
    for station_id in repository::stations(db).await? {
        adopt(db, root, station_id).await?;
    }
    Ok(())
}

/// Lists files the database does not know: a restored backup has no list of
/// them, and without one they would never be deleted.
async fn adopt(db: &PgPool, root: &Path, station_id: Uuid) -> Result<(), AppError> {
    let folder = format!("{station_id}/{FOLDER}");
    let names = match file_names(&root.join(&folder)).await {
        Ok(names) => names,
        Err(error) => {
            tracing::warn!(folder, %error, "failed to look for program recordings");
            return Ok(());
        }
    };
    if names.is_empty() {
        return Ok(());
    }
    let known: HashSet<String> = repository::paths(db, station_id).await?.into_iter().collect();
    for name in names {
        let path = format!("{folder}/{name}");
        let Some((started_at, format)) = parse_name(name.strip_suffix(PARTIAL_SUFFIX).unwrap_or(&name)) else {
            continue;
        };
        if known.contains(&path) {
            continue;
        }
        match recover_file(root, &path).await {
            Ok(Some(Recovered {
                path: Some(path),
                bytes,
                modified,
            })) => {
                let file = ProgramFile {
                    id: Uuid::new_v4(),
                    station_id,
                    path,
                    format,
                    started_at,
                    ended_at: Some(modified.max(started_at)),
                    bytes,
                    missing_ms: 0,
                    error: None,
                };
                repository::save(db, &file).await?;
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(path, %error, "failed to recover a program recording"),
        }
    }
    Ok(())
}

async fn file_names(folder: &Path) -> std::io::Result<Vec<String>> {
    let mut entries = match tokio::fs::read_dir(folder).await {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut names = Vec::new();
    while let Some(entry) = entries.next_entry().await? {
        names.extend(entry.file_name().into_string());
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;

    use super::super::models::ProgramSettings;
    use super::*;
    use crate::broadcast::BLOCK_SAMPLES;
    use crate::events::testsupport::{station, user};
    use crate::live::recorder::Recorder;
    use crate::live::testsupport::{duration_of, tone};

    #[test]
    fn a_name_tells_when_the_file_began() {
        let started_at = Local.with_ymd_and_hms(2026, 1, 15, 15, 0, 0).earliest().unwrap().to_utc();
        let base = base_name(Uuid::nil(), started_at);
        let name = base.rsplit('/').next().unwrap();
        assert_eq!(name, "2026-01-15_15-00-00");
        assert_eq!(parse_name(&format!("{name}.mp3")), Some((started_at, AudioFormat::Mp3)));
        assert_eq!(parse_name(&format!("{name}-2.ogg")), Some((started_at, AudioFormat::Vorbis)));
        for other in ["notes.txt", "2026-01-15_15-00-00", "2026-13-15_15-00-00.mp3", "żżżżżżżżżżżżżż.mp3"] {
            assert_eq!(parse_name(other), None, "{other}");
        }
    }

    #[test]
    fn shows_are_not_program_files() {
        assert!(is_program_file(Path::new("b1/program/2026-01-15_15-00-00.mp3")));
        assert!(!is_program_file(Path::new("b1/2026-01-15_15-00-00_program.mp3")));
        assert!(!is_program_file(Path::new("program/show.mp3")));
    }

    struct Fixture {
        db: PgPool,
        station: Uuid,
        dir: tempfile::TempDir,
    }

    impl Fixture {
        async fn new(db: PgPool) -> Self {
            let owner = user(&db, "owner", "user").await;
            let station = station(&db, "Radio", owner).await;
            Self {
                db,
                station,
                dir: tempfile::tempdir().unwrap(),
            }
        }

        fn write(&self, name: &str) -> String {
            let path = format!("{}/{FOLDER}/{name}", self.station);
            let file = self.dir.path().join(&path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "audio").unwrap();
            path
        }

        /// A file of `bytes` that began so many hours ago and took one, unless
        /// it is still being written.
        async fn add(&self, name: &str, hours_ago: i64, bytes: i64, running: bool) {
            let started_at = Utc::now() - TimeDelta::hours(hours_ago);
            let file = ProgramFile {
                id: Uuid::new_v4(),
                station_id: self.station,
                path: self.write(name),
                format: AudioFormat::Mp3,
                started_at,
                ended_at: (!running).then(|| started_at + TimeDelta::hours(1)),
                bytes,
                missing_ms: 0,
                error: None,
            };
            repository::save(&self.db, &file).await.unwrap();
        }

        /// Names of the files that are left, which are the ones listed.
        async fn prune(&self, keep_days: i32, max_gb: i32) -> Vec<String> {
            let settings = ProgramSettings {
                keep_days,
                max_gb,
                ..ProgramSettings::default()
            };
            repository::save_settings(&self.db, self.station, &settings).await.unwrap();
            prune(&self.db, self.dir.path(), self.station).await.unwrap();
            self.names().await
        }

        async fn names(&self) -> Vec<String> {
            let folder = format!("{}/{FOLDER}", self.station);
            let mut left = file_names(&self.dir.path().join(&folder)).await.unwrap();
            left.sort();
            let mut listed = repository::paths(&self.db, self.station).await.unwrap();
            listed.sort();
            let paths: Vec<_> = left.iter().map(|name| format!("{folder}/{name}")).collect();
            assert_eq!(paths, listed);
            left
        }

        async fn files(&self) -> Vec<ProgramFile> {
            repository::list(&self.db, self.station, None, 100, 0).await.unwrap()
        }
    }

    const GIB: i64 = 1024 * 1024 * 1024;

    #[sqlx::test(migrations = "./migrations")]
    async fn both_limits_delete_the_oldest_finished_files_only(db: PgPool) {
        let fixture = Fixture::new(db).await;
        fixture.add("a", 100, GIB, false).await;
        // Hangs since long ago, but is still written to.
        fixture.add("b.part", 90, GIB, true).await;
        fixture.add("c", 60, GIB, false).await;
        fixture.add("d", 30, GIB, false).await;
        fixture.add("e.part", 1, GIB, true).await;

        assert_eq!(fixture.prune(0, 0).await, ["a", "b.part", "c", "d", "e.part"]);
        assert_eq!(fixture.prune(5, 5).await, ["a", "b.part", "c", "d", "e.part"]);
        // The first one ended 99 hours ago.
        assert_eq!(fixture.prune(4, 0).await, ["b.part", "c", "d", "e.part"]);
        assert_eq!(fixture.prune(0, 2).await, ["b.part", "d", "e.part"]);
        assert_eq!(fixture.prune(1, 0).await, ["b.part", "e.part"]);
        // A file larger than the limit is not cut short.
        assert_eq!(fixture.prune(1, 1).await, ["b.part", "e.part"]);
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn the_limits_of_one_station_do_not_touch_another(db: PgPool) {
        let fixture = Fixture::new(db).await;
        fixture.add("a", 100, GIB, false).await;
        let owner = user(&fixture.db, "second", "user").await;
        let other = station(&fixture.db, "Other", owner).await;
        prune(&fixture.db, fixture.dir.path(), other).await.unwrap();
        assert_eq!(fixture.names().await, ["a"]);
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn an_interrupted_file_is_completed_at_the_next_start(db: PgPool) {
        let fixture = Fixture::new(db).await;
        let root = fixture.dir.path();
        let started_at = Utc::now() - TimeDelta::seconds(5);
        let settings = ProgramSettings::default();
        let mut recorder = Recorder::create(root, &base_name(fixture.station, started_at), settings.spec())
            .await
            .unwrap();
        for _ in 0..150 {
            assert!(recorder.push(&tone(BLOCK_SAMPLES)));
        }
        let running = ProgramFile {
            id: Uuid::new_v4(),
            station_id: fixture.station,
            path: recorder.in_progress().path.unwrap(),
            format: settings.format,
            started_at,
            ended_at: None,
            bytes: 0,
            missing_ms: 0,
            error: None,
        };
        repository::save(&fixture.db, &running).await.unwrap();
        // As a crash leaves it: complete, but under its temporary name.
        let finished = recorder.finish().await.path.unwrap();
        std::fs::rename(root.join(&finished), root.join(&running.path)).unwrap();
        // The second one crashed before anything was written.
        let empty = ProgramFile {
            id: Uuid::new_v4(),
            path: fixture.write("2026-01-15_15-00-00.mp3.part"),
            ..running.clone()
        };
        std::fs::write(root.join(&empty.path), "").unwrap();
        repository::save(&fixture.db, &empty).await.unwrap();

        recover(&fixture.db, root).await.unwrap();
        let files = fixture.files().await;
        let [file] = &files[..] else { panic!("{files:?}") };
        assert_eq!((file.id, &file.path), (running.id, &finished));
        assert_eq!(file.error.as_deref(), Some(INTERRUPTED));
        assert_eq!(file.bytes as u64, std::fs::metadata(root.join(&finished)).unwrap().len());
        assert!(file.ended_at.unwrap() >= started_at);
        let (seconds, _) = duration_of(&root.join(&finished));
        assert!((2.9..3.2).contains(&seconds), "{seconds} s");

        // Another start finds nothing to do.
        recover(&fixture.db, root).await.unwrap();
        assert_eq!(&fixture.files().await, &files);
        assert_eq!(fixture.names().await.len(), 1);
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn files_without_an_entry_are_listed_again(db: PgPool) {
        let fixture = Fixture::new(db).await;
        fixture.write("2026-01-15_15-00-00.mp3");
        fixture.write("2026-01-15_16-00-00.flac.part");
        recover(&fixture.db, fixture.dir.path()).await.unwrap();
        assert_eq!(fixture.names().await, ["2026-01-15_15-00-00.mp3", "2026-01-15_16-00-00.flac"]);
        let files = fixture.files().await;
        assert_eq!(files[1].started_at, Local.with_ymd_and_hms(2026, 1, 15, 15, 0, 0).unwrap());
        assert_eq!((files[1].format, files[1].bytes), (AudioFormat::Mp3, 5));
        assert!(files.iter().all(|file| file.ended_at.is_some()));
    }
}
