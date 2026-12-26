mod api_common;

use axum_test::multipart::{MultipartForm, Part};
use axum_test::TestServer;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

fn make_song_form() -> MultipartForm {
    MultipartForm::new()
        .add_text("title", "Queue Song")
        .add_text("artist", "Queue Artist")
        .add_part(
            "file",
            Part::bytes(b"fake audio" as &[_]).file_name("test.mp3").mime_type("audio/mpeg"),
        )
}

async fn setup_with_station_and_song(pool: PgPool) -> (TestServer, String, Uuid, Uuid) {
    let app = api_common::create_test_app(pool);
    let server = TestServer::new(app);

    let init_resp = server
        .post("/api/setup/init")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;
    assert!(
        init_resp.status_code() == 201 || init_resp.status_code() == 400,
        "setup_init failed: {}",
        init_resp.text()
    );

    let login_resp = server
        .post("/api/auth/login")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;
    assert_eq!(
        login_resp.status_code(),
        200,
        "login failed: {} {}",
        login_resp.status_code(),
        login_resp.text()
    );
    let token = login_resp.json::<serde_json::Value>()["access_token"]
        .as_str()
        .expect("no access_token in login response")
        .to_string();

    let station_resp = server
        .post("/api/stations")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Queue Station"}))
        .await;
    assert_eq!(station_resp.status_code(), 201, "create station failed: {}", station_resp.text());
    let station_id: Uuid = station_resp.json::<serde_json::Value>()["id"]
        .as_str()
        .expect("no id in station response")
        .parse()
        .expect("invalid station id");

    let form = make_song_form();
    let song_resp = server
        .post("/api/songs")
        .add_header("Authorization", &format!("Bearer {token}"))
        .multipart(form)
        .await;
    assert_eq!(song_resp.status_code(), 201, "upload song failed: {}", song_resp.text());
    let song_id: Uuid = song_resp.json::<serde_json::Value>()["song"]["id"]
        .as_str()
        .expect("no id in song response")
        .parse()
        .expect("invalid song id");

    server
        .post(&format!("/api/songs/{song_id}/stations"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"station_ids": [station_id]}))
        .await;

    (server, token, station_id, song_id)
}

#[sqlx::test(migrations = "./migrations")]
async fn test_add_songs_to_queue_returns_200(pool: PgPool) {
    let (server, token, station_id, song_id) = setup_with_station_and_song(pool).await;

    let resp = server
        .post(&format!("/api/stations/{station_id}/queue"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"song_ids": [song_id]}))
        .await;
    assert_eq!(resp.status_code(), 201);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_list_queue_returns_200(pool: PgPool) {
    let (server, token, station_id, song_id) = setup_with_station_and_song(pool).await;

    server
        .post(&format!("/api/stations/{station_id}/queue"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"song_ids": [song_id]}))
        .await;

    let resp = server
        .get(&format!("/api/stations/{station_id}/queue"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 200);
    let items = resp.json::<Vec<serde_json::Value>>();
    assert!(!items.is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn test_reorder_queue_returns_200(pool: PgPool) {
    let (server, token, station_id, song_id) = setup_with_station_and_song(pool).await;

    let add_resp = server
        .post(&format!("/api/stations/{station_id}/queue"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"song_ids": [song_id]}))
        .await;
    let items = add_resp.json::<Vec<serde_json::Value>>();
    let item_id = items[0]["id"].as_str().unwrap().to_string();

    let resp = server
        .put(&format!("/api/stations/{station_id}/queue/reorder"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"queue_item_ids": [item_id]}))
        .await;
    assert_eq!(resp.status_code(), 200);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_insert_song_at_position_returns_200(pool: PgPool) {
    let (server, token, station_id, song_id) = setup_with_station_and_song(pool).await;

    server
        .post(&format!("/api/stations/{station_id}/queue"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"song_ids": [song_id]}))
        .await;

    let resp = server
        .post(&format!("/api/stations/{station_id}/queue/insert"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"song_id": song_id, "position": 0}))
        .await;
    assert_eq!(resp.status_code(), 200);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_remove_song_from_queue_returns_204(pool: PgPool) {
    let (server, token, station_id, song_id) = setup_with_station_and_song(pool).await;

    let add_resp = server
        .post(&format!("/api/stations/{station_id}/queue"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"song_ids": [song_id]}))
        .await;
    let items = add_resp.json::<Vec<serde_json::Value>>();
    let item_id: Uuid = items[0]["id"].as_str().unwrap().parse().unwrap();

    let resp = server
        .delete(&format!("/api/stations/{station_id}/queue/{item_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 204);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_add_nonexistent_song_to_queue_returns_400(pool: PgPool) {
    let (server, token, station_id, _) = setup_with_station_and_song(pool).await;
    let fake_song_id = Uuid::nil();

    let resp = server
        .post(&format!("/api/stations/{station_id}/queue"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"song_ids": [fake_song_id]}))
        .await;
    assert_eq!(resp.status_code(), 400);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_remove_playlist_from_queue_returns_204(pool: PgPool) {
    let (server, token, station_id, song_id) = setup_with_station_and_song(pool).await;

    let playlist_resp = server
        .post("/api/playlists")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Queue Playlist"}))
        .await;
    let playlist_id: Uuid = playlist_resp.json::<serde_json::Value>()["id"].as_str().unwrap().parse().unwrap();

    server
        .post(&format!("/api/stations/{station_id}/queue"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"song_ids": [song_id], "playlist_id": playlist_id}))
        .await;

    let resp = server
        .delete(&format!("/api/stations/{station_id}/queue/playlist/{playlist_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 204);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_add_songs_trims_consumed_queue_items(pool: PgPool) {
    let app = api_common::create_test_app(pool.clone());
    let server = TestServer::new(app);

    let init_resp = server
        .post("/api/setup/init")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;
    assert!(init_resp.status_code() == 201 || init_resp.status_code() == 400);
    let login_resp = server
        .post("/api/auth/login")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;
    assert_eq!(login_resp.status_code(), 200);
    let token = login_resp.json::<serde_json::Value>()["access_token"]
        .as_str()
        .expect("no access token")
        .to_string();

    let station_resp = server
        .post("/api/stations")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Trim Station"}))
        .await;
    assert_eq!(station_resp.status_code(), 201, "create station failed: {}", station_resp.text());
    let station_id: Uuid = station_resp.json::<serde_json::Value>()["id"]
        .as_str()
        .expect("no station id")
        .parse()
        .unwrap();

    let stale_song = upload_station_song(&server, &token, station_id, "Stale Song").await;
    let fresh_song = upload_station_song(&server, &token, station_id, "Fresh Song").await;

    // queue the stale song, then mark it consumed through the durable cursor
    let add = server
        .post(&format!("/api/stations/{station_id}/queue"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"song_ids": [stale_song]}))
        .await;
    assert_eq!(add.status_code(), 201, "add failed: {}", add.text());
    let stale_item_id: Uuid = add.json::<Vec<serde_json::Value>>()[0]["id"].as_str().unwrap().parse().unwrap();
    sqlx::query(
        "UPDATE stations SET current_queue_item_id = $1, consumed_queue_item_ids = $2, \
         current_song_index = 1, current_queue_cursor_format = 1 WHERE id = $3",
    )
    .bind(stale_item_id)
    .bind(vec![stale_item_id])
    .bind(station_id)
    .execute(&pool)
    .await
    .unwrap();

    // adding a new song must drop the consumed row so the queue no longer
    // counts it in "Song X of Y"
    let add2 = server
        .post(&format!("/api/stations/{station_id}/queue"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"song_ids": [fresh_song]}))
        .await;
    assert_eq!(add2.status_code(), 201, "second add failed: {}", add2.text());

    let list = server
        .get(&format!("/api/stations/{station_id}/queue"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(list.status_code(), 200);
    let items = list.json::<Vec<serde_json::Value>>();
    assert_eq!(items.len(), 1, "stale consumed item must be trimmed: {items:?}");
    assert_eq!(items[0]["title"], "Fresh Song");
}

#[sqlx::test(migrations = "./migrations")]
async fn test_reorder_then_add_keeps_upcoming_songs(pool: PgPool) {
    let app = api_common::create_test_app(pool.clone());
    let server = TestServer::new(app);

    let init_resp = server
        .post("/api/setup/init")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;
    assert!(init_resp.status_code() == 201 || init_resp.status_code() == 400);
    let login_resp = server
        .post("/api/auth/login")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;
    assert_eq!(login_resp.status_code(), 200);
    let token = login_resp.json::<serde_json::Value>()["access_token"]
        .as_str()
        .expect("no access token")
        .to_string();

    let station_resp = server
        .post("/api/stations")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Reorder Station"}))
        .await;
    assert_eq!(station_resp.status_code(), 201, "create station failed: {}", station_resp.text());
    let station_id: Uuid = station_resp.json::<serde_json::Value>()["id"]
        .as_str()
        .expect("no station id")
        .parse()
        .unwrap();

    let played = upload_station_song(&server, &token, station_id, "Played Stale").await;
    let current = upload_station_song(&server, &token, station_id, "Current Song").await;
    let up_a = upload_station_song(&server, &token, station_id, "Upcoming A").await;
    let up_b = upload_station_song(&server, &token, station_id, "Upcoming B").await;
    let fresh = upload_station_song(&server, &token, station_id, "Fresh Song").await;

    let add = server
        .post(&format!("/api/stations/{station_id}/queue"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"song_ids": [played, current, up_a, up_b]}))
        .await;
    assert_eq!(add.status_code(), 201, "add failed: {}", add.text());

    // durable cursor with a stale legacy index, as if the queue had grown in
    // the old ever-increasing position space before a reorder
    let (played_item_id, current_item_id): (Uuid, Uuid) = sqlx::query_as(
        "SELECT (SELECT id FROM station_queue WHERE station_id = $1 AND position = 0), \
                (SELECT id FROM station_queue WHERE station_id = $1 AND position = 1)",
    )
    .bind(station_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE stations SET current_queue_item_id = $1, consumed_queue_item_ids = $2, \
         current_song_index = 10, current_queue_cursor_format = 1 WHERE id = $3",
    )
    .bind(current_item_id)
    .bind(vec![played_item_id])
    .bind(station_id)
    .execute(&pool)
    .await
    .unwrap();

    // reorder renumbers the queue; the handler must re-anchor the index
    let reorder = server
        .put(&format!("/api/stations/{station_id}/queue/reorder"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"queue_item_ids": [played_item_id, current_item_id]}))
        .await;
    assert_eq!(reorder.status_code(), 200, "reorder failed: {}", reorder.text());

    let indexed: i32 = sqlx::query_scalar("SELECT current_song_index FROM stations WHERE id = $1")
        .bind(station_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        indexed, 1,
        "reorder must re-anchor current_song_index to the current row's new position"
    );

    let add2 = server
        .post(&format!("/api/stations/{station_id}/queue"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"song_ids": [fresh]}))
        .await;
    assert_eq!(add2.status_code(), 201, "second add failed: {}", add2.text());

    let list = server
        .get(&format!("/api/stations/{station_id}/queue"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(list.status_code(), 200);
    let items = list.json::<Vec<serde_json::Value>>();
    let titles: Vec<&str> = items.iter().map(|i| i["title"].as_str().unwrap()).collect();
    assert_eq!(items.len(), 4, "only the identity-consumed row may vanish: {titles:?}");
    assert!(!titles.contains(&"Played Stale"), "consumed row must be trimmed: {titles:?}");
    assert!(titles.contains(&"Current Song"), "current row was deleted: {titles:?}");
    assert!(titles.contains(&"Upcoming A"), "upcoming row was deleted: {titles:?}");
    assert!(titles.contains(&"Upcoming B"), "upcoming row was deleted: {titles:?}");
    assert!(titles.contains(&"Fresh Song"));
}

async fn upload_station_song(server: &TestServer, token: &str, station_id: Uuid, title: &str) -> Uuid {
    // Distinct bytes per song: identical content would be reported as a
    // duplicate instead of creating a new row.
    let bytes = format!("fake audio for {title}").into_bytes();
    let form = MultipartForm::new()
        .add_text("title", title)
        .add_text("artist", "Queue Artist")
        .add_part("file", Part::bytes(bytes).file_name("test.mp3").mime_type("audio/mpeg"));
    let resp = server
        .post("/api/songs")
        .add_header("Authorization", &format!("Bearer {token}"))
        .multipart(form)
        .await;
    assert_eq!(resp.status_code(), 201, "upload failed: {}", resp.text());
    let song_id: Uuid = resp.json::<serde_json::Value>()["song"]["id"].as_str().unwrap().parse().unwrap();
    let assign = server
        .post(&format!("/api/songs/{song_id}/stations"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"station_ids": [station_id]}))
        .await;
    assert!(assign.status_code().as_u16() < 300, "assign failed: {}", assign.text());
    song_id
}

/// Uploads three songs, queues them as one run of a playlist in `mode` and
/// returns their queue item ids in play order.
async fn queue_playlist(server: &TestServer, pool: &PgPool, token: &str, station_id: Uuid, mode: &str) -> Vec<String> {
    let playlist: serde_json::Value = server
        .post("/api/playlists")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": format!("Playlist {mode}")}))
        .await
        .json();
    let playlist_id: Uuid = playlist["id"].as_str().unwrap().parse().unwrap();
    sqlx::query("UPDATE playlists SET mode = $1 WHERE id = $2")
        .bind(mode)
        .bind(playlist_id)
        .execute(pool)
        .await
        .unwrap();
    let mut song_ids = Vec::new();
    for title in ["One", "Two", "Three"] {
        song_ids.push(upload_station_song(server, token, station_id, &format!("{title} {mode}")).await);
    }
    let added = server
        .post(&format!("/api/stations/{station_id}/queue"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"song_ids": song_ids, "playlist_id": playlist_id}))
        .await;
    assert_eq!(added.status_code(), 201, "add failed: {}", added.text());
    added
        .json::<Vec<serde_json::Value>>()
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect()
}

#[sqlx::test(migrations = "./migrations")]
async fn reorder_cannot_shuffle_a_queued_chart(pool: PgPool) {
    let (server, token, station_id, _) = setup_with_station_and_song(pool.clone()).await;
    let chart = queue_playlist(&server, &pool, &token, station_id, "chart").await;
    let standard = queue_playlist(&server, &pool, &token, station_id, "standard").await;
    let reorder = async |ids: Vec<&String>| {
        server
            .put(&format!("/api/stations/{station_id}/queue/reorder"))
            .add_header("Authorization", &format!("Bearer {token}"))
            .json(&json!({"queue_item_ids": ids}))
            .await
    };

    let swapped = reorder(vec![&chart[1], &chart[0], &chart[2], &standard[0], &standard[1], &standard[2]]).await;
    assert_eq!(swapped.status_code(), 409);
    assert_eq!(swapped.json::<serde_json::Value>()["code"], "CHART_ORDER_LOCKED");
    let first: Uuid = sqlx::query_scalar("SELECT id FROM station_queue WHERE station_id = $1 ORDER BY position LIMIT 1")
        .bind(station_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(first.to_string(), chart[0], "a rejected reorder must change nothing");

    // Songs of a normal playlist move freely, also in between the chart's.
    let mixed = vec![&standard[2], &chart[0], &standard[0], &chart[1], &chart[2], &standard[1]];
    let accepted = reorder(mixed.clone()).await;
    assert_eq!(accepted.status_code(), 200, "{}", accepted.text());
    let order: Vec<String> = accepted
        .json::<Vec<serde_json::Value>>()
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(order.iter().collect::<Vec<_>>(), mixed);
}

#[sqlx::test(migrations = "./migrations")]
async fn removing_through_another_station_keeps_the_item(pool: PgPool) {
    let (server, token, station_id, song_id) = setup_with_station_and_song(pool.clone()).await;
    let added = server
        .post(&format!("/api/stations/{station_id}/queue"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"song_ids": [song_id]}))
        .await;
    let item_id = added.json::<Vec<serde_json::Value>>()[0]["id"].as_str().unwrap().to_owned();
    let other: serde_json::Value = server
        .post("/api/stations")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Other Station"}))
        .await
        .json();

    server
        .delete(&format!("/api/stations/{}/queue/{item_id}", other["id"].as_str().unwrap()))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;

    let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM station_queue WHERE station_id = $1")
        .bind(station_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(kept, 1);
}
