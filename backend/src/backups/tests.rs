//! Whole backups and restores against real databases.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use sqlx::migrate::Migrator;
use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, Connection, Executor, PgConnection, PgPool};
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use super::archive::Includes;
use super::create::{create, Created};
use super::error::BackupError;
use super::models::{BackupSettings, Trigger};
use super::service::Lock;
use super::{database, repository, restore, restore_pending, BackupService};
use crate::config::Config;
use crate::db;
use crate::events::EventBus;
use crate::test_db::{connection_options, run_with_test_db};

const ADMIN: &str = "00000000-0000-0000-0000-0000000000a1";
const EVERYTHING: Includes = Includes {
    music: true,
    recordings: true,
};

struct Site {
    config: Config,
    options: PgConnectOptions,
    _root: tempfile::TempDir,
}

impl Site {
    /// A server with directories of its own on the database.
    fn new(database: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let options = connection_options().unwrap().database(database);
        let mut config = Config::for_tests(root.path().join("music").to_string_lossy());
        config.database_url = options.to_url_lossy().to_string();
        std::fs::create_dir_all(&config.backup_dir).unwrap();
        Self {
            config,
            options,
            _root: root,
        }
    }

    fn backups(&self) -> &Path {
        Path::new(&self.config.backup_dir)
    }

    async fn connect(&self) -> PgConnection {
        self.options.connect().await.unwrap()
    }

    async fn backup(&self, includes: Includes) -> Created {
        create(&self.options, &self.config, Trigger::Manual, includes, Arc::default())
            .await
            .unwrap()
    }

    /// Restores as the next start of the server does and returns the error
    /// the panel shows.
    async fn restore(&self, file_name: &str) -> Option<String> {
        restore::request(self.backups(), file_name).unwrap();
        restore_pending(&self.config).await;
        assert!(!self.backups().join(".restore.json").exists());
        for dir in [&self.config.music_dir, &self.config.jingles_dir, &self.config.recordings_dir] {
            assert!(!Path::new(dir).join(".surcast-restore").exists(), "{dir} was not tidied up");
        }
        let db = PgPool::connect_with(self.options.clone()).await.unwrap();
        // The normal start finds a consistent database.
        db::run_migrations(&db).await;
        restore::save_failure(&db, self.backups()).await.unwrap();
        let last = repository::last_run(&db, true).await.unwrap().unwrap();
        db.close().await;
        assert_eq!(last.file_name.as_deref(), Some(file_name));
        assert_eq!(last.state == "failed", last.error.is_some());
        last.error_code
    }

    /// Writes a changed copy of a backup. `change` sees the manifest and
    /// the entries.
    fn forge(&self, original: &str, name: &str, change: impl FnOnce(&mut Value, &mut BTreeMap<String, Vec<u8>>)) {
        let mut zip = ZipArchive::new(File::open(self.backups().join(original)).unwrap()).unwrap();
        let mut entries = BTreeMap::new();
        for index in 0..zip.len() {
            let mut entry = zip.by_index(index).unwrap();
            let mut content = Vec::new();
            entry.read_to_end(&mut content).unwrap();
            entries.insert(entry.name().to_owned(), content);
        }
        let mut manifest = serde_json::from_slice(&entries.remove("manifest.json").unwrap()).unwrap();
        change(&mut manifest, &mut entries);
        entries.insert("manifest.json".into(), manifest.to_string().into_bytes());
        let mut zip = ZipWriter::new(File::create(self.backups().join(name)).unwrap());
        for (name, content) in entries {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(&content).unwrap();
        }
        zip.finish().unwrap();
    }
}

/// Every row of every table that is part of a backup.
async fn snapshot(conn: &mut PgConnection) -> BTreeMap<String, Vec<Value>> {
    let mut rows = BTreeMap::new();
    for table in database::tables(conn).await.unwrap() {
        let query = format!(
            "SELECT to_jsonb(t) FROM {} t ORDER BY to_jsonb(t)::text",
            database::quote(&table.name)
        );
        rows.insert(table.name, sqlx::query_scalar(&query).fetch_all(&mut *conn).await.unwrap());
    }
    rows
}

fn put(path: PathBuf, content: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

async fn token_version(conn: &mut PgConnection, user: &str) -> i32 {
    sqlx::query_scalar("SELECT token_version FROM users WHERE id = $1::uuid")
        .bind(user)
        .fetch_one(conn)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_restore_brings_back_every_value_and_file() {
    run_with_test_db(async |db| {
        let site = Site::new(&db.db_name);
        db.pool.execute(include_str!("fixture.sql")).await.unwrap();
        db.pool.close().await;
        let (music, jingles) = (Path::new(&site.config.music_dir), Path::new(&site.config.jingles_dir));
        let presets = Path::new(&site.config.stereo_tool_dir).join("presets");
        put(music.join("Artist/Song.mp3"), "la la");
        put(music.join("Ż\\ó.mp3"), "");
        put(jingles.join("b1/ident.mp3"), "ding");
        put(presets.join("b1.sts"), "[Preset]");
        put(Path::new(&site.config.stereo_tool_dir).join("stereo_tool"), "program");
        put(Path::new(&site.config.recordings_dir).join("b1/show.mp3"), "talk");
        put(Path::new(&site.config.recordings_dir).join("b1/now.mp3.part"), "tal");
        put(Path::new(&site.config.recordings_dir).join("b1/program/2026-01-02_03-00-00.mp3"), "all day");

        let mut conn = site.connect().await;
        let before = snapshot(&mut conn).await;
        for (table, rows) in &before {
            assert!(!rows.is_empty(), "the fixture has no row for {table}");
        }
        let created = site.backup(EVERYTHING).await;
        // The archive comes from a server with other directories.
        site.forge(&created.file_name, "moved.zip", |manifest, entries| {
            assert_eq!(manifest["skipped_count"], 0);
            for table in [
                "tts_clips",
                "upload_jobs",
                "user_sessions",
                "station_streamer_sessions",
                "station_program_recordings",
            ] {
                assert!(!entries.contains_key(&format!("database/{table}")), "{table}");
            }
            let recordings: Vec<_> = entries.keys().filter(|name| name.starts_with("files/recordings/")).collect();
            assert_eq!(recordings, ["files/recordings/b1/show.mp3"], "whole programs are not included");
            manifest["directories"] = json!({"music": "/old/music", "jingles": "/old/jingles"});
        });

        // Everything changes: rows, passwords, files, the list of backups.
        conn.execute(
            "UPDATE users SET password_hash = 'new' WHERE username LIKE 'Za%'; \
             DELETE FROM user_sessions WHERE refresh_hash = 'r3'; \
             DELETE FROM stations; DELETE FROM songs; DELETE FROM tts_settings; \
             DELETE FROM api_keys WHERE name = 'revoked'; \
             UPDATE api_keys SET scopes = ARRAY['metadata:read'] WHERE name = 'all'; \
             UPDATE users SET display_name = 'changed'; \
             INSERT INTO play_history (station_id, kind, title) SELECT id, 'song', 'x' FROM stations; \
             SELECT setval('audit_log_id_seq', 900); \
             CREATE TABLE left_over (id INT); CREATE VIEW looks_at_it AS SELECT * FROM left_over; \
             CREATE SCHEMA demo_0123456789abcdef0123456789abcdef; \
             CREATE VIEW demo_0123456789abcdef0123456789abcdef.stations AS SELECT * FROM public.stations; \
             INSERT INTO users (id, username, password_hash) VALUES ('00000000-0000-0000-0000-0000000000a9', 'late', 'x'); \
             INSERT INTO stations (id, name, created_by) VALUES \
                 ('00000000-0000-0000-0000-0000000000b9', 'Late', '00000000-0000-0000-0000-0000000000a9'); \
             INSERT INTO audit_log (user_id, username, method, route, path, station_id, station_name, status) VALUES \
                 ('00000000-0000-0000-0000-0000000000a9', 'late', 'POST', '/', '/late', '00000000-0000-0000-0000-0000000000b9', 'Late', 200), \
                 ('00000000-0000-0000-0000-0000000000a1', 'admin', 'POST', '/', '/restore', NULL, NULL, 202); \
             DELETE FROM backup_runs; \
             INSERT INTO backup_runs (trigger, state, file_name, finished_at) VALUES ('schedule', 'completed', 'later.zip', NOW())",
        )
        .await
        .unwrap();
        conn.close().await.unwrap();
        std::fs::remove_dir_all(jingles).unwrap();
        std::fs::remove_dir_all(&presets).unwrap();
        put(music.join("Artist/Song.mp3"), "something else");
        put(music.join("New.mp3"), "stays");

        assert_eq!(site.restore("moved.zip").await, None);

        let mut conn = site.connect().await;
        let after = snapshot(&mut conn).await;
        assert_eq!(after.keys().collect::<Vec<_>>(), before.keys().collect::<Vec<_>>());
        let adjusted = [
            "users",
            "api_keys",
            "songs",
            "station_jingles",
            "tts_blocks",
            "demo_sandboxes",
            "backup_runs",
            "audit_log",
        ];
        for (table, rows) in &before {
            if !adjusted.contains(&table.as_str()) {
                assert_eq!(&after[table], rows, "{table}");
            }
        }

        // Paths follow the directories.
        let song: String = sqlx::query_scalar("SELECT file_path FROM songs WHERE title = '\\N'")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert_eq!(song, format!("{}/Second.mp3", site.config.music_dir));
        for (song, before) in after["songs"].iter().zip(&before["songs"]) {
            for column in ["artist", "artists", "artists_source"] {
                assert_eq!(song[column], before[column], "{column}");
            }
        }
        let jingle: String = sqlx::query_scalar("SELECT file_path FROM station_jingles")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(jingle).unwrap(), "ding");
        // Speech is made again.
        let block: (String, Option<String>, bool) = sqlx::query_as("SELECT status, text, clip_id IS NULL FROM tts_blocks")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert_eq!(block, ("pending".into(), None, true));
        // Sandboxes are built again.
        let sandboxes: (bool, i64) = sqlx::query_as(
            "SELECT seed ? 'schema_version', (SELECT COUNT(*) FROM pg_namespace WHERE nspname LIKE 'demo\\_%') FROM demo_sandboxes",
        )
        .fetch_one(&mut conn)
        .await
        .unwrap();
        assert_eq!(sandboxes, (false, 0));
        // Only the account that differs has to sign in again.
        assert_eq!(token_version(&mut conn, ADMIN).await, 0);
        assert_eq!(token_version(&mut conn, "00000000-0000-0000-0000-0000000000a2").await, 1);
        // Neither does a session come back that ended since the backup.
        let sessions: Vec<String> = sqlx::query_scalar("SELECT refresh_hash FROM user_sessions")
            .fetch_all(&mut conn)
            .await
            .unwrap();
        assert_eq!(sessions, ["r1"]);
        // Tokens do not get back what was taken from them.
        let tokens: Vec<(String, bool, Option<Vec<String>>)> =
            sqlx::query_as("SELECT name, is_active, scopes[1:1] FROM api_keys ORDER BY name")
                .fetch_all(&mut conn)
                .await
                .unwrap();
        let expected = [
            ("all", true, Some(vec!["metadata:read".to_owned()])),
            ("revoked", false, None),
            ("some", true, Some(vec!["station.view".to_owned()])),
        ];
        assert_eq!(tokens, expected.map(|(name, active, scopes)| (name.to_owned(), active, scopes)));
        // Backups made in the meantime are still known.
        let files: Vec<String> = sqlx::query_scalar("SELECT file_name FROM backup_runs WHERE trigger = 'schedule' ORDER BY 1")
            .fetch_all(&mut conn)
            .await
            .unwrap();
        assert_eq!(files, ["later.zip", "surcast-old.zip"]);

        // So is what was done in the meantime, once each and also when the
        // account and the station are not in the backup.
        type Entry = (i64, String, String, Option<Uuid>, Option<Uuid>, Option<String>);
        let log: Vec<Entry> = sqlx::query_as("SELECT id, path, username, user_id, station_id, station_name FROM audit_log ORDER BY id")
            .fetch_all(&mut conn)
            .await
            .unwrap();
        let entry = |id, path: &str, name: &str, user: Option<&str>, station: Option<&str>| {
            let user = user.map(|user| user.parse().unwrap());
            (id, path.to_owned(), name.to_owned(), user, None, station.map(str::to_owned))
        };
        assert_eq!(
            log,
            [
                entry(1, "/api/users/1", "admin", None, None),
                entry(2, "/late", "late", None, Some("Late")),
                entry(3, "/restore", "admin", Some(ADMIN), None),
            ]
        );
        let left: bool = sqlx::query_scalar("SELECT to_regnamespace('surcast_previous') IS NOT NULL")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert!(!left);

        // Sequences and foreign keys work as before.
        let id: i64 =
            sqlx::query_scalar("INSERT INTO play_history (station_id, kind, title) SELECT id, 'song', 'next' FROM stations RETURNING id")
                .fetch_one(&mut conn)
                .await
                .unwrap();
        assert_eq!(id, 26);
        conn.execute("DELETE FROM stations").await.unwrap();
        let orphans: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM play_history")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert_eq!(orphans, 0);
        conn.close().await.unwrap();

        // Files are back, with their times; new ones stay.
        assert_eq!(std::fs::read_to_string(music.join("Artist/Song.mp3")).unwrap(), "la la");
        assert!(music.join("Ż\\ó.mp3").exists());
        assert_eq!(std::fs::read_to_string(music.join("New.mp3")).unwrap(), "stays");
        assert_eq!(std::fs::read_to_string(presets.join("b1.sts")).unwrap(), "[Preset]");

        // The library scanner takes a file with another time for a changed one.
        let song = music.join("Artist/Song.mp3");
        let modified = UNIX_EPOCH + Duration::from_secs(1_767_225_600);
        File::options().write(true).open(&song).unwrap().set_modified(modified).unwrap();
        let again = site.backup(EVERYTHING).await;
        std::fs::remove_file(&song).unwrap();
        assert_eq!(site.restore(&again.file_name).await, None);
        assert_eq!(std::fs::metadata(&song).unwrap().modified().unwrap(), modified);
    })
    .await;
}

#[tokio::test]
async fn an_older_backup_is_brought_up_to_date() {
    run_with_test_db(async |db| {
        let site = Site::new(&db.db_name);
        db.pool.close().await;
        let mut conn = site.connect().await;
        // The database as version 3 left it: stations still had one address.
        const EMPTY: &str = "DROP SCHEMA public CASCADE; CREATE SCHEMA public";
        conn.execute(EMPTY).await.unwrap();
        let old = Migrator {
            migrations: db::MIGRATIONS.iter().filter(|migration| migration.version <= 3).cloned().collect(),
            ..Migrator::DEFAULT
        };
        old.run_direct(&mut conn).await.unwrap();
        conn.execute(
            "INSERT INTO users (username, password_hash, role) VALUES ('admin', 'x', 'admin'); \
             INSERT INTO stations (name, created_by, output_mount, is_started) SELECT 'Old', id, 'old.mp3', true FROM users; \
             INSERT INTO listener_stats (station_id, listeners) SELECT id, 5 FROM stations",
        )
        .await
        .unwrap();
        let created = site.backup(Includes::default()).await;
        db::MIGRATIONS.run_direct(&mut conn).await.unwrap();
        conn.execute(
            "DELETE FROM users; \
             INSERT INTO audit_log (username, method, route, path, status) VALUES ('admin', 'POST', '/', '/restore', 202)",
        )
        .await
        .unwrap();
        conn.close().await.unwrap();

        assert_eq!(site.restore(&created.file_name).await, None);

        let mut conn = site.connect().await;
        // Migration 4 moved the address, migration 7 added the default.
        let station: (String, String, bool, bool) = sqlx::query_as(
            "SELECT s.name, m.path, s.is_started, s.loudness_enabled FROM stations s JOIN station_mounts m ON m.station_id = s.id",
        )
        .fetch_one(&mut conn)
        .await
        .unwrap();
        assert_eq!(station, ("Old".into(), "/old.mp3".into(), true, true));
        let versions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations WHERE success")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert_eq!(versions, db::MIGRATIONS.iter().count() as i64);
        // Neither of the two databases needs to have an activity log.
        const LOGGED: &str = "SELECT path FROM audit_log";
        let logged: Vec<String> = sqlx::query_scalar(LOGGED).fetch_all(&mut conn).await.unwrap();
        assert_eq!(logged, ["/restore"]);
        let current = site.backup(Includes::default()).await;
        conn.execute(EMPTY).await.unwrap();
        old.run_direct(&mut conn).await.unwrap();
        conn.close().await.unwrap();
        assert_eq!(site.restore(&current.file_name).await, None);
        let mut conn = site.connect().await;
        let logged: Vec<String> = sqlx::query_scalar(LOGGED).fetch_all(&mut conn).await.unwrap();
        assert_eq!(logged, ["/restore"]);
        conn.close().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn unusable_archives_leave_everything_as_it_was() {
    run_with_test_db(async |db| {
        let site = Site::new(&db.db_name);
        db.pool.execute(include_str!("fixture.sql")).await.unwrap();
        db.pool.close().await;
        let song = Path::new(&site.config.music_dir).join("Song.mp3");
        put(song.clone(), "la la la la la la");
        let original = site.backup(EVERYTHING).await.file_name;
        put(song.clone(), "current");

        let mut conn = site.connect().await;
        conn.execute("UPDATE stations SET name = 'Current'").await.unwrap();
        let before = snapshot(&mut conn).await;
        conn.close().await.unwrap();

        let content = std::fs::read(site.backups().join(&original)).unwrap();
        std::fs::write(site.backups().join("truncated.zip"), &content[..content.len() / 2]).unwrap();
        std::fs::write(site.backups().join("text.zip"), "not a zip").unwrap();
        // Music is stored as it is, so this hits the checksum alone.
        let mut damaged = content.clone();
        let position = damaged.windows(17).position(|part| part == b"la la la la la la").unwrap();
        damaged[position] = b'L';
        std::fs::write(site.backups().join("damaged.zip"), damaged).unwrap();
        for (name, evil) in [
            ("up.zip", "files/music/../../escaped"),
            ("absolute.zip", "/tmp/escaped"),
            ("hidden.zip", "files/music/.surcast-restore/x"),
        ] {
            site.forge(&original, name, |_, entries| {
                entries.insert(evil.into(), b"evil".to_vec());
            });
        }
        site.forge(&original, "newer.zip", |manifest, _| {
            manifest["schema_version"] = json!(db::schema_version() + 1)
        });
        site.forge(&original, "format.zip", |manifest, _| {
            *manifest = json!({"format_version": 2, "other": 1})
        });
        site.forge(&original, "ancient.zip", |manifest, _| manifest["schema_version"] = json!(0));
        site.forge(&original, "missing.zip", |_, entries| drop(entries.remove("database/songs")));
        site.forge(&original, "injected.zip", |manifest, _| {
            manifest["tables"][0]["columns"][0] = json!("id\") FROM PROGRAM 'touch /tmp/escaped' --");
        });
        site.forge(&original, "rows.zip", |_, entries| {
            entries.get_mut("database/audit_log").unwrap().clear()
        });
        site.forge(&original, "orphans.zip", |manifest, entries| {
            entries.get_mut("database/songs").unwrap().clear();
            for table in manifest["tables"].as_array_mut().unwrap() {
                if table["name"] == "songs" {
                    table["rows"] = json!(0);
                }
            }
        });
        site.forge(&original, "garbage.zip", |_, entries| {
            *entries.get_mut("database/users").unwrap() = b"not\ta\trow\n".to_vec();
        });

        for (name, code) in [
            ("truncated.zip", "BACKUP_INVALID"),
            ("text.zip", "BACKUP_INVALID"),
            ("damaged.zip", "BACKUP_INVALID"),
            ("up.zip", "BACKUP_INVALID"),
            ("absolute.zip", "BACKUP_INVALID"),
            ("hidden.zip", "BACKUP_INVALID"),
            ("newer.zip", "BACKUP_TOO_NEW"),
            ("format.zip", "BACKUP_TOO_NEW"),
            ("ancient.zip", "BACKUP_INVALID"),
            ("missing.zip", "BACKUP_INVALID"),
            ("injected.zip", "BACKUP_INVALID"),
            ("rows.zip", "BACKUP_INVALID"),
            ("orphans.zip", "BACKUP_INVALID"),
            ("garbage.zip", "BACKUP_INVALID"),
            ("gone.zip", "BACKUP_NOT_FOUND"),
        ] {
            assert_eq!(site.restore(name).await.as_deref(), Some(code), "{name}");
            let mut conn = site.connect().await;
            conn.execute("DELETE FROM backup_runs WHERE trigger = 'restore'").await.unwrap();
            assert_eq!(snapshot(&mut conn).await, before, "{name} changed the database");
            conn.close().await.unwrap();
            assert_eq!(std::fs::read_to_string(&song).unwrap(), "current", "{name} changed a file");
        }
        assert!(!Path::new("/tmp/escaped").exists());
        assert!(!Path::new(&site.config.music_dir).parent().unwrap().join("escaped").exists());
    })
    .await;
}

#[tokio::test]
async fn a_restore_that_keeps_crashing_is_given_up() {
    run_with_test_db(async |db| {
        let site = Site::new(&db.db_name);
        db.pool.close().await;
        let marker = json!({"id": Uuid::new_v4(), "file_name": "any.zip", "attempts": 3});
        std::fs::write(site.backups().join(".restore.json"), marker.to_string()).unwrap();
        restore_pending(&site.config).await;
        assert!(!site.backups().join(".restore.json").exists());
        let failure = std::fs::read_to_string(site.backups().join(".restore-failed.json")).unwrap();
        assert!(failure.contains("BACKUP_INTERRUPTED"), "{failure}");
    })
    .await;
}

#[tokio::test]
async fn only_old_scheduled_backups_are_deleted() {
    run_with_test_db(async |db| {
        let site = Site::new(&db.db_name);
        let backups = BackupService::new(&site.config);
        let settings = BackupSettings {
            enabled: true,
            days: vec![],
            time: Default::default(),
            keep_count: 2,
            include_music: false,
            include_recordings: false,
        };
        repository::save_settings(&db.pool, &settings).await.unwrap();
        let make = async |trigger| {
            let before = names(&site);
            let task = backups
                .start(db.pool.clone(), EventBus::new(), trigger, Includes::default())
                .await
                .unwrap();
            task.await.unwrap();
            names(&site).into_iter().find(|name| !before.contains(name)).unwrap()
        };
        let manual = make(Trigger::Manual).await;
        let first = make(Trigger::Schedule).await;
        let second = make(Trigger::Schedule).await;
        assert_eq!(names(&site).len(), 3);
        let third = make(Trigger::Schedule).await;
        let mut kept = [manual.clone(), second.clone(), third.clone()];
        kept.sort();
        assert_eq!(names(&site), kept);

        // The same file, brought back by hand, is no longer a scheduled one.
        std::fs::copy(site.backups().join(&second), site.backups().join(&first)).unwrap();
        make(Trigger::Schedule).await;
        assert!(site.backups().join(&first).exists());
        assert!(site.backups().join(&manual).exists());
        assert!(!site.backups().join(&second).exists());
    })
    .await;
}

fn names(site: &Site) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(site.backups())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".zip"))
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn one_at_a_time_and_crashes_leave_nothing_behind() {
    run_with_test_db(async |db| {
        let site = Site::new(&db.db_name);
        let abandoned = site.backups().join(".0123.part");
        std::fs::write(&abandoned, "half").unwrap();
        File::options()
            .write(true)
            .open(&abandoned)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(60))
            .unwrap();
        sqlx::query("INSERT INTO backup_runs (trigger, started_at) VALUES ('schedule', NOW() - INTERVAL '1 minute')")
            .execute(&db.pool)
            .await
            .unwrap();
        let backups = BackupService::new(&site.config);
        let events = EventBus::new();
        let (_, mut published) = events.subscribe();

        let turn = Lock::take(site.backups()).unwrap();
        let start = async || {
            backups
                .start(db.pool.clone(), events.clone(), Trigger::Manual, Includes::default())
                .await
        };
        assert_eq!(start().await.unwrap_err().code(), "BACKUP_RUNNING");
        assert!(matches!(backups.request_restore("a.zip").await, Err(BackupError::NotFound)));
        drop(turn);

        super::spawn_schedule(db.pool.clone(), backups.clone(), events.clone());
        let event = tokio::time::timeout(Duration::from_secs(10), published.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.data.event_type(), "backup.failed");
        let last = repository::last_run(&db.pool, false).await.unwrap().unwrap();
        assert_eq!(last.error_code.as_deref(), Some("BACKUP_INTERRUPTED"));
        for _ in 0..100 {
            if !abandoned.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!abandoned.exists());

        start().await.unwrap().await.unwrap();
        let event = published.recv().await.unwrap();
        assert_eq!(event.data.event_type(), "backup.completed");
    })
    .await;
}

#[tokio::test]
async fn the_restart_waits_for_the_log_entry_of_its_request() {
    run_with_test_db(async |db| {
        let site = Site::new(&db.db_name);
        let backups = BackupService::new(&site.config);
        let log = async |status: i16| {
            sqlx::query("INSERT INTO audit_log (username, method, route, path, status) VALUES ('admin', 'POST', $1, '/', $2)")
                .bind(super::RESTORE_ROUTE)
                .bind(status)
                .execute(&db.pool)
                .await
                .unwrap();
        };
        // A refused request before it does not count.
        log(400).await;
        let mut waiting = std::pin::pin!(backups.wait_for_log_entry(&db.pool));
        assert!(tokio::time::timeout(Duration::from_millis(300), &mut waiting).await.is_err());
        log(202).await;
        tokio::time::timeout(Duration::from_secs(3), waiting).await.unwrap();
    })
    .await;
}
