//! Whole imports of small archives, from the upload to the report.

use std::fs::File;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use chrono::{Days, Utc};
use flate2::write::GzEncoder;
use flate2::Compression;
use serde_json::json;
use sqlx::{PgPool, Postgres, Transaction};
use tempfile::TempDir;
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

use super::archive::DUMP;
use super::error::ImportError;
use super::models::{
    ArchiveInfo, ArchiveState, ImportStatus, MediaChoice, Notice, NoticeCode, Phase, PlaylistKind, Report, ReportState, Selection,
    StationSelection,
};
use super::service::{AzuracastService, FreeSpace};
use super::testsupport::config;
use crate::backups::{Lock, RESERVED_BYTES};
use crate::config::Config;
use crate::errors::AppError;
use crate::events::testsupport::{station, user};
use crate::test_db::run_with_test_db;
use crate::web::TlsService;

const MEDIA: &str = "var/azuracast/stations/radio_test/media";

/// One second of a square wave, 8 kHz mono. `period` is its pitch.
fn wav(period: usize) -> Vec<u8> {
    const RATE: usize = 8_000;
    let audio = (0..RATE).map(|index| if index % period < period / 2 { 8_000_i16 } else { -8_000 });
    let bytes = RATE as u32 * 2;
    let mut wav = b"RIFF".to_vec();
    wav.extend_from_slice(&(36 + bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend_from_slice(&(RATE as u32).to_le_bytes());
    wav.extend_from_slice(&bytes.to_le_bytes());
    wav.extend_from_slice(b"\x02\0\x10\0data");
    wav.extend_from_slice(&bytes.to_le_bytes());
    wav.extend(audio.flat_map(i16::to_le_bytes));
    wav
}

/// The files of a backup with one station: two songs, a playlist of them, a
/// jingle playlist, a DJ, a user and two entries of history.
fn files() -> Vec<(String, Vec<u8>)> {
    let yesterday = Utc::now().date_naive() - Days::new(1);
    let dump = include_str!("fixture.sql").replace("{yesterday}", &yesterday.to_string());
    vec![
        (format!("{MEDIA}/rock/one.wav"), wav(16)),
        (format!("{MEDIA}/rock/two.wav"), wav(20)),
        (format!("{MEDIA}/jingles/id.wav"), wav(24)),
        (DUMP.into(), dump.into_bytes()),
    ]
}

fn zip() -> Vec<u8> {
    zip_of(files())
}

fn zip_of(files: Vec<(String, Vec<u8>)>) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (path, content) in files {
        zip.start_file(path, SimpleFileOptions::default()).unwrap();
        zip.write_all(&content).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn tar_gz() -> Vec<u8> {
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (path, content) in files() {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        tar.append_data(&mut header, path, content.as_slice()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

/// Everything the archive has. Only the songs in the folder `rock` go to the
/// library; the jingle comes with its playlist.
fn everything() -> Selection {
    Selection {
        accounts: true,
        settings: true,
        stations: vec![StationSelection {
            id: 1,
            media: MediaChoice::Folders {
                folders: vec!["rock".into()],
            },
            playlists: vec![1, 2],
            settings: true,
            streamers: true,
            recordings: true,
            webhooks: true,
            history: true,
        }],
    }
}

/// Waits until `check` has a result.
async fn until<T>(mut check: impl AsyncFnMut() -> Option<T>) -> T {
    for _ in 0..1200 {
        if let Some(result) = check().await {
            return result;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("it did not happen within a minute");
}

/// Regular files at any depth.
fn files_below(dir: impl AsRef<Path>) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .map(|entry| entry.unwrap().path())
        .map(|path| if path.is_dir() { files_below(path) } else { 1 })
        .sum()
}

fn bytes_below(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .map(|entry| entry.unwrap().path())
        // A file may be gone by now.
        .map(|path| match path.symlink_metadata() {
            Ok(metadata) if metadata.is_dir() => bytes_below(&path),
            Ok(metadata) => metadata.len(),
            Err(_) => 0,
        })
        .sum()
}

/// Copies an archive by hand, `age` seconds ago.
fn put(path: &Path, content: &[u8], age: u64) {
    std::fs::write(path, content).unwrap();
    let file = File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
}

fn is_incomplete(report: &Report) -> bool {
    report.notices.iter().any(|notice| notice.code == NoticeCode::StatisticsIncomplete)
}

struct Site {
    db: PgPool,
    user: Uuid,
    config: Config,
    free_space: FreeSpace,
    service: Arc<AzuracastService>,
    _root: TempDir,
}

impl Site {
    async fn new(db: &PgPool) -> Self {
        Self::with_free_space(db, |_| Arc::new(|_: &Path| Ok(u64::MAX))).await
    }

    /// `free_space` gets the directory of everything.
    async fn with_free_space(db: &PgPool, free_space: impl FnOnce(&Path) -> FreeSpace) -> Self {
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        let free_space = free_space(root.path());
        Self {
            db: db.clone(),
            user: user(db, "admin", "admin").await,
            service: AzuracastService::with_free_space(&config, free_space.clone()),
            free_space,
            config,
            _root: root,
        }
    }

    /// With an archive that was read.
    async fn with_archive(db: &PgPool) -> Self {
        let site = Self::new(db).await;
        site.upload("backup.zip", &zip()).await.unwrap();
        assert_eq!(site.read("backup.zip").await.state, ArchiveState::Ready);
        site
    }

    /// What the next start of the server does.
    async fn restart(&mut self) {
        self.service = AzuracastService::with_free_space(&self.config, self.free_space.clone());
        self.service.recover(&self.db).await;
    }

    fn dir(&self) -> PathBuf {
        Path::new(&self.config.backup_dir).join("azuracast")
    }

    fn marker(&self) -> PathBuf {
        self.dir().join(".work/import.json")
    }

    async fn upload(&self, name: &str, content: &[u8]) -> Result<ArchiveInfo, ImportError> {
        let mut upload = self.service.receive(name, content.len() as u64).await?;
        upload.write(content).await?;
        self.service.accept(upload, name.into()).await
    }

    /// The folder for the jingles of a station, with one in it.
    fn jingles_of(&self, station: Uuid) -> PathBuf {
        let folder = Path::new(&self.config.jingles_dir).join(station.to_string());
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a.wav"), "x").unwrap();
        folder
    }

    /// What is on the disk when the server is killed around the commit: the
    /// report of success is written before it. Returns the id of the import.
    fn leave_import(&self, station: Uuid, transaction: Option<&str>) -> Uuid {
        let id = Uuid::new_v4();
        let marker = json!({
            "id": id, "file_name": "backup.zip", "started_at": Utc::now(), "station_ids": [station], "transaction": transaction,
        });
        std::fs::write(self.marker(), marker.to_string()).unwrap();
        let report = Report {
            id,
            file_name: "backup.zip".into(),
            state: ReportState::Completed,
            error: None,
            error_code: None,
            started_at: Utc::now(),
            finished_at: Utc::now(),
            counts: Default::default(),
            stations: Vec::new(),
            notices: Vec::new(),
        };
        let path = self.dir().join(".work/last-import.json");
        std::fs::write(path, serde_json::to_vec(&report).unwrap()).unwrap();
        id
    }

    /// Until the returned transaction ends, no commit of a new row in `table`
    /// comes to its end.
    async fn hold_commits(&self, table: &str) -> Transaction<'static, Postgres> {
        let trigger = format!(
            "CREATE FUNCTION hold() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN PERFORM pg_advisory_xact_lock(42); RETURN NULL; END $$; \
             CREATE CONSTRAINT TRIGGER hold AFTER INSERT ON {table} DEFERRABLE INITIALLY DEFERRED \
             FOR EACH ROW EXECUTE FUNCTION hold();"
        );
        sqlx::raw_sql(&trigger).execute(&self.db).await.unwrap();
        let mut holder = self.db.begin().await.unwrap();
        sqlx::query("SELECT pg_advisory_xact_lock(42)").execute(&mut *holder).await.unwrap();
        holder
    }

    /// Waits until nothing but the commit is left to do.
    async fn committing(&self) {
        until(async || {
            let marker = std::fs::read_to_string(self.marker()).ok()?;
            marker.contains("\"transaction\":\"").then_some(())
        })
        .await;
    }

    async fn status(&self) -> ImportStatus {
        self.service.status().await.unwrap()
    }

    async fn archive(&self, name: &str) -> Option<ArchiveInfo> {
        self.status().await.archives.into_iter().find(|archive| archive.file_name == name)
    }

    /// The archive once it was read.
    async fn read(&self, name: &str) -> ArchiveInfo {
        until(async || self.archive(name).await.filter(|archive| archive.state != ArchiveState::Reading)).await
    }

    async fn start(&self, name: &str, selection: Selection) -> Result<Uuid, AppError> {
        self.service
            .start(self.db.clone(), TlsService::new(), name.into(), selection, self.user)
            .await
    }

    async fn refusal(&self, name: &str, selection: Selection) -> &'static str {
        self.start(name, selection).await.unwrap_err().code()
    }

    async fn finished(&self, id: Uuid) -> Report {
        let report = until(async || {
            let status = self.status().await;
            status.last_import.filter(|_| status.running.is_none())
        })
        .await;
        assert_eq!(report.id, id);
        assert!(!self.marker().exists());
        report
    }

    async fn import(&self, name: &str, selection: Selection) -> Report {
        let id = self.start(name, selection).await.unwrap();
        self.finished(id).await
    }

    async fn count(&self, table: &str) -> i64 {
        sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(&self.db)
            .await
            .unwrap()
    }

    /// Nothing but songs is left of an import that did not succeed.
    async fn assert_only_songs(&self) {
        for table in ["stations", "playlists", "station_jingles", "station_streamers", "play_history"] {
            assert_eq!(self.count(table).await, 0, "{table}");
        }
        assert_eq!(self.count("users").await, 1);
        assert_eq!(files_below(&self.config.jingles_dir), 0);
    }
}

#[tokio::test]
async fn an_archive_becomes_a_stopped_station() {
    run_with_test_db(async |db| {
        let site = Site::new(db).await;
        let uploaded = site.upload("backup.zip", &zip()).await.unwrap();
        assert_eq!(uploaded.state, ArchiveState::Reading);
        assert_eq!(site.read("backup.zip").await.state, ArchiveState::Ready);
        let contents = site.service.contents("backup.zip".into()).await.unwrap();
        assert_eq!((contents.accounts, contents.roles, contents.stations.len()), (1, 1, 1));
        let radio = &contents.stations[0];
        assert_eq!(
            (radio.id, radio.name.as_str(), radio.short_name.as_str()),
            (1, "Radio Test", "radio_test")
        );
        assert_eq!((radio.media.songs, radio.media.files), (3, 3));
        assert_eq!((radio.mounts, radio.streamers, radio.history), (1, 1, 2));
        let kinds: Vec<_> = radio.playlists.iter().map(|playlist| (playlist.id, playlist.kind)).collect();
        assert_eq!(kinds, [(1, PlaylistKind::Songs), (2, PlaylistKind::Jingles)]);

        let report = site.import("backup.zip", everything()).await;
        assert_eq!((report.state, report.error.as_deref()), (ReportState::Completed, None));
        let counts = report.counts;
        assert_eq!((counts.songs, counts.known_songs, counts.jingles), (2, 0, 1), "{counts:?}");
        assert_eq!((counts.playlists, counts.mounts, counts.streamers), (1, 1, 1), "{counts:?}");
        assert_eq!((counts.accounts, counts.roles, counts.history), (1, 1, 2), "{counts:?}");
        assert_eq!(report.stations.len(), 1);
        assert_eq!(report.stations[0].name, "Radio Test");

        let station: (Uuid, String, bool, Uuid) = sqlx::query_as("SELECT id, name, is_started, created_by FROM stations")
            .fetch_one(&site.db)
            .await
            .unwrap();
        assert_eq!(station, (report.stations[0].id, "Radio Test".into(), false, site.user));
        let mounts: Vec<String> = sqlx::query_scalar("SELECT path FROM station_mounts")
            .fetch_all(&site.db)
            .await
            .unwrap();
        assert_eq!(mounts, ["/radio_test/radio.mp3"]);
        let playlists: Vec<(String, i64)> = sqlx::query_as(
            "SELECT p.name, COUNT(s.song_id) FROM playlists p LEFT JOIN playlist_songs s ON s.playlist_id = p.id GROUP BY p.id, p.name",
        )
        .fetch_all(&site.db)
        .await
        .unwrap();
        assert_eq!(playlists, [("Rock".to_owned(), 2)]);
        let jingles = Path::new(&site.config.jingles_dir).join(station.0.to_string());
        assert_eq!((site.count("station_jingles").await, files_below(jingles)), (1, 1));
        let people: Vec<String> = sqlx::query_scalar("SELECT username FROM station_streamers UNION SELECT username FROM users ORDER BY 1")
            .fetch_all(&site.db)
            .await
            .unwrap();
        assert_eq!(people, ["admin", "ania", "jan@example.com"]);
        assert_eq!((site.count("songs").await, site.count("play_history").await), (2, 2));
        let address: String = sqlx::query_scalar("SELECT public_url FROM web_settings")
            .fetch_one(&site.db)
            .await
            .unwrap();
        assert_eq!(address, "https://radio.example.com");
    })
    .await;
}

#[tokio::test]
async fn importing_again_adds_a_station_but_no_songs() {
    run_with_test_db(async |db| {
        let site = Site::with_archive(db).await;
        assert_eq!(site.import("backup.zip", everything()).await.state, ReportState::Completed);
        // The same content in the other format.
        site.upload("again.tar.gz", &tar_gz()).await.unwrap();
        assert_eq!(site.read("again.tar.gz").await.state, ArchiveState::Ready);
        for name in ["backup.zip", "again.tar.gz"] {
            let report = site.import(name, everything()).await;
            assert_eq!((report.state, report.error.as_deref()), (ReportState::Completed, None), "{name}");
            assert_eq!((report.counts.songs, report.counts.known_songs), (0, 2), "{name}");
            assert_ne!(report.stations[0].name, "Radio Test", "{name}");
        }
        assert_eq!((site.count("songs").await, site.count("stations").await), (2, 3));
        assert_eq!(files_below(&site.config.music_dir), 2);
    })
    .await;
}

#[tokio::test]
async fn a_failure_while_saving_leaves_nothing_but_songs() {
    run_with_test_db(async |db| {
        let mut site = Site::with_archive(db).await;
        // Accounts are saved after the stations, their program and the roles.
        for change in [
            "INSERT INTO roles (name) VALUES ('Editors')",
            "ALTER TABLE users ADD CONSTRAINT refused CHECK (username <> 'jan@example.com')",
        ] {
            sqlx::query(change).execute(&site.db).await.unwrap();
        }
        let report = site.import("backup.zip", everything()).await;
        assert_eq!(
            (report.state, report.error_code.as_deref()),
            (ReportState::Failed, Some("AZURACAST_FAILED"))
        );
        assert_eq!((report.counts.songs, report.counts.playlists), (2, 0));
        assert!(report.stations.is_empty());
        site.assert_only_songs().await;
        assert_eq!(site.count("songs").await, 2);
        // Nothing about the role, which does not exist.
        let about_songs = Notice {
            code: NoticeCode::ManualCuePoints,
            station: None,
            name: None,
            count: Some(1),
        };
        assert_eq!(report.notices, [about_songs]);

        // The report outlives the server, and the next attempt goes on from there.
        site.restart().await;
        assert_eq!(site.status().await.last_import.unwrap().id, report.id);
        sqlx::query("ALTER TABLE users DROP CONSTRAINT refused")
            .execute(&site.db)
            .await
            .unwrap();
        let report = site.import("backup.zip", everything()).await;
        assert_eq!(report.state, ReportState::Completed);
        assert_eq!((report.counts.songs, report.counts.known_songs), (0, 2));
        assert!(report.notices.iter().any(|notice| notice.code == NoticeCode::RoleRenamed));
    })
    .await;
}

#[tokio::test]
async fn a_failure_while_unpacking_tells_about_the_songs_that_stay() {
    run_with_test_db(async |db| {
        let site = Site::new(db).await;
        // The cover of the first song, which is no image.
        let mut files = files();
        files.insert(0, (format!("{MEDIA}/.albumart/{:024x}.jpg", 1), b"no image".to_vec()));
        site.upload("backup.zip", &zip_of(files)).await.unwrap();
        assert_eq!(site.read("backup.zip").await.state, ArchiveState::Ready);
        sqlx::query("ALTER TABLE songs ADD CONSTRAINT refused CHECK (file_path NOT LIKE '%two%')")
            .execute(&site.db)
            .await
            .unwrap();
        let report = site.import("backup.zip", everything()).await;
        assert_eq!((report.state, report.counts.songs), (ReportState::Failed, 1));
        site.assert_only_songs().await;
        // Cue points are known before any song is added, so they say nothing
        // about those that were.
        let covers = Notice {
            code: NoticeCode::CoversFailed,
            station: None,
            name: None,
            count: Some(1),
        };
        assert_eq!(report.notices, [covers]);
    })
    .await;
}

#[tokio::test]
async fn a_failure_of_the_stations_tells_about_the_songs_that_stay() {
    run_with_test_db(async |db| {
        let site = Site::with_archive(db).await;
        sqlx::query("ALTER TABLE station_streamers ADD CONSTRAINT refused CHECK (username <> 'ania')")
            .execute(&site.db)
            .await
            .unwrap();
        let report = site.import("backup.zip", everything()).await;
        assert_eq!((report.state, report.counts.songs), (ReportState::Failed, 2));
        site.assert_only_songs().await;
        let noted: Vec<_> = report.notices.iter().map(|notice| (notice.code, notice.count)).collect();
        assert_eq!(noted, [(NoticeCode::ManualCuePoints, Some(1))]);
    })
    .await;
}

#[tokio::test]
async fn one_import_at_a_time_which_can_be_cancelled() {
    run_with_test_db(async |db| {
        let site = Site::with_archive(db).await;
        // Nothing to cancel is no error.
        site.service.cancel();
        {
            let _backup = Lock::take(Path::new(&site.config.backup_dir)).unwrap();
            assert_eq!(site.refusal("backup.zip", everything()).await, "BACKUP_RUNNING");
            assert!(site.status().await.running.is_none());
        }

        // Holds the import up when it begins to save.
        let mut blocker = site.db.begin().await.unwrap();
        sqlx::query("LOCK TABLE stations IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *blocker)
            .await
            .unwrap();
        let id = site.start("backup.zip", everything()).await.unwrap();
        let running = until(async || site.status().await.running.filter(|running| running.phase == Phase::Saving)).await;
        assert_eq!(
            (running.id, running.file_name.as_str(), running.cancelling),
            (id, "backup.zip", false)
        );
        assert!(site.marker().exists());
        assert_eq!(site.refusal("backup.zip", everything()).await, "AZURACAST_RUNNING");
        let deleted = site.service.delete("backup.zip".into()).await;
        assert!(matches!(deleted, Err(ImportError::Running)), "{deleted:?}");
        assert!(Lock::take(Path::new(&site.config.backup_dir)).is_err());

        site.service.cancel();
        assert!(site.status().await.running.unwrap().cancelling);
        blocker.rollback().await.unwrap();
        let report = site.finished(id).await;
        assert_eq!(
            (report.state, report.error_code.as_deref()),
            (ReportState::Cancelled, Some("AZURACAST_CANCELLED"))
        );
        site.assert_only_songs().await;

        // The turn was given back.
        assert_eq!(site.import("backup.zip", everything()).await.state, ReportState::Completed);
    })
    .await;
}

#[tokio::test]
async fn an_import_the_server_died_in_is_tidied_up() {
    run_with_test_db(async |db| {
        let mut site = Site::with_archive(db).await;
        let (lost, saved) = (Uuid::new_v4(), station(db, "Kept", site.user).await);
        let (lost_folder, saved_folder) = (site.jingles_of(lost), site.jingles_of(saved));
        let half = site.dir().join(".0123.part");
        std::fs::write(&half, "half an upload").unwrap();
        let cover = site.dir().join(".work/covers/1");
        std::fs::create_dir_all(cover.parent().unwrap()).unwrap();
        std::fs::write(&cover, "a cover").unwrap();

        let id = site.leave_import(lost, None);
        // For both starts the report is the same.
        for _ in 0..2 {
            site.restart().await;
            let status = site.status().await;
            assert!(status.running.is_none());
            let report = status.last_import.unwrap();
            assert_eq!(
                (report.id, report.state, report.error_code.as_deref()),
                (id, ReportState::Failed, Some("AZURACAST_INTERRUPTED"))
            );
            assert!(!site.marker().exists() && !half.exists() && !cover.exists() && !lost_folder.exists());
        }

        // PostgreSQL does not know this transaction, but the station is there.
        let id = site.leave_import(saved, Some("9000000000000000000"));
        site.restart().await;
        let report = site.status().await.last_import.unwrap();
        assert_eq!((report.id, report.state), (id, ReportState::Completed));
        assert!(!site.marker().exists());
        assert_eq!(files_below(&saved_folder), 1);
    })
    .await;
}

#[tokio::test]
async fn whether_the_commit_happened_is_not_guessed_from_stations() {
    run_with_test_db(async |db| {
        let mut site = Site::with_archive(db).await;
        for is_committed in [false, true] {
            let mut tx = db.begin().await.unwrap();
            let transaction: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            if is_committed {
                tx.commit().await.unwrap();
            } else {
                tx.rollback().await.unwrap();
            }
            let id = site.leave_import(Uuid::new_v4(), Some(&transaction));
            site.restart().await;
            let report = site.status().await.last_import.unwrap();
            assert_eq!(
                (report.id, report.state == ReportState::Completed),
                (id, is_committed),
                "{report:?}"
            );
        }

        // An import of accounts, killed while PostgreSQL commits it.
        let holder = site.hold_commits("users").await;
        let accounts = Selection {
            settings: false,
            stations: Vec::new(),
            ..everything()
        };
        let id = site.start("backup.zip", accounts).await.unwrap();
        site.committing().await;
        let next = AzuracastService::new(&site.config);
        tokio::join!(next.recover(&site.db), async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            holder.rollback().await.unwrap();
        });
        let report = next.status().await.unwrap().last_import.unwrap();
        assert_eq!((report.id, report.state, report.counts.accounts), (id, ReportState::Completed, 1));
        assert_eq!(site.finished(id).await.state, ReportState::Completed);
    })
    .await;
}

#[tokio::test]
async fn an_unsettled_import_is_settled_before_the_next_one() {
    run_with_test_db(async |db| {
        let site = Site::with_archive(db).await;
        let lost = Uuid::new_v4();
        let folder = site.jingles_of(lost);
        site.leave_import(lost, None);
        let marker = std::fs::read(site.marker()).unwrap();
        // Now it cannot be found out which stations exist.
        sqlx::query("ALTER TABLE stations RENAME TO hidden")
            .execute(&site.db)
            .await
            .unwrap();
        assert_eq!(site.refusal("backup.zip", everything()).await, "AZURACAST_FAILED");
        assert_eq!(std::fs::read(site.marker()).unwrap(), marker);
        assert!(site.status().await.running.is_none() && folder.exists());

        sqlx::query("ALTER TABLE hidden RENAME TO stations")
            .execute(&site.db)
            .await
            .unwrap();
        assert_eq!(site.import("backup.zip", everything()).await.state, ReportState::Completed);
        assert!(!folder.exists());
    })
    .await;
}

#[tokio::test]
async fn the_stations_are_there_before_the_statistics() {
    run_with_test_db(async |db| {
        let site = Site::with_archive(db).await;
        // Songs that are added give their artists to the history, so it must
        // not be locked before.
        let holder = site.hold_commits("stations").await;
        let id = site.start("backup.zip", everything()).await.unwrap();
        site.committing().await;
        let mut blocker = site.db.begin().await.unwrap();
        sqlx::query("LOCK TABLE play_history IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *blocker)
            .await
            .unwrap();
        holder.rollback().await.unwrap();
        until(async || site.status().await.running.filter(|running| running.phase == Phase::Statistics)).await;
        assert_eq!((site.count("stations").await, site.count("playlists").await), (1, 1));
        // Nobody has to wait to delete a song or to sign in.
        for table in ["songs", "users"] {
            sqlx::query(&format!("SELECT id FROM {table} FOR UPDATE NOWAIT"))
                .execute(&site.db)
                .await
                .unwrap();
        }

        // What a start finds when the server is killed now.
        let next = AzuracastService::new(&site.config);
        next.recover(&site.db).await;
        let report = next.status().await.unwrap().last_import.unwrap();
        assert_eq!(
            (report.id, report.state, report.error.as_deref()),
            (id, ReportState::Completed, None)
        );
        assert_eq!((report.stations.len(), report.counts.playlists, report.counts.history), (1, 1, 0));
        assert!(is_incomplete(&report));

        blocker.rollback().await.unwrap();
        let report = site.finished(id).await;
        assert_eq!((report.state, report.counts.history), (ReportState::Completed, 2));
        assert!(!is_incomplete(&report));
    })
    .await;
}

#[tokio::test]
async fn cancelled_or_failed_statistics_keep_the_stations() {
    run_with_test_db(async |db| {
        let mut site = Site::with_archive(db).await;
        sqlx::query("ALTER TABLE play_history ADD CONSTRAINT refused CHECK (false) NOT VALID")
            .execute(&site.db)
            .await
            .unwrap();
        let report = site.import("backup.zip", everything()).await;
        assert_eq!((report.state, report.error.as_deref()), (ReportState::Completed, None));
        assert_eq!((report.stations.len(), report.counts.history), (1, 0));
        assert!(is_incomplete(&report));
        site.restart().await;
        assert!(is_incomplete(&site.status().await.last_import.unwrap()));
        sqlx::query("ALTER TABLE play_history DROP CONSTRAINT refused")
            .execute(&site.db)
            .await
            .unwrap();

        // Too late to undo the stations, but in time for the statistics.
        let holder = site.hold_commits("stations").await;
        let id = site.start("backup.zip", everything()).await.unwrap();
        site.committing().await;
        site.service.cancel();
        holder.rollback().await.unwrap();
        let report = site.finished(id).await;
        assert_eq!((report.state, report.error.as_deref()), (ReportState::Completed, None));
        assert!(is_incomplete(&report));
        assert_eq!((site.count("stations").await, site.count("play_history").await), (2, 0));
    })
    .await;
}

/// A disk with room for this much more than what is always kept free.
const ROOM: u64 = 20 * MIB;
const MIB: u64 = 1024 * 1024;

/// The space that is left on such a disk with nothing but `root`. `peak` gets
/// the most that was ever seen there.
fn small_disk(root: &Path, peak: &Arc<AtomicU64>) -> FreeSpace {
    let (root, peak) = (root.to_owned(), peak.clone());
    Arc::new(move |_: &Path| {
        let used = bytes_below(&root);
        peak.fetch_max(used, Ordering::Relaxed);
        Ok((RESERVED_BYTES + ROOM).saturating_sub(used))
    })
}

#[tokio::test]
async fn a_dump_that_does_not_fit_is_noticed_while_it_is_written() {
    run_with_test_db(async |db| {
        let peak = Arc::new(AtomicU64::new(0));
        let site = Site::with_free_space(db, |root| small_disk(root, &peak)).await;
        // A few kilobytes in the archive.
        let dump = vec![b' '; 64 * MIB as usize];
        let mut tar = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(dump.len() as u64);
        header.set_mode(0o644);
        tar.append_data(&mut header, DUMP, dump.as_slice()).unwrap();
        let archive = zstd::encode_all(tar.into_inner().unwrap().as_slice(), 1).unwrap();
        assert!((archive.len() as u64) < MIB);

        site.upload("large.tar.zst", &archive).await.unwrap();
        assert_eq!(site.read("large.tar.zst").await.error_code.as_deref(), Some("AZURACAST_NO_SPACE"));
        let peak = peak.load(Ordering::Relaxed);
        assert!(peak > ROOM && peak <= ROOM + 17 * MIB, "{peak}");
        assert!(bytes_below(&site.dir()) < MIB);
    })
    .await;
}

#[tokio::test]
async fn an_upload_of_unknown_size_leaves_room_for_others() {
    run_with_test_db(async |db| {
        let peak = Arc::new(AtomicU64::new(0));
        let site = Site::with_free_space(db, |root| small_disk(root, &peak)).await;
        let mut upload = site.service.receive("backup.zip", 0).await.unwrap();
        let chunk = vec![0; MIB as usize];
        let mut written = 0;
        let error = loop {
            assert!(written <= ROOM + 17 * MIB, "{written}");
            match upload.write(&chunk).await {
                Ok(()) => written += MIB,
                Err(error) => break error,
            }
        };
        assert!(matches!(error, ImportError::NoSpace { .. }), "{error:?}");
        drop(upload);
        assert_eq!(files_below(site.dir()), 0);
    })
    .await;
}

#[tokio::test]
async fn an_archive_that_brings_the_server_down_is_not_read_forever() {
    run_with_test_db(async |db| {
        let readings = Arc::new(AtomicU64::new(0));
        // The reading breaks off without a chance to note anything.
        let crash = |_: &Path| -> FreeSpace {
            let readings = readings.clone();
            Arc::new(move |_: &Path| -> Result<u64, ImportError> {
                readings.fetch_add(1, Ordering::SeqCst);
                panic!("this stands for a crash of the server");
            })
        };
        let mut site = Site::with_free_space(db, crash).await;
        site.status().await;
        put(&site.dir().join("copied.zip"), &zip(), 60);
        for expected in 1..=2 {
            assert_eq!(site.read("copied.zip").await.error_code.as_deref(), Some("AZURACAST_FAILED"));
            assert_eq!(readings.load(Ordering::SeqCst), expected);
            site.restart().await;
        }
        assert_eq!(site.read("copied.zip").await.error_code.as_deref(), Some("AZURACAST_INVALID"));
        assert_eq!(readings.load(Ordering::SeqCst), 2);
        // Another file with the same name gets its chance.
        put(&site.dir().join("copied.zip"), &zip(), 90);
        assert_eq!(site.read("copied.zip").await.error_code.as_deref(), Some("AZURACAST_FAILED"));
    })
    .await;
}

async fn reached(counter: &AtomicU64, number: u64) {
    until(async || (counter.load(Ordering::SeqCst) >= number).then_some(())).await;
}

#[tokio::test]
async fn an_archive_is_not_blamed_for_restarts() {
    run_with_test_db(async |db| {
        const HELD: u64 = 0;
        const KILLED: u64 = 1;
        const FREE: u64 = 2;
        let server = Arc::new(AtomicU64::new(HELD));
        let (begun, ended) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let hold = |_: &Path| -> FreeSpace {
            let (server, begun, ended) = (server.clone(), begun.clone(), ended.clone());
            Arc::new(move |_: &Path| {
                if server.load(Ordering::SeqCst) == FREE {
                    return Ok(u64::MAX);
                }
                begun.fetch_add(1, Ordering::SeqCst);
                while server.load(Ordering::SeqCst) == HELD {
                    std::thread::sleep(Duration::from_millis(5));
                }
                ended.fetch_add(1, Ordering::SeqCst);
                panic!("the process ended");
            })
        };
        let mut site = Site::with_free_space(db, hold).await;
        site.status().await;
        put(&site.dir().join("copied.zip"), &zip(), 60);
        for number in 1..=3 {
            server.store(HELD, Ordering::SeqCst);
            site.status().await;
            reached(&begun, number).await;
            site.service.stop_reading();
            server.store(KILLED, Ordering::SeqCst);
            reached(&ended, number).await;
            site.restart().await;
        }
        server.store(FREE, Ordering::SeqCst);
        assert_eq!(site.read("copied.zip").await.state, ArchiveState::Ready);
    })
    .await;
}

#[tokio::test]
async fn an_archive_is_read_once_and_again_when_it_changed() {
    run_with_test_db(async |db| {
        let mut site = Site::new(db).await;
        assert!(site.status().await.archives.is_empty());
        let path = site.dir().join("copied.zip");
        let copy = |content: &[u8], age: u64| put(&path, content, age);
        // It may still be on its way.
        copy(&zip()[..1000], 0);
        assert_eq!(site.archive("copied.zip").await.unwrap().state, ArchiveState::Reading);
        let contents = site.service.contents("copied.zip".into()).await;
        assert!(matches!(contents, Err(ImportError::NotReady)), "{contents:?}");
        assert_eq!(site.refusal("copied.zip", everything()).await, "AZURACAST_NOT_READY");

        copy(&zip(), 60);
        assert_eq!(site.read("copied.zip").await.state, ArchiveState::Ready);
        // Known at once, so it was not read again.
        site.restart().await;
        assert_eq!(site.archive("copied.zip").await.unwrap().state, ArchiveState::Ready);

        copy(b"no archive", 60);
        let unusable = site.read("copied.zip").await;
        assert_eq!(
            (unusable.state, unusable.error_code.as_deref()),
            (ArchiveState::Unusable, Some("AZURACAST_INVALID"))
        );
        let contents = site.service.contents("copied.zip".into()).await;
        assert!(matches!(contents, Err(ImportError::Invalid(_))), "{contents:?}");
        assert_eq!(site.refusal("copied.zip", everything()).await, "AZURACAST_INVALID");
        site.restart().await;
        assert_eq!(site.archive("copied.zip").await.unwrap().state, ArchiveState::Unusable);

        // What was read has passwords in it, and goes with the archive.
        let cache = site.dir().join(".work/copied.zip");
        assert!(cache.exists());
        std::fs::remove_file(&path).unwrap();
        assert!(site.status().await.archives.is_empty());
        assert!(!cache.exists());
        site.upload("backup.zip", &zip()).await.unwrap();
        site.read("backup.zip").await;
        assert!(site.dir().join(".work/backup.zip/dump.sql").exists());
        site.service.delete("backup.zip".into()).await.unwrap();
        assert_eq!(files_below(site.dir()), 0);
    })
    .await;
}

#[tokio::test]
async fn only_what_the_archive_has_can_be_chosen() {
    run_with_test_db(async |db| {
        let site = Site::with_archive(db).await;
        type Change = fn(&mut Selection);
        let changes: [(&str, Change); 7] = [
            ("nothing", |selection| {
                (selection.accounts, selection.settings) = (false, false);
                selection.stations.clear();
            }),
            ("an unknown station", |selection| selection.stations[0].id = 2),
            ("a station twice", |selection| {
                let again = selection.stations[0].clone();
                selection.stations.push(again);
            }),
            ("an unknown playlist", |selection| selection.stations[0].playlists.push(3)),
            ("a playlist twice", |selection| selection.stations[0].playlists.push(1)),
            ("an unknown folder", |selection| {
                selection.stations[0].media = MediaChoice::Folders {
                    folders: vec!["rock".into(), "pop".into()],
                };
            }),
            ("a folder in a folder", |selection| {
                selection.stations[0].media = MediaChoice::Folders {
                    folders: vec!["rock/one.wav".into()],
                };
            }),
        ];
        for (name, change) in changes {
            let mut selection = everything();
            change(&mut selection);
            assert_eq!(site.refusal("backup.zip", selection).await, "AZURACAST_SELECTION_INVALID", "{name}");
        }
        assert_eq!(site.refusal("missing.zip", everything()).await, "AZURACAST_NOT_FOUND");
        let status = site.status().await;
        assert!(status.running.is_none() && status.last_import.is_none());
    })
    .await;
}
