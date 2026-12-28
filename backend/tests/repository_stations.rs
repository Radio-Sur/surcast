use sqlx::PgPool;
use surcast_backend::auth::models::Role;
use surcast_backend::auth::repository as auth_repo;
use surcast_backend::songs::repository as songs_repo;
use surcast_backend::songs::repository::InsertSongParams;
use surcast_backend::stations::repository;
use surcast_backend::stations::repository::{CreateStationParams, UpdateStationParams};
use uuid::Uuid;

async fn make_user(db: &PgPool) -> Uuid {
    let id = Uuid::new_v4();
    auth_repo::insert_user(db, id, &format!("user_{id}"), "hash", &Role::Admin)
        .await
        .unwrap();
    id
}

async fn make_song(db: &PgPool, user_id: Uuid) -> Uuid {
    let id = Uuid::new_v4();
    songs_repo::insert_song_record(
        db,
        &InsertSongParams {
            id,
            title: "Test Song".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            has_cover: false,
            file_path: "/tmp/test.mp3".into(),
            file_size: 1024,
            mime_type: "audio/mpeg".into(),
            duration: 180,
            uploaded_by: Some(user_id),
            ..InsertSongParams::default()
        },
    )
    .await
    .unwrap();
    id
}

#[sqlx::test(migrations = "./migrations")]
async fn songs_are_added_by_any_of_their_artists(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id: Uuid = sqlx::query_scalar("INSERT INTO stations (name, slug, created_by) VALUES ('Radio', 'radio', $1) RETURNING id")
        .bind(user_id)
        .fetch_one(&db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO songs (title, artist, artists, artists_source, album, file_path) VALUES
         ('Duet', 'Oliver Heldens / Hi-Lo', '{Oliver Heldens,Hi-Lo}', 'text', 'Club', 'duet.mp3'),
         ('Solo', 'Oliver Heldens', '{Oliver Heldens}', 'text', 'Club', 'solo.mp3'),
         ('Single', 'Hi-Lo', '{Hi-Lo}', 'text', 'Other', 'single.mp3'),
         ('Unsplit', 'Hi-Lo', '{}', 'pending', 'Club', 'unsplit.mp3')",
    )
    .execute(&db)
    .await
    .unwrap();

    let mut conn = db.acquire().await.unwrap();
    let added = repository::insert_station_songs_by_album(&mut conn, station_id, "Hi-Lo", "Club").await;
    assert_eq!(added.unwrap(), 2);
    let titles = async |conn: &mut sqlx::PgConnection| -> Vec<String> {
        let songs = repository::find_station_songs_joined(conn, station_id).await.unwrap();
        songs.into_iter().map(|song| song.title).collect()
    };
    assert_eq!(titles(&mut conn).await, ["Duet", "Unsplit"]);

    // Only what is not there yet.
    let added = repository::insert_station_songs_by_artist(&mut conn, station_id, "Hi-Lo").await;
    assert_eq!(added.unwrap(), 1);
    assert_eq!(titles(&mut conn).await, ["Duet", "Single", "Unsplit"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_insert_and_find_station(db: PgPool) {
    let user_id = make_user(&db).await;
    let id = Uuid::new_v4();

    repository::insert_station(
        &db,
        &CreateStationParams {
            id,
            name: "Test Station".into(),
            description: "A station".into(),
            slug: "test-station".into(),
            mount: format!("/{}", Uuid::new_v4()),
            prebuffer_bytes: 0,
            played_limit: 5,
            default_fade_ms: 2000,
            transition_mode: "crossfade".into(),
            autocue_fade_max_ms: 5000,
            created_by: user_id,
        },
    )
    .await
    .expect("insert failed");

    let station = repository::find_station_by_id(&db, id)
        .await
        .expect("find failed")
        .expect("not found");

    assert_eq!(station.name, "Test Station");
    assert_eq!(station.slug, "test-station");
}

#[sqlx::test(migrations = "./migrations")]
async fn test_new_station_persists_enabled_auto_dj_defaults(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = Uuid::new_v4();

    repository::insert_station(
        &db,
        &CreateStationParams {
            id: station_id,
            name: "AutoDJ Station".into(),
            description: "".into(),
            slug: "autodj-station".into(),
            mount: format!("/{}", Uuid::new_v4()),
            prebuffer_bytes: 0,
            played_limit: 5,
            default_fade_ms: 2000,
            transition_mode: "autocue".into(),
            autocue_fade_max_ms: 5000,
            created_by: user_id,
        },
    )
    .await
    .unwrap();

    let config: (bool, String, String, Option<Uuid>, bool, i32, i32) = sqlx::query_as(
        "SELECT enabled, mode, source_type, source_playlist_id, avoid_artist_repeat, min_song_gap, songs_ahead
         FROM station_auto_fill WHERE station_id = $1",
    )
    .bind(station_id)
    .fetch_one(&db)
    .await
    .expect("new station must persist its enabled AutoDJ configuration");

    assert_eq!(config, (true, "random".into(), "station_library".into(), None, false, 3, 4,));
}
#[ignore]
#[sqlx::test(migrations = "./migrations")]
async fn test_find_all_stations(db: PgPool) {
    let user_id = make_user(&db).await;

    repository::insert_station(
        &db,
        &CreateStationParams {
            id: Uuid::new_v4(),
            name: "Alpha".into(),
            description: "".into(),
            slug: "alpha".into(),
            mount: format!("/{}", Uuid::new_v4()),
            prebuffer_bytes: 0,
            played_limit: 5,
            default_fade_ms: 2000,
            transition_mode: "crossfade".into(),
            autocue_fade_max_ms: 5000,
            created_by: user_id,
        },
    )
    .await
    .unwrap();

    repository::insert_station(
        &db,
        &CreateStationParams {
            id: Uuid::new_v4(),
            name: "Beta".into(),
            description: "".into(),
            slug: "beta".into(),
            mount: format!("/{}", Uuid::new_v4()),
            prebuffer_bytes: 0,
            played_limit: 5,
            default_fade_ms: 2000,
            transition_mode: "crossfade".into(),
            autocue_fade_max_ms: 5000,
            created_by: user_id,
        },
    )
    .await
    .unwrap();

    let stations = repository::find_all_stations(&db).await.expect("find_all failed");
    assert!(stations.len() >= 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_update_station(db: PgPool) {
    let user_id = make_user(&db).await;
    let id = Uuid::new_v4();

    repository::insert_station(
        &db,
        &CreateStationParams {
            id,
            name: "Original".into(),
            description: "Original desc".into(),
            slug: "original".into(),
            mount: format!("/{}", Uuid::new_v4()),
            prebuffer_bytes: 0,
            played_limit: 5,
            default_fade_ms: 2000,
            transition_mode: "crossfade".into(),
            autocue_fade_max_ms: 5000,
            created_by: user_id,
        },
    )
    .await
    .unwrap();

    repository::update_station_fields(
        &db,
        &UpdateStationParams {
            id,
            name: "Updated".into(),
            description: "Updated desc".into(),
            slug: "updated".into(),
            prebuffer_bytes: 10,
            played_limit: 10,
            default_fade_ms: 3000,
            transition_mode: "crossfade".into(),
            autocue_fade_max_ms: 5000,
            loudness_enabled: false,
            loudness_target: -14.0,
        },
    )
    .await
    .expect("update failed");

    let station = repository::find_station_by_id(&db, id)
        .await
        .expect("find failed")
        .expect("not found");

    assert_eq!(station.name, "Updated");
    assert_eq!(station.slug, "updated");
    assert_eq!((station.loudness_enabled, station.loudness_target), (false, -14.0));
}

#[sqlx::test(migrations = "./migrations")]
async fn test_delete_station(db: PgPool) {
    let user_id = make_user(&db).await;
    let id = Uuid::new_v4();

    repository::insert_station(
        &db,
        &CreateStationParams {
            id,
            name: "Delete Me".into(),
            description: "".into(),
            slug: "delete-me".into(),
            mount: format!("/{}", Uuid::new_v4()),
            prebuffer_bytes: 0,
            played_limit: 5,
            default_fade_ms: 2000,
            transition_mode: "crossfade".into(),
            autocue_fade_max_ms: 5000,
            created_by: user_id,
        },
    )
    .await
    .unwrap();

    repository::delete_station(&db, id).await.expect("delete failed");

    let station = repository::find_station_by_id(&db, id).await.expect("find failed");
    assert!(station.is_none());
}
#[ignore]
#[sqlx::test(migrations = "./migrations")]
async fn test_verify_station_exists(db: PgPool) {
    let user_id = make_user(&db).await;
    let id = Uuid::new_v4();

    repository::insert_station(
        &db,
        &CreateStationParams {
            id,
            name: "Exists".into(),
            description: "".into(),
            slug: "exists".into(),
            mount: format!("/{}", Uuid::new_v4()),
            prebuffer_bytes: 0,
            played_limit: 5,
            default_fade_ms: 2000,
            transition_mode: "crossfade".into(),
            autocue_fade_max_ms: 5000,
            created_by: user_id,
        },
    )
    .await
    .unwrap();

    assert!(repository::verify_station_exists(&db, id).await.is_ok());
    assert!(repository::verify_station_exists(&db, Uuid::new_v4()).await.is_err());
}
#[ignore]
#[sqlx::test(migrations = "./migrations")]
async fn test_list_station_songs_empty(db: PgPool) {
    let mut conn = db.acquire().await.unwrap();
    let user_id = make_user(&db).await;
    let station_id = Uuid::new_v4();

    repository::insert_station(
        &db,
        &CreateStationParams {
            id: station_id,
            name: "Empty Library".into(),
            description: "".into(),
            slug: "empty-library".into(),
            mount: format!("/{}", Uuid::new_v4()),
            prebuffer_bytes: 0,
            played_limit: 5,
            default_fade_ms: 2000,
            transition_mode: "crossfade".into(),
            autocue_fade_max_ms: 5000,
            created_by: user_id,
        },
    )
    .await
    .unwrap();

    let songs = repository::find_station_songs_joined(&mut conn, station_id)
        .await
        .expect("list failed");
    assert!(songs.is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn test_insert_and_delete_station_song(db: PgPool) {
    let mut conn = db.acquire().await.unwrap();
    let user_id = make_user(&db).await;
    let station_id = Uuid::new_v4();

    repository::insert_station(
        &db,
        &CreateStationParams {
            id: station_id,
            name: "Song Station".into(),
            description: "".into(),
            slug: "song-station".into(),
            mount: format!("/{}", Uuid::new_v4()),
            prebuffer_bytes: 0,
            played_limit: 5,
            default_fade_ms: 2000,
            transition_mode: "crossfade".into(),
            autocue_fade_max_ms: 5000,
            created_by: user_id,
        },
    )
    .await
    .unwrap();

    let song_id = make_song(&db, user_id).await;

    repository::insert_station_song(&mut conn, station_id, song_id)
        .await
        .expect("insert station song failed");

    let songs = repository::find_station_songs_joined(&mut conn, station_id)
        .await
        .expect("list failed");
    assert_eq!(songs.len(), 1);

    repository::delete_station_song(&mut conn, station_id, song_id)
        .await
        .expect("delete station song failed");

    let songs = repository::find_station_songs_joined(&mut conn, station_id)
        .await
        .expect("list failed");
    assert!(songs.is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn test_resolve_station_id_from_slug(db: PgPool) {
    let user_id = make_user(&db).await;
    let id = Uuid::new_v4();

    repository::insert_station(
        &db,
        &CreateStationParams {
            id,
            name: "Slug Station".into(),
            description: "".into(),
            slug: "my-custom-slug".into(),
            mount: format!("/{}", Uuid::new_v4()),
            prebuffer_bytes: 0,
            played_limit: 5,
            default_fade_ms: 2000,
            transition_mode: "crossfade".into(),
            autocue_fade_max_ms: 5000,
            created_by: user_id,
        },
    )
    .await
    .unwrap();

    let resolved = repository::resolve_station_id_from_slug(&db, "my-custom-slug")
        .await
        .expect("resolve failed");
    assert_eq!(resolved, id);

    let err = repository::resolve_station_id_from_slug(&db, "nonexistent")
        .await
        .expect_err("should error");
    assert!(matches!(err, surcast_backend::errors::AppError::NotFound { .. }));
}

/// Upgrades a database of version 0002, the last one with one mount per
/// station.
#[sqlx::test(migrations = false)]
async fn stations_keep_their_address_when_mounts_are_introduced(db: PgPool) {
    use sqlx::migrate::Migrator;

    let old = Migrator {
        migrations: sqlx::migrate!("./migrations")
            .iter()
            .filter(|migration| migration.version <= 2)
            .cloned()
            .collect(),
        ..Migrator::DEFAULT
    };
    old.run(&db).await.unwrap();
    let user: Uuid = sqlx::query_scalar("INSERT INTO users (username, password_hash, role) VALUES ('admin', 'x', 'admin') RETURNING id")
        .fetch_one(&db)
        .await
        .unwrap();
    let stations = [
        ("Custom", Some("custom"), Some("ignored"), "/custom"),
        ("With extension", None, Some("rock.mp3"), "/rock.mp3"),
        ("Without extension", None, Some("pop"), "/pop.mp3"),
        ("Jazz FM", None, None, "/Jazz FM.mp3"),
        ("Empty values", Some(""), Some(""), "/Empty values.mp3"),
        ("Slashes", Some("//live//hq.mp3/"), None, "/live/hq.mp3"),
        ("First", None, Some("shared"), "/shared.mp3"),
        ("Second", Some("/shared.mp3"), None, "/shared-3.mp3"),
        ("Third", Some("shared.mp3"), None, "/shared-4.mp3"),
        // Newer than those that need a suffix, but the address is its own.
        ("Owner of a suffix", Some("shared-2.mp3"), None, "/shared-2.mp3"),
    ];
    for (age, (name, output_mount, stream_url, _)) in stations.iter().enumerate() {
        sqlx::query(
            "INSERT INTO stations (name, output_mount, stream_url, created_by, created_at)
             VALUES ($1, $2, $3, $4, '2026-01-01'::timestamptz + $5 * interval '1 day')",
        )
        .bind(name)
        .bind(output_mount)
        .bind(stream_url)
        .bind(user)
        .bind(age as i32)
        .execute(&db)
        .await
        .unwrap();
    }
    let nameless: Uuid = sqlx::query_scalar("INSERT INTO stations (name, output_mount, created_by) VALUES ('Slash', '/', $1) RETURNING id")
        .bind(user)
        .fetch_one(&db)
        .await
        .unwrap();
    // Sandboxes of demo accounts look at the stations through such views.
    sqlx::raw_sql("CREATE SCHEMA demo_old; CREATE VIEW demo_old.stations AS SELECT * FROM public.stations")
        .execute(&db)
        .await
        .unwrap();

    surcast_backend::db::run_migrations(&db).await;

    for (name, _, _, expected) in stations {
        let paths: Vec<String> =
            sqlx::query_scalar("SELECT m.path FROM station_mounts m JOIN stations s ON s.id = m.station_id WHERE s.name = $1")
                .bind(name)
                .fetch_all(&db)
                .await
                .unwrap();
        assert_eq!(paths, [expected], "{name}");
    }
    let station = repository::find_station_by_id(&db, nameless).await.unwrap().unwrap();
    assert_eq!(station.default_mount, Some(format!("/{nameless}.mp3")));
    let same_stream: bool =
        sqlx::query_scalar("SELECT bool_and(is_default AND enabled AND format = 'mp3' AND bitrate_kbps = 128) FROM station_mounts")
            .fetch_one(&db)
            .await
            .unwrap();
    assert!(same_stream);
}
