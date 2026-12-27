use chrono::{Datelike, NaiveDate, NaiveTime};
use sqlx::PgPool;
use std::time::Duration;
use surcast_backend::auth::models::Role;
use surcast_backend::auth::repository as auth_repo;
use surcast_backend::playlists::models::PlaylistMode;
use surcast_backend::playlists::repository as playlists_repo;
use surcast_backend::scheduling::holidays::HolidayRule;
use surcast_backend::scheduling::models::{
    AutoDjMode, DateLimits, EventInput, Recurrence, RecurrenceType, ScheduleInput, SlotProgram, SourceType, StationAutoFill,
};
use surcast_backend::scheduling::repository;
use surcast_backend::scheduling::service;
use surcast_backend::stations::repository as stations_repo;
use surcast_backend::stations::repository::CreateStationParams;
use uuid::Uuid;

async fn make_user(db: &PgPool) -> Uuid {
    let id = Uuid::new_v4();
    auth_repo::insert_user(db, id, &format!("user_{id}"), "hash", &Role::Admin)
        .await
        .unwrap();
    id
}

async fn make_station(db: &PgPool, user_id: Uuid) -> Uuid {
    let id = Uuid::new_v4();
    stations_repo::insert_station(
        db,
        &CreateStationParams {
            id,
            name: "Sched Station".into(),
            description: "".into(),
            slug: format!("sched-{id}"),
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
    id
}
async fn make_auto_dj_schedule(db: &PgPool, station_id: Uuid) {
    repository::insert_schedule(
        db,
        station_id,
        &ScheduleInput {
            day_of_week: chrono::Local::now().weekday().num_days_from_monday() as i16,
            start_time: NaiveTime::MIN,
            end_time: NaiveTime::from_hms_opt(23, 59, 59).unwrap(),
            program: SlotProgram {
                source_type: SourceType::StationLibrary,
                auto_dj_mode: Some(AutoDjMode::Sequential),
                auto_dj_avoid_repeat: Some(false),
                auto_dj_min_gap: Some(0),
                auto_dj_songs_ahead: Some(2),
                ..SlotProgram::default()
            },
            limits: DateLimits::default(),
        },
    )
    .await
    .unwrap();
}
#[ignore]
#[sqlx::test(migrations = "./migrations")]
async fn test_queue_cursor_expand_columns_persist_identity_and_format_marker(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = make_station(&db, user_id).await;
    let current = Uuid::new_v4();
    let consumed = vec![Uuid::new_v4(), Uuid::new_v4()];

    sqlx::query(
        "UPDATE stations SET current_queue_item_id = $1, consumed_queue_item_ids = $2, current_queue_cursor_format = 1 WHERE id = $3",
    )
    .bind(current)
    .bind(&consumed)
    .bind(station_id)
    .execute(&db)
    .await
    .unwrap();

    let row: (Option<Uuid>, Vec<Uuid>, i16) =
        sqlx::query_as("SELECT current_queue_item_id, consumed_queue_item_ids, current_queue_cursor_format FROM stations WHERE id = $1")
            .bind(station_id)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(row.0, Some(current));
    assert_eq!(row.1, consumed);
    assert_eq!(row.2, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_schedule_crud(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = make_station(&db, user_id).await;

    let schedule = repository::insert_schedule(
        &db,
        station_id,
        &ScheduleInput {
            day_of_week: 1,
            start_time: NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
            end_time: NaiveTime::from_hms_opt(17, 0, 0).unwrap(),
            program: SlotProgram {
                source_type: SourceType::StationLibrary,
                ..SlotProgram::default()
            },
            limits: DateLimits::default(),
        },
    )
    .await
    .expect("insert schedule failed");

    assert_eq!(schedule.day_of_week, 1);

    let found = repository::find_schedule_by_id(&db, schedule.id)
        .await
        .expect("find failed")
        .expect("not found");
    assert_eq!(found.id, schedule.id);

    let schedules = repository::find_schedules_for_station(&db, station_id).await.expect("list failed");
    assert!(!schedules.is_empty());

    let limits = DateLimits {
        holiday_rule: HolidayRule::Skip,
        excluded_dates: vec![NaiveDate::from_ymd_opt(2028, 2, 29).unwrap()],
    };
    let updated = repository::update_schedule(
        &db,
        schedule.id,
        &ScheduleInput {
            day_of_week: 2,
            start_time: NaiveTime::from_hms_opt(10, 0, 0).unwrap(),
            end_time: NaiveTime::from_hms_opt(18, 0, 0).unwrap(),
            program: SlotProgram {
                auto_dj_mode: Some(AutoDjMode::Sequential),
                auto_dj_avoid_repeat: Some(true),
                auto_dj_min_gap: Some(3),
                auto_dj_songs_ahead: Some(5),
                ..SlotProgram::default()
            },
            limits: limits.clone(),
        },
    )
    .await
    .expect("update failed");

    assert_eq!(updated.day_of_week, 2);
    assert_eq!(updated.limits, limits);
    assert_eq!(updated.program.auto_dj_mode, Some(AutoDjMode::Sequential));

    let deleted = repository::delete_schedule(&db, schedule.id).await.expect("delete failed");
    assert_eq!(deleted, 1);

    let not_found = repository::find_schedule_by_id(&db, schedule.id).await.expect("find failed");
    assert!(not_found.is_none());
}

fn recurring(recurrence_type: RecurrenceType) -> Recurrence {
    Recurrence {
        recurrence_type,
        recurrence_interval: None,
        recurrence_days: None,
        recurrence_end_date: None,
        recurrence_count: None,
    }
}

#[ignore]
#[sqlx::test(migrations = "./migrations")]
async fn test_event_crud_with_recurrence(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = make_station(&db, user_id).await;

    let event = repository::insert_event(
        &db,
        station_id,
        &EventInput {
            title: Some("Test Event".into()),
            start_date: NaiveDate::from_ymd_opt(2025, 1, 15).unwrap(),
            start_time: NaiveTime::from_hms_opt(14, 0, 0).unwrap(),
            end_time: NaiveTime::from_hms_opt(16, 0, 0).unwrap(),
            program: SlotProgram::default(),
            recurrence: recurring(RecurrenceType::Weekly),
            limits: DateLimits::default(),
        },
    )
    .await
    .expect("insert event failed");

    assert_eq!(event.title, Some("Test Event".into()));
    assert_eq!(event.recurrence.recurrence_type, RecurrenceType::Weekly);

    let found = repository::find_event_by_id(&db, event.id)
        .await
        .expect("find failed")
        .expect("not found");
    assert_eq!(found.id, event.id);

    let events = repository::find_events_for_station(&db, station_id).await.expect("list failed");
    assert!(!events.is_empty());

    let updated = repository::update_event(
        &db,
        event.id,
        &EventInput {
            title: Some("Updated Event".into()),
            start_date: NaiveDate::from_ymd_opt(2025, 2, 1).unwrap(),
            start_time: NaiveTime::from_hms_opt(10, 0, 0).unwrap(),
            end_time: NaiveTime::from_hms_opt(12, 0, 0).unwrap(),
            program: SlotProgram {
                source_type: SourceType::GlobalLibrary,
                auto_dj_mode: Some(AutoDjMode::Random),
                ..SlotProgram::default()
            },
            recurrence: recurring(RecurrenceType::Daily),
            limits: DateLimits::default(),
        },
    )
    .await
    .expect("update failed");

    assert_eq!(updated.title, Some("Updated Event".into()));
    assert_eq!(updated.recurrence.recurrence_type, RecurrenceType::Daily);

    let deleted = repository::delete_event(&db, event.id).await.expect("delete failed");
    assert_eq!(deleted, 1);

    let not_found = repository::find_event_by_id(&db, event.id).await.expect("find failed");
    assert!(not_found.is_none());
}

#[sqlx::test(migrations = "./migrations")]
async fn test_auto_fill_config_upsert_and_find(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = make_station(&db, user_id).await;

    let config = repository::find_auto_fill_config(&db, station_id)
        .await
        .expect("find config failed")
        .expect("new station must have default AutoDJ configuration");
    assert!(config.enabled);
    assert_eq!(config.mode, AutoDjMode::Random);
    assert_eq!(config.source_type, SourceType::StationLibrary);
    assert!(config.source_playlist_id.is_none());
    assert!(!config.avoid_artist_repeat);
    assert_eq!(config.min_song_gap, 3);
    assert_eq!(config.songs_ahead, 4);

    repository::upsert_auto_fill_config(
        &db,
        station_id,
        &StationAutoFill {
            avoid_artist_repeat: true,
            songs_ahead: 10,
            ..StationAutoFill::default()
        },
    )
    .await
    .expect("upsert failed");

    let config = repository::find_auto_fill_config(&db, station_id)
        .await
        .expect("find config failed")
        .expect("not found");
    assert!(config.enabled);
    assert_eq!(config.mode, AutoDjMode::Random);

    repository::upsert_auto_fill_config(
        &db,
        station_id,
        &StationAutoFill {
            enabled: false,
            mode: AutoDjMode::Sequential,
            source_type: SourceType::Playlist,
            ..StationAutoFill::default()
        },
    )
    .await
    .expect("second upsert failed");

    let config = repository::find_auto_fill_config(&db, station_id)
        .await
        .expect("find config failed")
        .expect("not found");
    assert!(!config.enabled);
    assert_eq!(config.mode, AutoDjMode::Sequential);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_auto_fill_playlists_add_update_delete(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = make_station(&db, user_id).await;
    let playlist_id = Uuid::new_v4();
    playlists_repo::insert_playlist(
        &db,
        playlist_id,
        "Auto-Fill Playlist",
        "desc",
        "auto-fill-playlist",
        user_id,
        PlaylistMode::Standard,
    )
    .await
    .unwrap();

    let pl = repository::insert_auto_fill_playlist(&db, station_id, playlist_id, 10)
        .await
        .expect("insert auto-fill playlist failed");
    assert_eq!(pl.weight, 10);

    let playlists = repository::find_auto_fill_playlists(&db, station_id)
        .await
        .expect("find auto-fill playlists failed");
    assert_eq!(playlists.len(), 1);

    let updated = repository::update_auto_fill_playlist_weight(&db, pl.id, 20)
        .await
        .expect("update weight failed")
        .expect("not found");
    assert_eq!(updated.weight, 20);

    let deleted = repository::delete_auto_fill_playlist(&db, pl.id).await.expect("delete failed");
    assert_eq!(deleted, 1);

    let playlists = repository::find_auto_fill_playlists(&db, station_id)
        .await
        .expect("find auto-fill playlists failed");
    assert!(playlists.is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn test_new_station_default_auto_dj_fills_queue_without_schedule(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = make_station(&db, user_id).await;
    let song_id = Uuid::new_v4();

    sqlx::query(
        "INSERT INTO songs (id, title, file_path, uploaded_by)
         VALUES ($1, 'Default AutoDJ Song', '/tmp/default-autodj-song.mp3', $2)",
    )
    .bind(song_id)
    .bind(user_id)
    .execute(&db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO station_songs (station_id, song_id, position) VALUES ($1, $2, 0)")
        .bind(station_id)
        .bind(song_id)
        .execute(&db)
        .await
        .unwrap();

    service::fill_queue_from_schedule(&db, station_id, "/tmp").await.unwrap();

    let queued: Vec<(Uuid, bool)> = sqlx::query_as("SELECT song_id, is_auto_dj FROM station_queue WHERE station_id = $1")
        .bind(station_id)
        .fetch_all(&db)
        .await
        .unwrap();
    assert!(queued
        .iter()
        .any(|(queued_song_id, is_auto_dj)| *queued_song_id == song_id && *is_auto_dj));
}

#[sqlx::test(migrations = "./migrations")]
async fn test_auto_fill_excludes_durable_current_and_upcoming_songs(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = make_station(&db, user_id).await;
    let songs = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    for (position, song_id) in songs.into_iter().enumerate() {
        sqlx::query(
            "INSERT INTO songs (id, title, file_path, uploaded_by)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(song_id)
        .bind(format!("song-{position}"))
        .bind(format!("/tmp/song-{position}.mp3"))
        .bind(user_id)
        .execute(&db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO station_songs (station_id, song_id, position) VALUES ($1, $2, $3)")
            .bind(station_id)
            .bind(song_id)
            .bind(position as i32)
            .execute(&db)
            .await
            .unwrap();
    }

    let current_queue_item_id = Uuid::new_v4();
    sqlx::query("INSERT INTO station_queue (id, station_id, song_id, position) VALUES ($1, $2, $3, 0), ($4, $2, $5, 1)")
        .bind(current_queue_item_id)
        .bind(station_id)
        .bind(songs[0])
        .bind(Uuid::new_v4())
        .bind(songs[1])
        .execute(&db)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE stations
         SET current_queue_item_id = $1, consumed_queue_item_ids = ARRAY[]::uuid[], current_queue_cursor_format = 1
         WHERE id = $2",
    )
    .bind(current_queue_item_id)
    .bind(station_id)
    .execute(&db)
    .await
    .unwrap();

    make_auto_dj_schedule(&db, station_id).await;

    service::fill_queue_from_schedule(&db, station_id, "/tmp").await.unwrap();

    let queued_song_ids: Vec<Uuid> = sqlx::query_scalar("SELECT song_id FROM station_queue WHERE station_id = $1 ORDER BY position")
        .bind(station_id)
        .fetch_all(&db)
        .await
        .unwrap();
    assert_eq!(queued_song_ids, vec![songs[0], songs[1], songs[2]]);
}

#[sqlx::test(migrations = "./migrations")]
async fn concurrent_auto_dj_refills_do_not_overfill_queue(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = make_station(&db, user_id).await;
    for position in 0..8 {
        let song_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO songs (id, title, artist, file_path, uploaded_by)
             VALUES ($1, $2, 'test', $3, $4)",
        )
        .bind(song_id)
        .bind(format!("song-{position}"))
        .bind(format!("/tmp/song-{position}.mp3"))
        .bind(user_id)
        .execute(&db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO station_songs (station_id, song_id, position) VALUES ($1, $2, $3)")
            .bind(station_id)
            .bind(song_id)
            .bind(position)
            .execute(&db)
            .await
            .unwrap();
    }

    make_auto_dj_schedule(&db, station_id).await;

    let (first, second) = tokio::join!(
        service::fill_queue_from_schedule(&db, station_id, "/tmp"),
        service::fill_queue_from_schedule(&db, station_id, "/tmp"),
    );
    first.unwrap();
    second.unwrap();

    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM station_queue WHERE station_id = $1")
        .bind(station_id)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(rows, 3, "one current row plus songs_ahead=2");
}

#[sqlx::test(migrations = "./migrations")]
async fn cancelled_auto_dj_refill_releases_the_station_lock(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = make_station(&db, user_id).await;
    make_auto_dj_schedule(&db, station_id).await;

    let mut table_lock = db.begin().await.unwrap();
    sqlx::query("LOCK TABLE station_queue IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *table_lock)
        .await
        .unwrap();

    let fill_db = db.clone();
    let fill = tokio::spawn(async move { service::fill_queue_from_schedule(&fill_db, station_id, "/tmp").await });

    let mut probe = db.acquire().await.unwrap();
    let mut held = false;
    for _ in 0..100 {
        let acquired: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtextextended($1, 0))")
            .bind(station_id.to_string())
            .fetch_one(&mut *probe)
            .await
            .unwrap();
        if acquired {
            sqlx::query("SELECT pg_advisory_unlock(hashtextextended($1, 0))")
                .bind(station_id.to_string())
                .execute(&mut *probe)
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(10)).await;
        } else {
            held = true;
            break;
        }
    }
    assert!(held, "the refill never acquired the station lock");

    fill.abort();
    let _ = fill.await;
    table_lock.rollback().await.unwrap();

    tokio::time::timeout(Duration::from_secs(2), service::fill_queue_from_schedule(&db, station_id, "/tmp"))
        .await
        .expect("cancelled refill left the station lock held")
        .unwrap();
}

/// Inserts songs titled `<name>-1`, `<name>-2`, ...
async fn make_songs(db: &PgPool, user_id: Uuid, name: &str, count: usize) -> Vec<Uuid> {
    sqlx::query_scalar(
        "INSERT INTO songs (title, file_path, uploaded_by)
         SELECT $1 || '-' || n, '/tmp/' || $1 || '-' || n || '.mp3', $2 FROM generate_series(1, $3) n
         RETURNING id",
    )
    .bind(name)
    .bind(user_id)
    .bind(count as i32)
    .fetch_all(db)
    .await
    .unwrap()
}

async fn make_playlist(db: &PgPool, user_id: Uuid, name: &str, songs: usize, mode: PlaylistMode) -> Uuid {
    let id = Uuid::new_v4();
    playlists_repo::insert_playlist(db, id, name, "", name, user_id, mode)
        .await
        .unwrap();
    let song_ids = make_songs(db, user_id, name, songs).await;
    let mut conn = db.acquire().await.unwrap();
    for (position, song_id) in song_ids.into_iter().enumerate() {
        playlists_repo::insert_playlist_song(&mut conn, id, song_id, position as i32)
            .await
            .unwrap();
    }
    id
}

async fn add_library_songs(db: &PgPool, user_id: Uuid, station_id: Uuid, count: usize) {
    for song_id in make_songs(db, user_id, "library", count).await {
        sqlx::query("INSERT INTO station_songs (station_id, song_id) VALUES ($1, $2)")
            .bind(station_id)
            .bind(song_id)
            .execute(db)
            .await
            .unwrap();
    }
}

async fn schedule_now(
    db: &PgPool,
    station_id: Uuid,
    source_type: SourceType,
    playlist_id: Option<Uuid>,
    mode: Option<AutoDjMode>,
    songs_ahead: i32,
) {
    repository::insert_schedule(
        db,
        station_id,
        &ScheduleInput {
            day_of_week: chrono::Local::now().weekday().num_days_from_monday() as i16,
            start_time: NaiveTime::MIN,
            end_time: NaiveTime::from_hms_opt(23, 59, 59).unwrap(),
            program: SlotProgram {
                source_type,
                playlist_id,
                auto_dj_mode: mode,
                auto_dj_avoid_repeat: Some(true),
                auto_dj_min_gap: Some(3),
                auto_dj_songs_ahead: Some(songs_ahead),
                ..SlotProgram::default()
            },
            limits: DateLimits::default(),
        },
    )
    .await
    .unwrap();
}

async fn set_auto_dj(db: &PgPool, station_id: Uuid, source_type: SourceType, playlist_id: Option<Uuid>, songs_ahead: i32) {
    repository::upsert_auto_fill_config(
        db,
        station_id,
        &StationAutoFill {
            mode: AutoDjMode::Reverse,
            source_type,
            source_playlist_id: playlist_id,
            avoid_artist_repeat: true,
            songs_ahead,
            ..StationAutoFill::default()
        },
    )
    .await
    .unwrap();
}

/// Title, playlist run edges and origin of a song that went on air.
type Played = (String, bool, bool, Option<Uuid>);

/// Plays `count` songs the way the streamer does: refill, play, trim the row.
async fn play(db: &PgPool, station_id: Uuid, count: usize) -> Vec<Played> {
    let mut played = Vec::new();
    for _ in 0..count {
        service::fill_queue_from_schedule(db, station_id, "/tmp").await.unwrap();
        let song: Played = sqlx::query_as(
            "SELECT s.title, sq.playlist_first, sq.playlist_last, sq.origin_playlist_id
             FROM station_queue sq JOIN songs s ON s.id = sq.song_id
             WHERE sq.station_id = $1 ORDER BY sq.position LIMIT 1",
        )
        .bind(station_id)
        .fetch_one(db)
        .await
        .unwrap();
        played.push(song);
        sqlx::query("DELETE FROM station_queue WHERE id = (SELECT id FROM station_queue WHERE station_id = $1 ORDER BY position LIMIT 1)")
            .bind(station_id)
            .execute(db)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE stations SET current_queue_cursor_format = 1,
                 current_queue_item_id = (SELECT id FROM station_queue WHERE station_id = $1 ORDER BY position LIMIT 1)
             WHERE id = $1",
        )
        .bind(station_id)
        .execute(db)
        .await
        .unwrap();
    }
    played
}

fn titles(played: &[Played]) -> Vec<&str> {
    played.iter().map(|(title, ..)| title.as_str()).collect()
}

#[sqlx::test(migrations = "./migrations")]
async fn scheduled_chart_plays_once_in_order_then_auto_dj_takes_over(db: PgPool) {
    let user_id = make_user(&db).await;
    // A window longer than the chart, and one the chart is refilled across.
    for (name, mode, songs_ahead) in [("short", None, 8), ("long", Some(AutoDjMode::Random), 2)] {
        let station_id = make_station(&db, user_id).await;
        add_library_songs(&db, user_id, station_id, 3).await;
        let chart = make_playlist(&db, user_id, name, 5, PlaylistMode::Chart).await;
        schedule_now(&db, station_id, SourceType::Playlist, Some(chart), mode, songs_ahead).await;

        let played = play(&db, station_id, 5).await;
        assert_eq!(titles(&played), [1, 2, 3, 4, 5].map(|n| format!("{name}-{n}")));
        assert_eq!(
            played.iter().map(|song| song.1).collect::<Vec<_>>(),
            [true, false, false, false, false]
        );
        assert_eq!(
            played.iter().map(|song| song.2).collect::<Vec<_>>(),
            [false, false, false, false, true]
        );
        assert!(played.iter().all(|song| song.3 == Some(chart)));

        // Re-sorting a chart that already ended must not bring it back.
        sqlx::query("UPDATE playlist_songs SET position = 4 - position WHERE playlist_id = $1")
            .bind(chart)
            .execute(&db)
            .await
            .unwrap();
        let rest = play(&db, station_id, 12).await;
        assert!(
            rest.iter().all(|song| song.0.starts_with("library") && song.3.is_none()),
            "{:?}",
            titles(&rest)
        );
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn scheduled_chart_repeats_when_auto_dj_has_nothing_to_play(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = make_station(&db, user_id).await;
    let chart = make_playlist(&db, user_id, "hit", 3, PlaylistMode::Chart).await;
    schedule_now(&db, station_id, SourceType::Playlist, Some(chart), None, 4).await;

    let played = play(&db, station_id, 7).await;
    assert_eq!(titles(&played), ["hit-1", "hit-2", "hit-3", "hit-1", "hit-2", "hit-3", "hit-1"]);
    assert_eq!(
        played.iter().map(|song| (song.1, song.2)).collect::<Vec<_>>(),
        [
            (true, false),
            (false, false),
            (false, true),
            (true, false),
            (false, false),
            (false, true),
            (true, false)
        ]
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn scheduled_chart_that_is_also_the_auto_dj_source_keeps_its_order(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = make_station(&db, user_id).await;
    let chart = make_playlist(&db, user_id, "hit", 4, PlaylistMode::Chart).await;
    set_auto_dj(&db, station_id, SourceType::Playlist, Some(chart), 1).await;
    schedule_now(&db, station_id, SourceType::Playlist, Some(chart), Some(AutoDjMode::Random), 1).await;

    assert_eq!(
        titles(&play(&db, station_id, 10).await),
        ["hit-1", "hit-2", "hit-3", "hit-4", "hit-1", "hit-2", "hit-3", "hit-4", "hit-1", "hit-2"]
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn chart_restarts_on_the_next_schedule_occurrence(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = make_station(&db, user_id).await;
    let chart = make_playlist(&db, user_id, "hit", 9, PlaylistMode::Chart).await;
    schedule_now(&db, station_id, SourceType::Playlist, Some(chart), None, 1).await;
    assert_eq!(titles(&play(&db, station_id, 3).await), ["hit-1", "hit-2", "hit-3"]);

    // Pretend the songs above aired in last week's slot.
    let last_week = chrono::Local::now().date_naive() - chrono::Days::new(7);
    sqlx::query("UPDATE station_chart_progress SET run_key = left(run_key, -10) || $1")
        .bind(last_week.to_string())
        .execute(&db)
        .await
        .unwrap();
    // hit-4 is still queued from the previous run.
    assert_eq!(titles(&play(&db, station_id, 4).await), ["hit-4", "hit-1", "hit-2", "hit-3"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn auto_dj_chart_survives_removed_missing_and_manually_queued_songs(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = make_station(&db, user_id).await;
    let chart = make_playlist(&db, user_id, "hit", 7, PlaylistMode::Chart).await;
    set_auto_dj(&db, station_id, SourceType::Playlist, Some(chart), 1).await;
    assert_eq!(titles(&play(&db, station_id, 2).await), ["hit-1", "hit-2"]);

    // hit-3 is the last song queued so far: the chart must find its place
    // without it, skip the missing file and ignore the manual insert.
    sqlx::query("DELETE FROM playlist_songs WHERE song_id = (SELECT id FROM songs WHERE title = 'hit-3')")
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("UPDATE songs SET missing_since = NOW() WHERE title = 'hit-5'")
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO station_queue (station_id, song_id, position) SELECT $1, id, 100 FROM songs WHERE title = 'hit-6'")
        .bind(station_id)
        .execute(&db)
        .await
        .unwrap();

    let played = play(&db, station_id, 8).await;
    assert_eq!(
        titles(&played),
        ["hit-3", "hit-6", "hit-4", "hit-6", "hit-7", "hit-1", "hit-2", "hit-4"]
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn weighted_chart_keeps_its_order_between_other_songs(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = make_station(&db, user_id).await;
    let chart = make_playlist(&db, user_id, "hit", 4, PlaylistMode::Chart).await;
    let other = make_playlist(&db, user_id, "other", 6, PlaylistMode::Standard).await;
    for playlist in [chart, other] {
        repository::insert_auto_fill_playlist(&db, station_id, playlist, 1).await.unwrap();
    }
    set_auto_dj(&db, station_id, SourceType::WeightedPlaylists, None, 2).await;

    let played = play(&db, station_id, 40).await;
    let hits: Vec<_> = played.iter().filter(|song| song.3 == Some(chart)).collect();
    for (n, hit) in hits.iter().enumerate() {
        assert_eq!(hit.0, format!("hit-{}", n % 4 + 1), "{:?}", titles(&played));
        assert_eq!((hit.1, hit.2), (n % 4 == 0, n % 4 == 3));
    }
    assert!(!hits.is_empty() && hits.len() < played.len());
}

#[sqlx::test(migrations = "./migrations")]
async fn scheduled_playlist_run_is_marked_at_both_ends(db: PgPool) {
    let user_id = make_user(&db).await;
    for (name, mode) in [("plain", None), ("shuffled", Some(AutoDjMode::Random))] {
        let station_id = make_station(&db, user_id).await;
        add_library_songs(&db, user_id, station_id, 3).await;
        let playlist = make_playlist(&db, user_id, name, 6, PlaylistMode::Standard).await;
        schedule_now(&db, station_id, SourceType::Playlist, Some(playlist), mode, 2).await;
        play(&db, station_id, 1).await;
        service::fill_queue_from_schedule(&db, station_id, "/tmp").await.unwrap();
        sqlx::query("DELETE FROM station_schedules").execute(&db).await.unwrap();
        set_auto_dj(&db, station_id, SourceType::StationLibrary, None, 4).await;
        service::fill_queue_from_schedule(&db, station_id, "/tmp").await.unwrap();

        let rest: Vec<(Option<Uuid>, bool, bool)> = sqlx::query_as(
            "SELECT origin_playlist_id, playlist_first, playlist_last FROM station_queue WHERE station_id = $1 ORDER BY position",
        )
        .bind(station_id)
        .fetch_all(&db)
        .await
        .unwrap();
        let run = Some(playlist);
        assert_eq!(
            rest,
            [
                (run, false, false),
                (run, false, false),
                (run, false, true),
                (None, false, false),
                (None, false, false)
            ]
        );
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn tts_blocks_do_not_count_as_queued_songs(db: PgPool) {
    let user_id = make_user(&db).await;
    // The current row is a song followed by blocks, or a block itself.
    for block_is_current in [false, true] {
        let station_id = make_station(&db, user_id).await;
        add_library_songs(&db, user_id, station_id, 6).await;
        set_auto_dj(&db, station_id, SourceType::StationLibrary, None, 3).await;
        service::fill_queue_from_schedule(&db, station_id, "/tmp").await.unwrap();
        sqlx::query("DELETE FROM station_queue WHERE station_id = $1 AND position > 0")
            .bind(station_id)
            .execute(&db)
            .await
            .unwrap();
        if block_is_current {
            sqlx::query("UPDATE station_queue SET song_id = NULL WHERE station_id = $1")
                .bind(station_id)
                .execute(&db)
                .await
                .unwrap();
        }
        sqlx::query("INSERT INTO station_queue (station_id, position) SELECT $1, n FROM generate_series(1, 5) n")
            .bind(station_id)
            .execute(&db)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE stations SET current_queue_cursor_format = 1,
                 current_queue_item_id = (SELECT id FROM station_queue WHERE station_id = $1 AND position = 0)
             WHERE id = $1",
        )
        .bind(station_id)
        .execute(&db)
        .await
        .unwrap();

        service::fill_queue_from_schedule(&db, station_id, "/tmp").await.unwrap();

        let added: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM station_queue WHERE station_id = $1 AND position > 5 AND song_id IS NOT NULL")
                .bind(station_id)
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(added, 3);
    }
}
