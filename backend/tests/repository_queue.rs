use sqlx::PgPool;
use surcast_backend::auth::models::Role;
use surcast_backend::auth::repository as auth_repo;
use surcast_backend::playlists::models::PlaylistMode;
use surcast_backend::playlists::repository as playlists_repo;
use surcast_backend::songs::repository as songs_repo;
use surcast_backend::songs::repository::InsertSongParams;
use surcast_backend::stations::queue_repo;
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
            name: "Queue Station".into(),
            description: "".into(),
            slug: format!("queue-{id}"),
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

async fn make_song(db: &PgPool, user_id: Uuid) -> Uuid {
    let id = Uuid::new_v4();
    songs_repo::insert_song_record(
        db,
        &InsertSongParams {
            id,
            title: "Queue Song".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            has_cover: false,
            file_path: "/tmp/queue.mp3".into(),
            file_size: 1024,
            mime_type: "audio/mpeg".into(),
            duration: 200,
            uploaded_by: Some(user_id),
            ..InsertSongParams::default()
        },
    )
    .await
    .unwrap();
    id
}

async fn queue_song(db: &PgPool, station_id: Uuid, song_id: Uuid, position: i32, origin_playlist_id: Option<Uuid>) -> Uuid {
    sqlx::query_scalar("INSERT INTO station_queue (station_id, song_id, position, origin_playlist_id) VALUES ($1, $2, $3, $4) RETURNING id")
        .bind(station_id)
        .bind(song_id)
        .bind(position)
        .bind(origin_playlist_id)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn make_playlist(db: &PgPool, user_id: Uuid, slug: &str, mode: PlaylistMode) -> Uuid {
    let id = Uuid::new_v4();
    playlists_repo::insert_playlist(db, id, slug, "", slug, user_id, mode)
        .await
        .unwrap();
    id
}

#[sqlx::test(migrations = "./migrations")]
async fn test_find_queue_items(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = make_station(&db, user_id).await;
    let song_id = make_song(&db, user_id).await;

    queue_song(&db, station_id, song_id, 0, None).await;

    let items = queue_repo::find_queue_items(&db, station_id, None)
        .await
        .expect("find queue items failed");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].song_id, Some(song_id));
    assert_eq!(items[0].position, 0);
}
#[sqlx::test(migrations = "./migrations")]
async fn test_trim_consumed_queue_items_removes_played_rows(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = make_station(&db, user_id).await;
    let stale_song = make_song(&db, user_id).await;
    let current_song = make_song(&db, user_id).await;

    // stale played rows at positions 0 and 1, current track at position 2
    queue_song(&db, station_id, stale_song, 0, None).await;
    queue_song(&db, station_id, stale_song, 1, None).await;
    queue_song(&db, station_id, current_song, 2, None).await;

    let stale_ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM station_queue WHERE station_id = $1 AND position < 2 ORDER BY position")
        .bind(station_id)
        .fetch_all(&db)
        .await
        .unwrap();
    assert_eq!(stale_ids.len(), 2);
    let current_item: Uuid = sqlx::query_scalar("SELECT id FROM station_queue WHERE station_id = $1 AND position = 2")
        .bind(station_id)
        .fetch_one(&db)
        .await
        .unwrap();

    // durable format-1 cursor: stale rows are tracked by identity
    sqlx::query(
        "UPDATE stations SET current_queue_item_id = $1, consumed_queue_item_ids = $2, \
         current_song_index = 2, current_queue_cursor_format = 1 WHERE id = $3",
    )
    .bind(current_item)
    .bind(&stale_ids)
    .bind(station_id)
    .execute(&db)
    .await
    .unwrap();

    queue_repo::trim_consumed_queue_items(&db, station_id).await.unwrap();

    let remaining: Vec<(Uuid, i32)> = sqlx::query_as("SELECT id, position FROM station_queue WHERE station_id = $1 ORDER BY position")
        .bind(station_id)
        .fetch_all(&db)
        .await
        .unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].0, current_item);
    assert_eq!(remaining[0].1, 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_trim_consumed_queue_items_ignores_stale_position_cutoff(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = make_station(&db, user_id).await;
    let played_song = make_song(&db, user_id).await;
    let current_song = make_song(&db, user_id).await;
    let upcoming_a = make_song(&db, user_id).await;
    let upcoming_b = make_song(&db, user_id).await;

    // Regression: a reorder renumbered the queue densely (current at 0,
    // upcoming at 1..) while stations.current_song_index was left at its old
    // value (10). The old positional clause `position < current_song_index`
    // then deleted every current/upcoming row on the next enqueue.
    queue_song(&db, station_id, played_song, 0, None).await;
    queue_song(&db, station_id, current_song, 1, None).await;
    queue_song(&db, station_id, upcoming_a, 2, None).await;
    queue_song(&db, station_id, upcoming_b, 3, None).await;

    let played_id: Uuid = sqlx::query_scalar("SELECT id FROM station_queue WHERE station_id = $1 AND position = 0")
        .bind(station_id)
        .fetch_one(&db)
        .await
        .unwrap();
    let current_id: Uuid = sqlx::query_scalar("SELECT id FROM station_queue WHERE station_id = $1 AND position = 1")
        .bind(station_id)
        .fetch_one(&db)
        .await
        .unwrap();

    sqlx::query(
        "UPDATE stations SET current_queue_item_id = $1, consumed_queue_item_ids = $2, \
         current_song_index = 10, current_queue_cursor_format = 1 WHERE id = $3",
    )
    .bind(current_id)
    .bind(vec![played_id])
    .bind(station_id)
    .execute(&db)
    .await
    .unwrap();

    queue_repo::trim_consumed_queue_items(&db, station_id).await.unwrap();

    // Only the identity-consumed row is gone; current and upcoming survive.
    let remaining: Vec<(Uuid, i32)> = sqlx::query_as("SELECT id, position FROM station_queue WHERE station_id = $1 ORDER BY position")
        .bind(station_id)
        .fetch_all(&db)
        .await
        .unwrap();
    assert_eq!(remaining.len(), 3);
    assert_eq!(remaining[0].1, 1);
    assert_eq!(remaining[1].1, 2);
    assert_eq!(remaining[2].1, 3);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_renumber_syncs_current_song_index(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = make_station(&db, user_id).await;
    let song_a = make_song(&db, user_id).await;
    let song_b = make_song(&db, user_id).await;
    let song_c = make_song(&db, user_id).await;

    queue_song(&db, station_id, song_a, 5, None).await;
    queue_song(&db, station_id, song_b, 6, None).await;
    queue_song(&db, station_id, song_c, 7, None).await;

    let current_id: Uuid = sqlx::query_scalar("SELECT id FROM station_queue WHERE station_id = $1 AND position = 6")
        .bind(station_id)
        .fetch_one(&db)
        .await
        .unwrap();

    sqlx::query(
        "UPDATE stations SET current_queue_item_id = $1, consumed_queue_item_ids = $2, \
         current_song_index = 6, current_queue_cursor_format = 1 WHERE id = $3",
    )
    .bind(current_id)
    .bind(Vec::<Uuid>::new())
    .bind(station_id)
    .execute(&db)
    .await
    .unwrap();

    // reorder: renumber densely, B (current) moves to index 0
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM station_queue WHERE station_id = $1 ORDER BY id = $2 DESC, id")
        .bind(station_id)
        .bind(current_id)
        .fetch_all(&db)
        .await
        .unwrap();
    let mut conn = db.acquire().await.unwrap();
    queue_repo::reorder_queue_items(&mut conn, station_id, &ids).await.unwrap();
    queue_repo::sync_current_song_index_after_renumber(&mut conn, station_id)
        .await
        .unwrap();

    let indexed: i32 = sqlx::query_scalar("SELECT current_song_index FROM stations WHERE id = $1")
        .bind(station_id)
        .fetch_one(&db)
        .await
        .unwrap();
    let current_pos: i32 = sqlx::query_scalar("SELECT position FROM station_queue WHERE id = $1")
        .bind(current_id)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(current_pos, 0);
    assert_eq!(indexed, 0);

    // insert-at-position before the current shifts it up by one; the index
    // must follow (the handler calls the same sync after the shift)
    queue_repo::insert_queue_item_at(&mut conn, station_id, song_a, 0).await.unwrap();
    queue_repo::sync_current_song_index_after_renumber(&mut conn, station_id)
        .await
        .unwrap();

    let indexed: i32 = sqlx::query_scalar("SELECT current_song_index FROM stations WHERE id = $1")
        .bind(station_id)
        .fetch_one(&db)
        .await
        .unwrap();
    let current_pos: i32 = sqlx::query_scalar("SELECT position FROM station_queue WHERE id = $1")
        .bind(current_id)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(current_pos, 1);
    assert_eq!(indexed, 1);
}
#[ignore]
#[sqlx::test(migrations = "./migrations")]
async fn test_trim_consumed_queue_items_keeps_unplayed_rows(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = make_station(&db, user_id).await;
    let song = make_song(&db, user_id).await;

    // nothing consumed: nothing may be deleted
    queue_song(&db, station_id, song, 0, None).await;
    queue_song(&db, station_id, song, 1, None).await;

    queue_repo::trim_consumed_queue_items(&db, station_id).await.unwrap();

    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM station_queue WHERE station_id = $1")
        .bind(station_id)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(remaining, 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn queued_playlist_marks_its_first_and_last_song(db: PgPool) {
    let user_id = make_user(&db).await;
    let station_id = make_station(&db, user_id).await;
    let playlist_id = make_playlist(&db, user_id, "run", PlaylistMode::Standard).await;
    let songs = [
        make_song(&db, user_id).await,
        make_song(&db, user_id).await,
        make_song(&db, user_id).await,
    ];

    queue_repo::insert_queue_items_batch(&db, station_id, &songs[..1], None)
        .await
        .unwrap();
    queue_repo::insert_queue_items_batch(&db, station_id, &songs, Some(playlist_id))
        .await
        .unwrap();
    // A single song is both edges of its run.
    queue_repo::insert_queue_items_batch(&db, station_id, &songs[2..], Some(playlist_id))
        .await
        .unwrap();

    let rows: Vec<(Uuid, i32, bool, bool)> = sqlx::query_as(
        "SELECT song_id, position, playlist_first, playlist_last FROM station_queue WHERE station_id = $1 ORDER BY position",
    )
    .bind(station_id)
    .fetch_all(&db)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            (songs[0], 0, false, false),
            (songs[0], 1, true, false),
            (songs[1], 2, false, false),
            (songs[2], 3, false, true),
            (songs[2], 4, true, true),
        ]
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn only_a_chart_playlist_overrides_the_requested_order(db: PgPool) {
    let user_id = make_user(&db).await;
    let first = make_song(&db, user_id).await;
    let second = make_song(&db, user_id).await;
    let outside = make_song(&db, user_id).await;
    let requested = [outside, second, first];
    for (slug, mode, expected) in [
        ("chart", PlaylistMode::Chart, [first, second, outside]),
        ("standard", PlaylistMode::Standard, requested),
    ] {
        let playlist_id = make_playlist(&db, user_id, slug, mode).await;
        for (position, song_id) in [first, second].into_iter().enumerate() {
            sqlx::query("INSERT INTO playlist_songs (playlist_id, song_id, position) VALUES ($1, $2, $3)")
                .bind(playlist_id)
                .bind(song_id)
                .bind(position as i32)
                .execute(&db)
                .await
                .unwrap();
        }
        let ordered = queue_repo::order_for_playlist(&db, playlist_id, &requested).await.unwrap();
        assert_eq!(ordered, expected, "{slug}");
    }
}

/// Queues a song, a pending block and a ready block with a 4.2 s clip.
async fn queue_with_blocks(db: &PgPool) -> (Uuid, [Uuid; 3]) {
    let user_id = make_user(db).await;
    let station_id = make_station(db, user_id).await;
    let song_id = make_song(db, user_id).await;
    let song_item = queue_song(db, station_id, song_id, 0, None).await;
    let template_id: Uuid =
        sqlx::query_scalar("INSERT INTO tts_templates (name, kind, content) VALUES ('Station ident', 'handlebars', 'Hello') RETURNING id")
            .fetch_one(db)
            .await
            .unwrap();
    let clip_id: Uuid = sqlx::query_scalar(
        "INSERT INTO tts_clips (cache_key, provider, text, file_path, duration_ms)
         VALUES ('key', 'edge', 'Hello', '/srv/music.tts/clips/hello.mp3', 4200) RETURNING id",
    )
    .fetch_one(db)
    .await
    .unwrap();
    let mut blocks = [Uuid::nil(); 2];
    for (index, (status, clip_id)) in [("pending", None), ("ready", Some(clip_id))].into_iter().enumerate() {
        let item_id: Uuid = sqlx::query_scalar("INSERT INTO station_queue (station_id, position) VALUES ($1, $2) RETURNING id")
            .bind(station_id)
            .bind(index as i32 + 1)
            .fetch_one(db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO tts_blocks (queue_item_id, template_id, status, clip_id, text) VALUES ($1, $2, $3, $4, $5)")
            .bind(item_id)
            .bind(template_id)
            .bind(status)
            .bind(clip_id)
            .bind(clip_id.map(|_| "Hello"))
            .execute(db)
            .await
            .unwrap();
        blocks[index] = item_id;
    }
    (station_id, [song_item, blocks[0], blocks[1]])
}

#[sqlx::test(migrations = "./migrations")]
async fn queue_json_describes_songs_and_blocks(db: PgPool) {
    let (station_id, [song, pending, ready]) = queue_with_blocks(&db).await;
    sqlx::query("UPDATE songs SET artists = '{Artist,Guest}', artists_source = 'manual'")
        .execute(&db)
        .await
        .unwrap();

    let items = serde_json::to_value(queue_repo::find_queue_items(&db, station_id, None).await.unwrap()).unwrap();

    assert_eq!(items[0]["id"], song.to_string());
    assert_eq!(items[0]["kind"], "song");
    assert_eq!(items[0]["artist"], "Artist");
    assert_eq!(items[0]["artists"], serde_json::json!(["Artist", "Guest"]));
    assert!(items[0]["tts"].is_null());
    assert_eq!(items[1]["id"], pending.to_string());
    assert_eq!(items[1]["kind"], "tts");
    assert!(items[1]["song_id"].is_null());
    assert_eq!(items[1]["title"], "Station ident");
    assert_eq!(items[1]["duration"], 0);
    assert_eq!(items[1]["tts"]["status"], "pending");
    assert!(items[1]["tts"]["provider"].is_null());
    assert_eq!(items[2]["id"], ready.to_string());
    assert_eq!(items[2]["duration"], 5, "clip length is rounded up");
    assert_eq!(items[2]["artist"], "");
    assert_eq!(items[2]["artists"], serde_json::json!([]));
    assert_eq!(items[2]["has_cover"], false);
    assert_eq!(items[2]["tts"]["status"], "ready");
    assert_eq!(items[2]["tts"]["provider"], "edge");
    assert_eq!(items[2]["tts"]["text"], "Hello");
}

#[sqlx::test(migrations = "./migrations")]
async fn playback_loads_every_row_and_plays_only_ready_blocks(db: PgPool) {
    let (station_id, [song, pending, ready]) = queue_with_blocks(&db).await;

    let items = stations_repo::find_station_song_info(&db, station_id, "/srv/music").await.unwrap();

    let rows: Vec<_> = items
        .iter()
        .map(|item| (item.queue_item_id, !item.kind.is_song(), item.playable))
        .collect();
    assert_eq!(rows, vec![(song, false, true), (pending, true, false), (ready, true, true)]);
    assert_eq!((&items[0].artists, &items[2].artists), (&vec!["Artist".to_owned()], &Vec::new()));
    let block = &items[2];
    assert_eq!(block.song_id, ready);
    assert_eq!((block.title.as_str(), block.artist.as_str()), ("Station ident", ""));
    assert_eq!(block.file_path, "/srv/music.tts/clips/hello.mp3");
    assert_eq!(block.duration, 5);
    assert_eq!(block.cue_in, 0.0);
    assert_eq!(block.cue_out, 4.2);
    assert!((block.cross_start_next - 3.95).abs() < 1e-9);
    assert!(block.analyzed);
}
