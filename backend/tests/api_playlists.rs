mod api_common;

use axum_test::TestServer;
use serde_json::json;
use sqlx::PgPool;

async fn setup_auth(pool: PgPool) -> (TestServer, String) {
    let app = api_common::create_test_app(pool);
    let server = TestServer::new(app);

    server
        .post("/api/setup/init")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;

    let login_resp = server
        .post("/api/auth/login")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;

    let token = login_resp.json::<serde_json::Value>()["access_token"].as_str().unwrap().to_string();

    (server, token)
}

#[sqlx::test(migrations = "./migrations")]
async fn test_create_playlist_returns_201(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    let resp = server
        .post("/api/playlists")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "My Playlist", "description": "A test playlist"}))
        .await;
    assert_eq!(resp.status_code(), 201);
    let body = resp.json::<serde_json::Value>();
    assert_eq!(body["name"].as_str().unwrap(), "My Playlist");
    assert_eq!(body["song_count"].as_i64().unwrap(), 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_list_playlists_returns_200(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    server
        .post("/api/playlists")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Playlist A"}))
        .await;

    let resp = server
        .get("/api/playlists")
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 200);
    let list = resp.json::<Vec<serde_json::Value>>();
    assert!(!list.is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn test_get_playlist_returns_200(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    let create_resp = server
        .post("/api/playlists")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Specific Playlist"}))
        .await;
    let playlist_id = create_resp.json::<serde_json::Value>()["id"].as_str().unwrap().to_string();

    let resp = server
        .get(&format!("/api/playlists/{playlist_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 200);
    assert_eq!(resp.json::<serde_json::Value>()["name"].as_str().unwrap(), "Specific Playlist");
}

#[sqlx::test(migrations = "./migrations")]
async fn test_update_playlist_returns_200(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    let create_resp = server
        .post("/api/playlists")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Old Name"}))
        .await;
    let playlist_id = create_resp.json::<serde_json::Value>()["id"].as_str().unwrap().to_string();

    let resp = server
        .put(&format!("/api/playlists/{playlist_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "New Name", "description": "Updated"}))
        .await;
    assert_eq!(resp.status_code(), 200);
    assert_eq!(resp.json::<serde_json::Value>()["name"].as_str().unwrap(), "New Name");
}

#[sqlx::test(migrations = "./migrations")]
async fn test_delete_playlist_returns_204(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    let create_resp = server
        .post("/api/playlists")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "To Delete"}))
        .await;
    let playlist_id = create_resp.json::<serde_json::Value>()["id"].as_str().unwrap().to_string();

    let resp = server
        .delete(&format!("/api/playlists/{playlist_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 204);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_list_playlist_songs_empty_returns_200(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    let create_resp = server
        .post("/api/playlists")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Empty Playlist"}))
        .await;
    let playlist_id = create_resp.json::<serde_json::Value>()["id"].as_str().unwrap().to_string();

    let resp = server
        .get(&format!("/api/playlists/{playlist_id}/songs"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 200);
    let body = resp.json::<serde_json::Value>();
    assert!(body["songs"].as_array().unwrap().is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn test_add_playlist_songs_needs_songs_first(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    let create_resp = server
        .post("/api/playlists")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Playlist With Songs"}))
        .await;
    let playlist_id = create_resp.json::<serde_json::Value>()["id"].as_str().unwrap().to_string();

    let resp = server
        .get(&format!("/api/playlists/{playlist_id}/songs"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 200);
    let body = resp.json::<serde_json::Value>();
    assert!(body["songs"].as_array().unwrap().is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn test_add_playlist_to_queue(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    let create_resp = server
        .post("/api/playlists")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Queue Playlist"}))
        .await;
    let playlist_id = create_resp.json::<serde_json::Value>()["id"].as_str().unwrap().to_string();

    let station_resp = server
        .post("/api/stations")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Test Station"}))
        .await;
    let station_id = station_resp.json::<serde_json::Value>()["id"].as_str().unwrap().to_string();

    let resp = server
        .post(&format!("/api/playlists/{playlist_id}/add-to-queue/{station_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 201);
    let body = resp.json::<serde_json::Value>();
    assert_eq!(body["added"].as_i64().unwrap(), 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn sorting_by_file_name_persists_natural_order(pool: PgPool) {
    let (server, token) = setup_auth(pool.clone()).await;
    let auth = format!("Bearer {token}");
    let playlist = server
        .post("/api/playlists")
        .add_header("Authorization", &auth)
        .json(&json!({"name": "Top 10", "mode": "chart"}))
        .await
        .json::<serde_json::Value>();
    assert_eq!(playlist["mode"], "chart");
    let playlist_id = playlist["id"].as_str().unwrap();

    // Gaps in positions stay behind when songs are removed.
    sqlx::query(
        "WITH added AS (
             INSERT INTO songs (title, file_path)
             SELECT path, path FROM unnest($2::text[]) path RETURNING id, file_path
         )
         INSERT INTO playlist_songs (playlist_id, song_id, position)
         SELECT $1::uuid, id, array_position($2, file_path) * 3 FROM added",
    )
    .bind(playlist_id)
    .bind(
        ["a/10 Finał.mp3", "z/2 żaba.mp3", "b/1.mp3", "a/1.mp3"]
            .map(String::from)
            .as_slice(),
    )
    .execute(&pool)
    .await
    .unwrap();

    let sort_url = format!("/api/playlists/{playlist_id}/songs/sort");
    for (order, expected) in [
        ("desc", ["a/10 Finał.mp3", "z/2 żaba.mp3", "b/1.mp3", "a/1.mp3"]),
        ("asc", ["a/1.mp3", "b/1.mp3", "z/2 żaba.mp3", "a/10 Finał.mp3"]),
    ] {
        let resp = server
            .put(&sort_url)
            .add_header("Authorization", &auth)
            .json(&json!({"by": "file_name", "order": order}))
            .await;
        assert_eq!(resp.status_code(), 200);
        let sorted = resp.json::<Vec<serde_json::Value>>();
        let listed = server
            .get(&format!("/api/playlists/{playlist_id}/songs"))
            .add_header("Authorization", &auth)
            .await
            .json::<serde_json::Value>();
        assert_eq!(listed["songs"], json!(sorted));
        for (position, (song, path)) in sorted.iter().zip(expected).enumerate() {
            assert_eq!(song["title"], path);
            assert_eq!(song["position"], position);
            assert_eq!(song["file_name"], path.rsplit('/').next().unwrap());
        }
    }

    let missing = server
        .put(&format!("/api/playlists/{}/songs/sort", uuid::Uuid::new_v4()))
        .add_header("Authorization", &auth)
        .json(&json!({"by": "file_name", "order": "asc"}))
        .await;
    assert_eq!(missing.status_code(), 404);
}

#[sqlx::test(migrations = "./migrations")]
async fn playlist_mode_changes_only_when_requested(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;
    let auth = format!("Bearer {token}");
    let created = server
        .post("/api/playlists")
        .add_header("Authorization", &auth)
        .json(&json!({"name": "Mix"}))
        .await
        .json::<serde_json::Value>();
    assert_eq!(created["mode"], "standard");
    let url = format!("/api/playlists/{}", created["id"].as_str().unwrap());
    for body in [json!({"mode": "chart"}), json!({"name": "Renamed"})] {
        let updated = server
            .put(&url)
            .add_header("Authorization", &auth)
            .json(&body)
            .await
            .json::<serde_json::Value>();
        assert_eq!(updated["mode"], "chart");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn how_shows_are_kept_is_validated_and_changes_only_when_requested(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;
    let auth = format!("Bearer {token}");
    let kept = |playlist: &serde_json::Value| {
        let fields = ["record", "record_clean", "record_format", "record_bitrate_kbps", "tracklist"];
        json!(fields.map(|field| playlist[field].clone()))
    };
    let create = async |body: serde_json::Value| server.post("/api/playlists").add_header("Authorization", &auth).json(&body).await;
    let plain = create(json!({"name": "Plain"})).await.json::<serde_json::Value>();
    assert_eq!(kept(&plain), json!([false, false, "mp3", 192, false]));
    let created =
        create(json!({"name": "Evening", "record": true, "record_clean": true, "record_format": "opus", "record_bitrate_kbps": 96}))
            .await
            .json::<serde_json::Value>();
    assert_eq!(kept(&created), json!([true, true, "opus", 96, false]));

    let url = format!("/api/playlists/{}", created["id"].as_str().unwrap());
    let update = async |body: serde_json::Value| server.put(&url).add_header("Authorization", &auth).json(&body).await;
    update(json!({"tracklist": true})).await;
    update(json!({"name": "Night"})).await;
    let saved = server
        .get(&url)
        .add_header("Authorization", &auth)
        .await
        .json::<serde_json::Value>();
    assert_eq!(
        (kept(&saved), &saved["name"]),
        (json!([true, true, "opus", 96, true]), &json!("Night"))
    );

    for wrong in [
        json!({"name": "Wrong", "record_bitrate_kbps": 100}),
        json!({"name": "Wrong", "record_format": "vorbis", "record_bitrate_kbps": 24}),
        json!({"name": "Wrong", "record_format": "flac", "record_bitrate_kbps": 100_000}),
        json!({"name": "Wrong", "record_bitrate_kbps": -1}),
    ] {
        for answer in [create(wrong.clone()).await, update(wrong.clone()).await] {
            assert_eq!(answer.status_code(), 400, "{wrong}");
            assert_eq!(answer.json::<serde_json::Value>()["code"], "AUDIO_FORMAT_UNSUPPORTED", "{wrong}");
        }
    }
    let unchanged = server
        .get(&url)
        .add_header("Authorization", &auth)
        .await
        .json::<serde_json::Value>();
    assert_eq!(unchanged, saved);
    let all = server.get("/api/playlists").add_header("Authorization", &auth).await;
    assert_eq!(all.json::<Vec<serde_json::Value>>().len(), 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn songs_are_added_by_everybody_who_takes_part(pool: PgPool) {
    sqlx::query(
        "INSERT INTO songs (title, artist, artists, artists_source, album, file_path) VALUES
             ('One', 'Oliver Heldens / Hi-Lo', '{Oliver Heldens,Hi-Lo}', 'text', 'First', '1.mp3'),
             ('Two', 'HI-LO', '{HI-LO}', 'text', 'Second', '2.mp3'),
             ('Three', 'Moby feat. Hi-Lo', '{Moby,Hi-Lo}', 'text', 'Second', '3.mp3'),
             ('Four', 'Moby & Sia', '{}', 'pending', 'Second', '4.mp3')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let (server, token) = setup_auth(pool).await;
    let auth = format!("Bearer {token}");
    for (selection, expected) in [
        (json!({"artist_names": ["hi-lo"]}), vec!["One", "Three", "Two"]),
        (json!({"artist_names": ["Moby & Sia"]}), vec!["Four"]),
        (json!({"artist_names": ["Moby", "Hi-Lo"]}), vec!["Three", "One", "Two"]),
        (
            json!({"album_selectors": [{"artist": "Hi-Lo", "album": "Second"}]}),
            vec!["Three", "Two"],
        ),
    ] {
        let playlist = server
            .post("/api/playlists")
            .add_header("Authorization", &auth)
            .json(&json!({"name": format!("Of {}", expected.join(" "))}))
            .await
            .json::<serde_json::Value>();
        let added = server
            .post(&format!("/api/playlists/{}/songs", playlist["id"].as_str().unwrap()))
            .add_header("Authorization", &auth)
            .json(&selection)
            .await;
        assert_eq!(added.status_code(), 201, "{}", added.text());
        let songs = added.json::<Vec<serde_json::Value>>();
        let titles: Vec<&str> = songs.iter().map(|song| song["title"].as_str().unwrap()).collect();
        assert_eq!(titles, expected, "{selection}");
        for song in &songs {
            let artists = match song["title"].as_str().unwrap() {
                "One" => json!(["Oliver Heldens", "Hi-Lo"]),
                "Two" => json!(["HI-LO"]),
                "Three" => json!(["Moby", "Hi-Lo"]),
                // Not split yet
                _ => json!(["Moby & Sia"]),
            };
            assert_eq!(song["artists"], artists);
        }
    }
}
