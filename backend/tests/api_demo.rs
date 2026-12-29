mod api_common;

use axum_test::TestServer;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

async fn ws_json(socket: &mut axum_test::TestWebSocket) -> Value {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let text = socket.receive_text().await;
            // Heartbeat Ping frames have an empty payload.
            if text.is_empty() {
                continue;
            }
            return serde_json::from_str(&text).unwrap();
        }
    })
    .await
    .unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn demo_files_include_the_entire_station_library_and_selected_playlists(pool: PgPool) {
    let config = api_common::test_config();
    for path in [
        "Included/visible.mp3",
        "Excluded/hidden.mp3",
        "Outside/other.mp3",
        "PlaylistOnly/extra.mp3",
    ] {
        let path = std::path::Path::new(&config.music_dir).join(path);
        tokio::fs::create_dir_all(path.parent().unwrap()).await.unwrap();
        tokio::fs::write(path, b"audio").await.unwrap();
    }
    let server = TestServer::builder()
        .http_transport()
        .build(api_common::create_test_app_with_config(pool.clone(), config));
    server
        .post("/api/setup/init")
        .json(&json!({"username":"admin","password":"password123"}))
        .await;
    let admin: Value = server
        .post("/api/auth/login")
        .json(&json!({"username":"admin","password":"password123"}))
        .await
        .json();
    let auth = format!("Bearer {}", admin["access_token"].as_str().unwrap());
    let station: Value = server
        .post("/api/stations")
        .add_header("Authorization", &auth)
        .json(&json!({"name":"Source"}))
        .await
        .json();
    let station = station["id"].as_str().unwrap();
    let visible = Uuid::new_v4();
    let hidden = Uuid::new_v4();
    for (id, path) in [(visible, "Included/visible.mp3"), (hidden, "Excluded/hidden.mp3")] {
        sqlx::query("INSERT INTO songs(id,title,file_path) VALUES($1,$2,$3)")
            .bind(id)
            .bind(path)
            .bind(path)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO station_songs(station_id,song_id) VALUES($1,$2)")
            .bind(station.parse::<Uuid>().unwrap())
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
    }
    let playlist = Uuid::new_v4();
    sqlx::query("INSERT INTO playlists(id,name,created_by) VALUES($1,'Selected',(SELECT id FROM users WHERE username='admin'))")
        .bind(playlist)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO playlist_songs(playlist_id,song_id) VALUES($1,$2)")
        .bind(playlist)
        .bind(visible)
        .execute(&pool)
        .await
        .unwrap();
    let extra = Uuid::new_v4();
    sqlx::query("INSERT INTO songs(id,title,file_path) VALUES($1,'Playlist only','PlaylistOnly/extra.mp3')")
        .bind(extra)
        .execute(&pool)
        .await
        .unwrap();
    let second_playlist = Uuid::new_v4();
    sqlx::query("INSERT INTO playlists(id,name,created_by) VALUES($1,'Second',(SELECT id FROM users WHERE username='admin'))")
        .bind(second_playlist)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO playlist_songs(playlist_id,song_id) VALUES($1,$2)")
        .bind(second_playlist)
        .bind(extra)
        .execute(&pool)
        .await
        .unwrap();
    let user: Value = server
        .post("/api/users")
        .add_header("Authorization", &auth)
        .json(&json!({"username":"demo","password":"password123","role":"demo"}))
        .await
        .json();
    let user = user["id"].as_str().unwrap();
    let prepared = server
        .post(&format!("/api/users/{user}/sandbox"))
        .add_header("Authorization", &auth)
        .json(&json!({"station_id":station,"playlist_ids":[playlist,second_playlist]}))
        .await;
    assert_eq!(prepared.status_code(), 200, "{}", prepared.text());
    let login: Value = server
        .post("/api/auth/login")
        .json(&json!({"username":"demo","password":"password123"}))
        .await
        .json();
    let demo = format!("Bearer {}", login["access_token"].as_str().unwrap());
    let copies: Vec<Value> = server.get("/api/playlists").add_header("Authorization", &demo).await.json();
    assert_eq!(copies.len(), 2);
    assert!(copies
        .iter()
        .all(|p| p["id"] != playlist.to_string() && p["id"] != second_playlist.to_string()));
    for source in [playlist, second_playlist] {
        server
            .get(&format!("/api/playlists/{source}"))
            .add_header("Authorization", &demo)
            .await
            .assert_status_not_found();
    }
    let copy = copies.iter().find(|p| p["name"] == "Selected").unwrap()["id"].as_str().unwrap();
    server
        .put(&format!("/api/playlists/{copy}"))
        .add_header("Authorization", &demo)
        .json(&json!({"name":"Guest edit"}))
        .await
        .assert_status_ok();
    let original: Value = server
        .get(&format!("/api/playlists/{playlist}"))
        .add_header("Authorization", &auth)
        .await
        .json();
    assert_eq!(original["name"], "Selected");
    server
        .put(&format!("/api/stations/{station}/auto-fill"))
        .add_header("Authorization", &demo)
        .json(&json!({"source_playlist_id":playlist}))
        .await
        .assert_status_not_found();

    let root: Value = server.get("/api/files").add_header("Authorization", &demo).await.json();
    let folders: Vec<&str> = root["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|folder| folder["name"].as_str().unwrap())
        .collect();
    assert_eq!(folders, ["Excluded", "Included", "PlaylistOnly"]);
    assert!(root["files"].as_array().unwrap().is_empty());
    let included: Value = server
        .get("/api/files?path=Included")
        .add_header("Authorization", &demo)
        .await
        .json();
    let files = included["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["name"], "visible.mp3");
    assert_eq!(files[0]["song"]["title"], "Included/visible.mp3");
    let excluded: Value = server
        .get("/api/files?path=Excluded")
        .add_header("Authorization", &demo)
        .await
        .json();
    assert_eq!(excluded["files"][0]["name"], "hidden.mp3");
    server
        .get("/api/files?path=Outside")
        .add_header("Authorization", &demo)
        .await
        .assert_status_not_found();
    let folders: Vec<String> = server.get("/api/files/folders").add_header("Authorization", &demo).await.json();
    assert_eq!(folders, ["Excluded", "Included", "PlaylistOnly"]);
    let library: Vec<Value> = server.get("/api/songs").add_header("Authorization", &demo).await.json();
    assert_eq!(library.len(), 3);

    // The same sandbox on the admin account remains unrestricted.
    let root: Value = server.get("/api/files").add_header("Authorization", &auth).await.json();
    let folders: Vec<&str> = root["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|folder| folder["name"].as_str().unwrap())
        .collect();
    assert_eq!(folders, ["Excluded", "Included", "Outside", "PlaylistOnly"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn sandbox_shares_the_station_but_keeps_private_playlists_and_audio(pool: PgPool) {
    let config = api_common::test_config();
    let source_path = "Rock/Artist - Track.mp3";
    tokio::fs::create_dir_all(std::path::Path::new(&config.music_dir).join("Rock"))
        .await
        .unwrap();
    tokio::fs::write(std::path::Path::new(&config.music_dir).join(source_path), b"original-audio")
        .await
        .unwrap();
    let server = TestServer::builder()
        .http_transport()
        .build(api_common::create_test_app_with_config(pool.clone(), config.clone()));
    let setup = server
        .post("/api/setup/init")
        .json(&json!({"username":"admin","password":"password123"}))
        .await;
    assert_eq!(setup.status_code(), 201);
    let admin: Value = server
        .post("/api/auth/login")
        .json(&json!({"username":"admin","password":"password123"}))
        .await
        .json();
    let auth = format!("Bearer {}", admin["access_token"].as_str().unwrap());
    let source: Value = server
        .post("/api/stations")
        .add_header("Authorization", &auth)
        .json(&json!({"name":"Real station","mount":"configured-radio.mp3"}))
        .await
        .json();
    let station: Uuid = source["id"].as_str().unwrap().parse().unwrap();
    let other_station: Value = server
        .post("/api/stations")
        .add_header("Authorization", &auth)
        .json(&json!({"name":"Unassigned station"}))
        .await
        .json();
    let other_station = other_station["id"].as_str().unwrap();
    let other_station_id: Uuid = other_station.parse().unwrap();
    let outside = Uuid::new_v4();
    sqlx::query("INSERT INTO songs(id,title,file_path,artist,album) VALUES($1,'Outside song','outside.mp3','Artist','Album')")
        .bind(outside)
        .execute(&pool)
        .await
        .unwrap();
    let song = Uuid::new_v4();
    sqlx::query("INSERT INTO songs(id,title,file_path,artist,album) VALUES($1,'Original song',$2,'Artist','Album')")
        .bind(song)
        .bind(source_path)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO station_songs(station_id,song_id) VALUES($1,$2)")
        .bind(station)
        .bind(song)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE icecast_settings SET source_password='source-secret', admin_password='admin-secret', external_source_pw='external-source-secret', external_admin_pw='external-admin-secret', external_url='http://hidden:password@example.com:8000/?token=secret'")
        .execute(&pool).await.unwrap();
    let mut demos = Vec::new();
    for username in ["demo-one", "demo-two"] {
        let response = server
            .post("/api/users")
            .add_header("Authorization", &auth)
            .json(&json!({"username":username,"password":"password123","role":"demo"}))
            .await;
        assert_eq!(response.status_code(), 201);
        let user: Value = response.json();
        let user = user["id"].as_str().unwrap().to_string();
        let prepared = server
            .post(&format!("/api/users/{user}/sandbox"))
            .add_header("Authorization", &auth)
            .json(&json!({"station_id":station}))
            .await;
        assert_eq!(prepared.status_code(), 200, "{}", prepared.text());
        let login = server
            .post("/api/auth/login")
            .json(&json!({"username":username,"password":"password123"}))
            .await;
        assert_eq!(login.status_code(), 200, "{}", login.text());
        let login: Value = login.json();
        demos.push((user, format!("Bearer {}", login["access_token"].as_str().unwrap())));
    }
    let (user, demo) = &demos[0];
    sqlx::query("UPDATE stations SET is_started=true WHERE id=$1")
        .bind(station)
        .execute(&pool)
        .await
        .unwrap();
    let private_playlist: Value = server.get("/api/playlists/demo").add_header("Authorization", demo).await.json();
    let other_private: Value = server
        .get("/api/playlists/demo")
        .add_header("Authorization", &demos[1].1)
        .await
        .json();
    assert_ne!(
        private_playlist["id"], other_private["id"],
        "identical private slugs must resolve within each demo account"
    );
    let other: Vec<Value> = server.get("/api/stations").add_header("Authorization", &demos[1].1).await.json();
    let list = server.get("/api/stations").add_header("Authorization", demo).await;
    assert_eq!(list.status_code(), 200, "{}", list.text());
    let list: Vec<Value> = list.json();
    assert_eq!(list.len(), 1);
    let demo_station = list[0]["id"].as_str().unwrap();
    assert_eq!(list[0]["default_mount"], "/configured-radio.mp3");
    assert_eq!(list[0]["id"], source["id"]);
    assert_eq!(list[0]["slug"], source["slug"]);
    assert_eq!(list[0]["id"], other[0]["id"]);
    let started: bool = sqlx::query_scalar("SELECT is_started FROM stations WHERE id=$1")
        .bind(station)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(started, "opening demo must not stop the shared station");
    let demo_slug = list[0]["slug"].clone();
    let settings = server.put(&format!("/api/stations/{demo_station}")).add_header("Authorization", demo)
        .json(&json!({"prebuffer_bytes":32768,"played_limit":200,"default_fade_ms":4000,"transition_mode":"crossfade","autocue_fade_max_ms":6000})).await;
    assert_eq!(settings.status_code(), 200, "{}", settings.text());
    assert_eq!(settings.json::<Value>()["prebuffer_bytes"], 32768);
    assert_eq!(settings.json::<Value>()["default_fade_ms"], 4000);
    assert_eq!(settings.json::<Value>()["slug"], demo_slug);
    for field in ["name", "description"] {
        let response = server
            .put(&format!("/api/stations/{demo_station}"))
            .add_header("Authorization", demo)
            .json(&json!({(field):"forbidden change", "prebuffer_bytes":65536}))
            .await;
        assert_eq!(response.status_code(), 403);
        assert_eq!(response.json::<Value>()["code"], "DEMO_STATION_READONLY");
    }
    let unchanged: Value = server
        .get(&format!("/api/stations/{demo_station}"))
        .add_header("Authorization", demo)
        .await
        .json();
    assert_eq!(unchanged["prebuffer_bytes"], 32768);
    assert_eq!(unchanged["name"], "Real station");
    assert_eq!(unchanged["default_mount"], "/configured-radio.mp3");
    let root: Value = server
        .get(&format!("/api/stations/{station}"))
        .add_header("Authorization", &auth)
        .await
        .json();
    assert_eq!(root["prebuffer_bytes"], 32768);
    assert_eq!(root["default_mount"], "/configured-radio.mp3");
    let settings = server.get("/api/admin/icecast").add_header("Authorization", demo).await;
    assert_eq!(settings.status_code(), 200, "{}", settings.text());
    let settings: Value = settings.json();
    assert_eq!(settings["settings"]["source_password"], "");
    assert_eq!(settings["settings"]["admin_password"], "");
    assert!(settings["settings"]["external_source_pw"].is_null());
    assert!(settings["settings"]["external_admin_pw"].is_null());
    assert_eq!(settings["settings"]["external_url"], "http://example.com:8000/");
    assert!(!settings.to_string().contains("secret"));
    assert_eq!(demo_station, station.to_string());
    server
        .get(&format!("/api/stations/{other_station}"))
        .add_header("Authorization", demo)
        .await
        .assert_status_not_found();
    server
        .get(&format!("/api/stations/{demo_station}"))
        .add_header("Authorization", &demos[1].1)
        .await
        .assert_status_ok();
    let songs: Value = server.get("/api/songs").add_header("Authorization", demo).await.json();
    let songs = songs.as_array().or_else(|| songs["songs"].as_array()).unwrap();
    assert_eq!(songs.len(), 1);
    let copied_song = songs[0]["id"].as_str().unwrap();
    assert_eq!(copied_song, song.to_string());
    assert_eq!(songs[0]["file_path"], source_path);
    let details: Value = server
        .get(&format!("/api/songs/{copied_song}/details"))
        .add_header("Authorization", demo)
        .await
        .json();
    assert_eq!(details["file_path"], source_path);
    let foreign_song = server
        .post(&format!("/api/stations/{demo_station}/queue"))
        .add_header("Authorization", demo)
        .json(&json!({"song_ids":[outside]}))
        .await;
    assert_eq!(foreign_song.status_code(), 400);
    let audio = server
        .get(&format!("/api/songs/{copied_song}/file"))
        .add_header("Authorization", demo)
        .await;
    assert_eq!(audio.status_code(), 200);
    assert_eq!(audio.as_bytes().as_ref(), b"original-audio");
    server
        .get(&format!("/api/songs/{outside}/file"))
        .add_header("Authorization", demo)
        .await
        .assert_status_not_found();
    server.get(&format!("/api/songs/{song}/file")).await.assert_status_unauthorized();
    for (method, path) in [
        ("POST", "/api/stations"),
        ("DELETE", "/api/songs/id"),
        ("GET", "/api/users"),
        ("POST", "/api/admin/icecast/start"),
        ("POST", "/api/admin/icecast/stop"),
        ("POST", "/api/uploads"),
    ] {
        let response = match method {
            "POST" => server.post(path).add_header("Authorization", demo).json(&json!({})).await,
            "DELETE" => server.delete(path).add_header("Authorization", demo).await,
            _ => server.get(path).add_header("Authorization", demo).await,
        };
        assert_eq!(response.status_code(), 403);
        assert_eq!(response.json::<Value>()["code"], "DEMO_RESTRICTED");
    }
    let denied = server
        .patch("/api/admin/icecast")
        .add_header("Authorization", demo)
        .json(&json!({"port":9999}))
        .await;
    assert_eq!(denied.status_code(), 403);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT source_password FROM icecast_settings LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "source-secret"
    );
    let playlist = server
        .post("/api/playlists")
        .add_header("Authorization", demo)
        .json(&json!({"name":"Guest playlist"}))
        .await;
    assert_eq!(playlist.status_code(), 201, "{}", playlist.text());
    let guest_playlist = playlist.json::<Value>()["id"].as_str().unwrap().to_owned();
    let admin_playlists: Vec<Value> = server.get("/api/playlists").add_header("Authorization", &auth).await.json();
    assert!(admin_playlists.is_empty(), "demo playlists stay out of the main account's picker");
    server
        .get(&format!("/api/playlists/{guest_playlist}"))
        .add_header("Authorization", &demos[1].1)
        .await
        .assert_status_not_found();
    let response = server
        .post(&format!("/api/playlists/{guest_playlist}/songs"))
        .add_header("Authorization", demo)
        .json(&json!({"artist_names":["Artist"],"album_selectors":[{"artist":"Artist","album":"Album"}]}))
        .await;
    assert_eq!(response.status_code(), 201, "{}", response.text());
    let entries = response.json::<Vec<Value>>();
    assert_eq!(
        entries.len(),
        1,
        "artist/album expansion must not include songs outside the demo library"
    );
    assert_eq!(entries[0]["song_id"], song.to_string());
    let response = server
        .post(&format!("/api/playlists/{guest_playlist}/add-to-queue/{station}"))
        .add_header("Authorization", demo)
        .await;
    assert_eq!(response.status_code(), 201, "{}", response.text());
    let main_queue: Vec<Value> = server
        .get(&format!("/api/stations/{station}/queue"))
        .add_header("Authorization", &auth)
        .await
        .json();
    assert_eq!(main_queue.len(), 1);
    assert_eq!(main_queue[0]["song_id"], song.to_string());
    let foreign_queue = Uuid::new_v4();
    sqlx::query("INSERT INTO station_queue(id,station_id,song_id,position) VALUES($1,$2,$3,42)")
        .bind(foreign_queue)
        .bind(other_station_id)
        .bind(outside)
        .execute(&pool)
        .await
        .unwrap();
    server
        .put(&format!("/api/stations/{station}/queue/reorder"))
        .add_header("Authorization", demo)
        .json(&json!({"queue_item_ids":[foreign_queue]}))
        .await
        .assert_status_not_found();
    let position: i32 = sqlx::query_scalar("SELECT position FROM station_queue WHERE id=$1")
        .bind(foreign_queue)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(position, 42);
    server
        .post(&format!("/api/playlists/{guest_playlist}/add-to-queue/{other_station}"))
        .add_header("Authorization", demo)
        .await
        .assert_status_not_found();
    let foreign_event = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO station_schedule_events(id,station_id,start_date,start_time,end_time) VALUES($1,$2,'2030-01-01','08:00','09:00')",
    )
    .bind(foreign_event)
    .bind(other_station_id)
    .execute(&pool)
    .await
    .unwrap();
    server
        .delete(&format!("/api/stations/{station}/schedule-events/{foreign_event}"))
        .add_header("Authorization", demo)
        .await
        .assert_status_not_found();
    let auto_fill = format!("/api/stations/{demo_station}/auto-fill");
    let response = server.get(&auto_fill).add_header("Authorization", demo).await;
    assert_eq!(response.json::<Value>()["avoid_artist_repeat"], false);
    for avoid in [true, false] {
        let response = server
            .put(&auto_fill)
            .add_header("Authorization", demo)
            .json(&json!({"avoid_artist_repeat":avoid,"songs_ahead":8}))
            .await;
        assert_eq!(response.status_code(), 200, "{}", response.text());
        assert_eq!(response.json::<Value>()["avoid_artist_repeat"], avoid);
        assert_eq!(response.json::<Value>()["songs_ahead"], 8);
    }
    for (resource, body, update) in [
        (
            "schedule-events",
            json!({"title":"Guest event","start_date":"2030-01-01","start_time":"08:00","end_time":"09:00","source_type":"station_library","auto_dj_mode":"random"}),
            json!({"title":"Updated guest event","auto_dj_avoid_repeat":true,"auto_dj_songs_ahead":9}),
        ),
        (
            "schedules",
            json!({"day_of_week":1,"start_time":"10:00","end_time":"11:00","source_type":"station_library","auto_dj_mode":"random"}),
            json!({"end_time":"12:00","auto_dj_avoid_repeat":true,"auto_dj_songs_ahead":9}),
        ),
    ] {
        let path = format!("/api/stations/{demo_station}/{resource}");
        let response = server.post(&path).add_header("Authorization", demo).json(&body).await;
        assert_eq!(response.status_code(), 201, "{}", response.text());
        let id = response.json::<Value>()["id"].as_str().unwrap().to_owned();
        let response = server
            .put(&format!("{path}/{id}"))
            .add_header("Authorization", demo)
            .json(&update)
            .await;
        assert_eq!(response.status_code(), 200, "{}", response.text());
        assert_eq!(response.json::<Value>()["auto_dj_avoid_repeat"], true);
        assert_eq!(response.json::<Value>()["auto_dj_songs_ahead"], 9);
        server
            .delete(&format!("{path}/{id}"))
            .add_header("Authorization", demo)
            .await
            .assert_status_no_content();
        // Leave a shared entry to verify reset preserves it.
        let response = server.post(&path).add_header("Authorization", demo).json(&body).await;
        assert_eq!(response.status_code(), 201, "{}", response.text());
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM station_schedule_events")
            .fetch_one(&pool)
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM station_schedules")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT avoid_artist_repeat FROM station_auto_fill WHERE station_id=$1")
            .bind(station)
            .fetch_one(&pool)
            .await
            .unwrap()
    );
    let mut socket = server.get_websocket("/api/ws").await.into_websocket().await;
    socket
        .send_json(&json!({"type":"auth","token":demo.strip_prefix("Bearer ").unwrap()}))
        .await;
    let message = ws_json(&mut socket).await;
    assert_eq!(message["type"], "auth_ok");
    socket.send_json(&json!({"type":"subscribe","station_id":other_station})).await;
    let message = ws_json(&mut socket).await;
    assert_eq!(message["type"], "error");
    assert_eq!(message["data"], "unknown station");
    socket.send_json(&json!({"type":"subscribe","station_id":demo_station})).await;
    // Demo and admin observe the very same station queue and lifecycle.
    let mut saw_queue = false;
    for _ in 0..3 {
        let message = ws_json(&mut socket).await;
        assert_eq!(message["station_id"], demo_station);
        if message["type"] == "queue_update" {
            assert!(message.to_string().contains(&song.to_string()));
            saw_queue = true;
            break;
        }
    }
    assert!(saw_queue);
    sqlx::query("UPDATE stations SET is_started=true WHERE id=$1")
        .bind(station)
        .execute(&pool)
        .await
        .unwrap();
    let stopped = server
        .post(&format!("/api/stations/{station}/stream/stop"))
        .add_header("Authorization", demo)
        .await;
    assert_eq!(stopped.status_code(), 200, "{}", stopped.text());
    let started: bool = sqlx::query_scalar("SELECT is_started FROM stations WHERE id=$1")
        .bind(station)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!started, "demo Stop controls the real station");
    sqlx::query("UPDATE stations SET is_started=true WHERE id=$1")
        .bind(station)
        .execute(&pool)
        .await
        .unwrap();
    // Seeds prepared before playlist modes existed must still install.
    sqlx::query(
        "UPDATE demo_sandboxes SET seed=jsonb_set(seed, '{playlists}', \
         (SELECT jsonb_agg(p - 'mode') FROM jsonb_array_elements(seed->'playlists') p)) WHERE user_id=$1",
    )
    .bind(user.parse::<Uuid>().unwrap())
    .execute(&pool)
    .await
    .unwrap();
    let response = server
        .post(&format!("/api/users/{user}/sandbox/reset"))
        .add_header("Authorization", &auth)
        .await;
    assert_eq!(response.status_code(), 200, "{}", response.text());
    let playlists: Vec<Value> = server.get("/api/playlists").add_header("Authorization", demo).await.json();
    assert_eq!(playlists.len(), 1);
    assert_eq!(playlists[0]["name"], "Demo");
    let mode: String = sqlx::query_scalar("SELECT mode FROM playlists WHERE id=$1")
        .bind(playlists[0]["id"].as_str().unwrap().parse::<Uuid>().unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(mode, "standard");
    let restored: Value = server
        .get(&format!("/api/stations/{demo_station}"))
        .add_header("Authorization", demo)
        .await
        .json();
    assert_eq!(restored["default_mount"], "/configured-radio.mp3");
    assert_eq!(restored["prebuffer_bytes"], 32768);
    let started: bool = sqlx::query_scalar("SELECT is_started FROM stations WHERE id=$1")
        .bind(station)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(started, "reset must not stop the real station");
    for resource in ["schedule-events", "schedules"] {
        let items: Vec<Value> = server
            .get(&format!("/api/stations/{demo_station}/{resource}"))
            .add_header("Authorization", demo)
            .await
            .json();
        assert_eq!(items.len(), 1, "reset must not erase shared station schedules");
    }
    let response = server.get(&auto_fill).add_header("Authorization", demo).await;
    assert_eq!(response.json::<Value>()["avoid_artist_repeat"], false);
    assert_eq!(response.json::<Value>()["songs_ahead"], 8);
    let queue: Vec<Value> = server
        .get(&format!("/api/stations/{demo_station}/queue"))
        .add_header("Authorization", demo)
        .await
        .json();
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0]["song_id"], copied_song);
    let details: Value = server
        .get(&format!("/api/songs/{copied_song}/details"))
        .add_header("Authorization", demo)
        .await
        .json();
    assert_eq!(details["file_path"], source_path);
    let audio = server
        .get(&format!("/api/songs/{copied_song}/file"))
        .add_header("Authorization", demo)
        .await;
    assert_eq!(audio.as_bytes().as_ref(), b"original-audio");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pg_namespace WHERE nspname LIKE 'demo_%'")
            .fetch_one(&pool)
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        tokio::fs::read(std::path::Path::new(&config.music_dir).join(source_path))
            .await
            .unwrap(),
        b"original-audio"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM songs")
            .fetch_one(&pool)
            .await
            .unwrap(),
        2
    );
    // Replacing a seed retires its audio without touching other sandboxes.
    let old_library: String = sqlx::query_scalar("SELECT seed->>'library_id' FROM demo_sandboxes WHERE user_id=$1")
        .bind(user.parse::<Uuid>().unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    let old_audio = std::path::PathBuf::from(format!("{}.sandboxes/{user}", config.music_dir))
        .join(&old_library)
        .join(source_path);
    tokio::fs::write(std::path::Path::new(&config.music_dir).join(source_path), b"updated-source-audio")
        .await
        .unwrap();
    let prepared = server
        .post(&format!("/api/users/{user}/sandbox"))
        .add_header("Authorization", &auth)
        .json(&json!({"station_id":station}))
        .await;
    assert_eq!(prepared.status_code(), 200, "{}", prepared.text());
    assert!(!old_audio.exists());
    let fresh: Vec<Value> = server.get("/api/songs").add_header("Authorization", demo).await.json();
    assert_eq!(fresh[0]["file_path"], source_path);
    let fresh_id = fresh[0]["id"].as_str().unwrap();
    let fresh_audio = server
        .get(&format!("/api/songs/{fresh_id}/file"))
        .add_header("Authorization", demo)
        .await;
    assert_eq!(fresh_audio.as_bytes().as_ref(), b"updated-source-audio");
    let other_songs: Vec<Value> = server.get("/api/songs").add_header("Authorization", &demos[1].1).await.json();
    let other_id = other_songs[0]["id"].as_str().unwrap();
    let other_audio = server
        .get(&format!("/api/songs/{other_id}/file"))
        .add_header("Authorization", &demos[1].1)
        .await;
    assert_eq!(other_audio.as_bytes().as_ref(), b"original-audio");
    // Deleting a demo account retires only its private state, never the shared station.
    server
        .delete(&format!("/api/users/{user}"))
        .add_header("Authorization", &auth)
        .await
        .assert_status_no_content();
    let main_station: Value = server
        .get(&format!("/api/stations/{station}"))
        .add_header("Authorization", &auth)
        .await
        .json();
    let started: bool = sqlx::query_scalar("SELECT is_started FROM stations WHERE id=$1")
        .bind(station)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(started, "retiring demo must not stop the real station");
    assert_eq!(main_station["prebuffer_bytes"], 32768);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pg_namespace WHERE nspname LIKE 'demo_%'")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    server
        .get("/api/stations")
        .add_header("Authorization", demo)
        .await
        .assert_status_unauthorized();
    // The demos changed the queue, playlists and playback above. What happens in
    // their sandbox is nobody else's business.
    let recorded: Vec<(String, String)> =
        sqlx::query_as("SELECT DISTINCT username, route FROM audit_log WHERE username <> 'admin' OR token_name IS NOT NULL")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(!recorded.is_empty());
    assert!(recorded.iter().all(|(_, route)| route == "/api/auth/login"), "{recorded:?}");
    // Legacy isolated seeds need explicit re-provisioning, not an accidental
    // match by station name or mount that could grant the wrong station.
    let remaining = &demos[1].0;
    sqlx::query("UPDATE demo_sandboxes SET seed=seed-'station_id' WHERE user_id=$1")
        .bind(remaining.parse::<Uuid>().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    let status: Value = server
        .get(&format!("/api/users/{remaining}/sandbox"))
        .add_header("Authorization", &auth)
        .await
        .json();
    assert_eq!(status["ready"], false);
    let login = server
        .post("/api/auth/login")
        .json(&json!({"username":"demo-two","password":"password123"}))
        .await;
    assert_eq!(login.status_code(), 403);
    assert_eq!(login.json::<Value>()["code"], "DEMO_NOT_READY");
    server
        .post(&format!("/api/users/{remaining}/sandbox"))
        .add_header("Authorization", &auth)
        .json(&json!({"station_id":station}))
        .await
        .assert_status_ok();
}

#[sqlx::test(migrations = "./migrations")]
async fn demo_copies_more_than_1000_station_songs_without_cloning_the_station(pool: PgPool) {
    let config = api_common::test_config();
    tokio::fs::create_dir_all(&config.music_dir).await.unwrap();
    tokio::fs::write(std::path::Path::new(&config.music_dir).join("shared.mp3"), b"audio")
        .await
        .unwrap();
    let server = TestServer::new(api_common::create_test_app_with_config(pool.clone(), config));
    server
        .post("/api/setup/init")
        .json(&json!({"username":"admin","password":"password123"}))
        .await
        .assert_status(axum::http::StatusCode::CREATED);
    let login: Value = server
        .post("/api/auth/login")
        .json(&json!({"username":"admin","password":"password123"}))
        .await
        .json();
    let auth = format!("Bearer {}", login["access_token"].as_str().unwrap());
    let station: Value = server
        .post("/api/stations")
        .add_header("Authorization", &auth)
        .json(&json!({"name":"Large library"}))
        .await
        .json();
    let station_id: Uuid = station["id"].as_str().unwrap().parse().unwrap();
    sqlx::query("INSERT INTO songs(title,file_path) SELECT 'Track '||n, 'shared.mp3' FROM generate_series(1,1001) n")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO station_songs(station_id,song_id) SELECT $1,id FROM songs")
        .bind(station_id)
        .execute(&pool)
        .await
        .unwrap();
    let demo: Value = server
        .post("/api/users")
        .add_header("Authorization", &auth)
        .json(&json!({"username":"demo","password":"password123","role":"demo"}))
        .await
        .json();
    let user = demo["id"].as_str().unwrap();
    let prepared = server
        .post(&format!("/api/users/{user}/sandbox"))
        .add_header("Authorization", &auth)
        .json(&json!({"station_id":station_id}))
        .await;
    assert_eq!(prepared.status_code(), 200, "{}", prepared.text());
    assert_eq!(prepared.json::<Value>()["songs"], 1001);
    let generation: Uuid = sqlx::query_scalar("SELECT generation FROM demo_sandboxes WHERE user_id=$1")
        .bind(user.parse::<Uuid>().unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    let relation: String = sqlx::query_scalar(
        "SELECT c.relkind::text FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname=$1 AND c.relname='stations'",
    )
    .bind(format!("demo_{}", generation.simple()))
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        relation, "v",
        "the sandbox references the real station through a view, never a copied row"
    );
    let station_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM stations").fetch_one(&pool).await.unwrap();
    assert_eq!(station_count, 1);
    let queue_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM station_queue")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        queue_count, 0,
        "provisioning must not populate or otherwise change the shared queue"
    );
}

/// What an update of Surcast leaves behind: a schema without the new tables
/// and a seed without the new columns, but with ones that are gone.
async fn age_sandbox(pool: &PgPool, user: Uuid) {
    let generation: Uuid = sqlx::query_scalar("SELECT generation FROM demo_sandboxes WHERE user_id=$1")
        .bind(user)
        .fetch_one(pool)
        .await
        .unwrap();
    let schema = format!("demo_{}", generation.simple());
    sqlx::raw_sql(&format!("DROP VIEW {schema}.stations; DROP VIEW {schema}.station_mounts"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE demo_sandboxes SET seed = jsonb_set(seed - 'schema_version', '{users}',
             (SELECT jsonb_agg(u - '{display_name,is_active,last_login_at,token_version}'::text[] || '{\"removed_column\": 1}')
              FROM jsonb_array_elements(seed->'users') u)) WHERE user_id=$1",
    )
    .bind(user)
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrations = "./migrations")]
async fn sandboxes_of_an_older_version_still_open_and_reset(pool: PgPool) {
    let config = api_common::test_config();
    tokio::fs::create_dir_all(&config.music_dir).await.unwrap();
    let music = std::path::PathBuf::from(&config.music_dir);
    let sandboxes = format!("{}.sandboxes", config.music_dir);
    tokio::fs::write(music.join("song.mp3"), "la la").await.unwrap();
    let server = TestServer::new(api_common::create_test_app_with_config(pool.clone(), config));
    server
        .post("/api/setup/init")
        .json(&json!({"username":"admin","password":"password123"}))
        .await;
    let login = async |username: &str| {
        let login: Value = server
            .post("/api/auth/login")
            .json(&json!({"username":username,"password":"password123"}))
            .await
            .json();
        format!("Bearer {}", login["access_token"].as_str().unwrap())
    };
    let admin = login("admin").await;
    let mut stations = Vec::new();
    for name in ["Shared", "Other"] {
        let station: Value = server
            .post("/api/stations")
            .add_header("Authorization", &admin)
            .json(&json!({"name":name}))
            .await
            .json();
        stations.push(station["id"].as_str().unwrap().to_owned());
    }
    let song: Uuid = sqlx::query_scalar(
        "WITH s AS (INSERT INTO songs (title, file_path) VALUES ('Song', 'song.mp3') RETURNING id) \
         INSERT INTO station_songs (station_id, song_id) SELECT $1::uuid, id FROM s RETURNING song_id",
    )
    .bind(&stations[0])
    .fetch_one(&pool)
    .await
    .unwrap();
    let user: Value = server
        .post("/api/users")
        .add_header("Authorization", &admin)
        .json(&json!({"username":"demo","password":"password123","role":"demo"}))
        .await
        .json();
    let user: Uuid = user["id"].as_str().unwrap().parse().unwrap();
    server
        .post(&format!("/api/users/{user}/sandbox"))
        .add_header("Authorization", &admin)
        .json(&json!({"station_id":stations[0]}))
        .await
        .assert_status_ok();
    let demo = login("demo").await;

    age_sandbox(&pool, user).await;
    // A restored backup has no copies of the audio either.
    tokio::fs::remove_dir_all(&sandboxes).await.unwrap();
    let open = || server.get("/api/stations").add_header("Authorization", &demo);
    let (first, second, third) = tokio::join!(open(), open(), open());
    for response in [first, second, third] {
        assert_eq!(response.status_code(), 200, "{}", response.text());
        let list: Vec<Value> = response.json();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["default_mount"], "/Shared.mp3");
    }
    let audio = server
        .get(&format!("/api/songs/{song}/file"))
        .add_header("Authorization", &demo)
        .await;
    assert_eq!((audio.status_code(), audio.text().as_str()), (axum::http::StatusCode::OK, "la la"));
    let schemas: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_namespace WHERE nspname LIKE 'demo_%'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(schemas, 1, "the outdated schema is gone");

    age_sandbox(&pool, user).await;
    let reset = server
        .post(&format!("/api/users/{user}/sandbox/reset"))
        .add_header("Authorization", &admin)
        .await;
    assert_eq!(reset.status_code(), 200, "{}", reset.text());
    open().await.assert_status_ok();

    // Mounts of the shared station are visible, but not editable.
    let mounts = format!("/api/stations/{}/mounts", stations[0]);
    let listed: Vec<Value> = server.get(&mounts).add_header("Authorization", &demo).await.json();
    assert_eq!(listed[0]["path"], "/Shared.mp3");
    let mount = format!("{mounts}/{}", listed[0]["id"].as_str().unwrap());
    for refused in [
        server.post(&mounts).add_header("Authorization", &demo).json(&json!({})).await,
        server
            .put(&mount)
            .add_header("Authorization", &demo)
            .json(&json!({"name":"x"}))
            .await,
        server.delete(&mount).add_header("Authorization", &demo).await,
    ] {
        assert_eq!(refused.json::<Value>()["code"], "DEMO_RESTRICTED");
    }
    server
        .get(&format!("/api/stations/{}/mounts", stations[1]))
        .add_header("Authorization", &demo)
        .await
        .assert_status_not_found();
}

/// Everybody can have the password of a demo account.
#[sqlx::test(migrations = "./migrations")]
async fn a_visitor_who_never_sends_the_body_holds_up_nobody(pool: PgPool) {
    let config = api_common::test_config();
    tokio::fs::create_dir_all(&config.music_dir).await.unwrap();
    let server = TestServer::builder()
        .http_transport()
        .build(api_common::create_test_app_with_config(pool.clone(), config));
    server
        .post("/api/setup/init")
        .json(&json!({"username":"admin","password":"password123"}))
        .await;
    let login = async |username: &str| {
        let login: Value = server
            .post("/api/auth/login")
            .json(&json!({"username":username,"password":"password123"}))
            .await
            .json();
        format!("Bearer {}", login["access_token"].as_str().unwrap())
    };
    let admin = login("admin").await;
    let station: Value = server
        .post("/api/stations")
        .add_header("Authorization", &admin)
        .json(&json!({"name":"Shared"}))
        .await
        .json();
    let user: Value = server
        .post("/api/users")
        .add_header("Authorization", &admin)
        .json(&json!({"username":"demo","password":"password123","role":"demo"}))
        .await
        .json();
    let sandbox = format!("/api/users/{}/sandbox", user["id"].as_str().unwrap());
    server
        .post(&sandbox)
        .add_header("Authorization", &admin)
        .json(&json!({"station_id":station["id"]}))
        .await
        .assert_status_ok();
    let demo = login("demo").await;

    let address = server.server_address().unwrap();
    let address = (address.host_str().unwrap(), address.port().unwrap());
    let mut stuck = tokio::net::TcpStream::connect(address).await.unwrap();
    let headers = format!(
        "POST /api/playlists HTTP/1.1\r\nHost: radio.test\r\nAuthorization: {demo}\r\nContent-Type: application/json\r\n\
         Content-Length: 20\r\nExpect: 100-continue\r\n\r\n"
    );
    stuck.write_all(headers.as_bytes()).await.unwrap();
    // The server asks for the body once it reads it.
    let mut answer = [0; 12];
    stuck.read_exact(&mut answer).await.unwrap();
    assert_eq!(&answer, b"HTTP/1.1 100");

    let limit = std::time::Duration::from_secs(5);
    let other = async { server.get("/api/stations").add_header("Authorization", &demo).await };
    let other = tokio::time::timeout(limit, other).await.expect("another visitor has to wait");
    assert_eq!(other.status_code(), 200, "{}", other.text());
    let reset = format!("{sandbox}/reset");
    let reset = async { server.post(&reset).add_header("Authorization", &admin).await };
    let reset = tokio::time::timeout(limit * 6, reset).await.expect("the reset has to wait");
    assert_eq!(reset.status_code(), 200, "{}", reset.text());
}

#[sqlx::test(migrations = "./migrations")]
async fn a_sandbox_stays_whole_while_the_queue_of_its_station_changes(pool: PgPool) {
    let config = api_common::test_config();
    tokio::fs::create_dir_all(&config.music_dir).await.unwrap();
    let options = pool.connect_options().as_ref().clone().options([("lock_timeout", "100ms")]);
    let impatient = sqlx::postgres::PgPoolOptions::new().connect_with(options).await.unwrap();
    let server = TestServer::new(api_common::create_test_app_with_config(impatient.clone(), config));
    server
        .post("/api/setup/init")
        .json(&json!({"username":"admin","password":"password123"}))
        .await;
    let login: Value = server
        .post("/api/auth/login")
        .json(&json!({"username":"admin","password":"password123"}))
        .await
        .json();
    let admin = format!("Bearer {}", login["access_token"].as_str().unwrap());
    let station: Value = server
        .post("/api/stations")
        .add_header("Authorization", &admin)
        .json(&json!({"name":"Shared"}))
        .await
        .json();
    let user: Value = server
        .post("/api/users")
        .add_header("Authorization", &admin)
        .json(&json!({"username":"demo","password":"password123","role":"demo"}))
        .await
        .json();
    let account = format!("/api/users/{}", user["id"].as_str().unwrap());
    server
        .post(&format!("{account}/sandbox"))
        .add_header("Authorization", &admin)
        .json(&json!({"station_id":station["id"]}))
        .await
        .assert_status_ok();
    // The sandbox, its schemas, its playlists and the account.
    let state = async || -> (Option<Uuid>, i64, i64, i64) {
        sqlx::query_as(
            "SELECT (SELECT generation FROM demo_sandboxes), (SELECT count(*) FROM pg_namespace WHERE nspname LIKE 'demo_%'),
                    (SELECT count(*) FROM playlists), (SELECT count(*) FROM users WHERE role = 'demo')",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let before = state().await;
    assert!(before.0.is_some());
    assert_eq!((before.1, before.2, before.3), (1, 1, 1));

    // The change or the deletion itself is refused.
    let unknown = server
        .put(&account)
        .add_header("Authorization", &admin)
        .json(&json!({"role":"user","role_ids":[Uuid::new_v4()]}))
        .await;
    assert_eq!(unknown.status_code(), 404, "{}", unknown.text());
    assert_eq!(state().await, before);
    let mut import = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM users WHERE role = 'demo' FOR KEY SHARE")
        .execute(&mut *import)
        .await
        .unwrap();
    let deleted = server.delete(&account).add_header("Authorization", &admin).await;
    assert_eq!(deleted.status_code(), 409, "{}", deleted.text());
    assert_eq!(state().await, before);
    import.rollback().await.unwrap();

    let mut refill = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(station["id"].as_str().unwrap())
        .execute(&mut *refill)
        .await
        .unwrap();
    let reset = server
        .post(&format!("{account}/sandbox/reset"))
        .add_header("Authorization", &admin)
        .await;
    assert_eq!(
        (reset.status_code().as_u16(), &reset.json::<Value>()["code"]),
        (409, &json!("CONFLICT"))
    );
    assert_eq!(state().await, before);
    let changed = server
        .put(&account)
        .add_header("Authorization", &admin)
        .json(&json!({"role":"user"}))
        .await;
    assert_eq!(
        (changed.status_code().as_u16(), &changed.json::<Value>()["code"]),
        (409, &json!("CONFLICT"))
    );
    assert_eq!(state().await, before);
    let deleted = server.delete(&account).add_header("Authorization", &admin).await;
    assert_eq!(
        (deleted.status_code().as_u16(), &deleted.json::<Value>()["code"]),
        (409, &json!("CONFLICT"))
    );
    assert_eq!(state().await, before);

    refill.rollback().await.unwrap();
    server
        .put(&account)
        .add_header("Authorization", &admin)
        .json(&json!({"role":"user"}))
        .await
        .assert_status_ok();
    assert_eq!(state().await, (None, 0, 0, 0));
    impatient.close().await;
}

#[sqlx::test(migrations = "./migrations")]
async fn turning_a_demo_account_into_a_user_retires_its_sandbox(pool: PgPool) {
    let config = api_common::test_config();
    tokio::fs::create_dir_all(&config.music_dir).await.unwrap();
    let server = TestServer::new(api_common::create_test_app_with_config(pool.clone(), config));
    server
        .post("/api/setup/init")
        .json(&json!({"username":"admin","password":"password123"}))
        .await;
    let login = async |username: &str| -> String {
        let response = server
            .post("/api/auth/login")
            .json(&json!({"username":username,"password":"password123"}))
            .await;
        assert_eq!(response.status_code(), 200, "{}", response.text());
        format!("Bearer {}", response.json::<Value>()["access_token"].as_str().unwrap())
    };
    let auth = login("admin").await;
    let station: Value = server
        .post("/api/stations")
        .add_header("Authorization", &auth)
        .json(&json!({"name":"Shared"}))
        .await
        .json();
    let user: Value = server
        .post("/api/users")
        .add_header("Authorization", &auth)
        .json(&json!({"username":"demo","password":"password123","role":"demo"}))
        .await
        .json();
    let user = user["id"].as_str().unwrap();
    let prepared = server
        .post(&format!("/api/users/{user}/sandbox"))
        .add_header("Authorization", &auth)
        .json(&json!({"station_id":station["id"]}))
        .await;
    assert_eq!(prepared.status_code(), 200, "{}", prepared.text());
    let demo = login("demo").await;
    let stations: Vec<Value> = server.get("/api/stations").add_header("Authorization", &demo).await.json();
    assert_eq!(stations.len(), 1);
    // The allowlist keeps accounts of their own out of reach for visitors.
    let refused = server
        .post("/api/account/sign-out-everywhere")
        .add_header("Authorization", &demo)
        .await;
    assert_eq!(refused.json::<Value>()["code"], "DEMO_RESTRICTED");
    let refused = server.get("/api/account/sessions").add_header("Authorization", &demo).await;
    assert_eq!(refused.json::<Value>()["code"], "DEMO_RESTRICTED");
    // Many visitors share the account. Signing out ends only their own session.
    let visitor = login("demo").await;
    let signed_out = server.post("/api/auth/sign-out").add_header("Authorization", &visitor).await;
    assert_eq!(signed_out.status_code(), 204, "{}", signed_out.text());
    let stations = server.get("/api/stations").add_header("Authorization", &visitor).await;
    assert_eq!(stations.status_code(), 401);

    server
        .put(&format!("/api/users/{user}"))
        .add_header("Authorization", &auth)
        .json(&json!({"role":"user"}))
        .await
        .assert_status_ok();
    let left: i64 = sqlx::query_scalar("SELECT (SELECT count(*) FROM demo_sandboxes) + (SELECT count(*) FROM pg_namespace WHERE nspname LIKE 'demo_%') + (SELECT count(*) FROM playlists)")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0, "sandbox, schema and playlist copies are gone");
    // The same session now has the rights of a user without roles.
    let stations: Vec<Value> = server.get("/api/stations").add_header("Authorization", &demo).await.json();
    assert!(stations.is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn sandboxes_split_the_credits_of_their_songs(pool: PgPool) {
    let config = api_common::test_config();
    tokio::fs::create_dir_all(&config.music_dir).await.unwrap();
    for file in ["one.mp3", "two.mp3"] {
        tokio::fs::write(std::path::Path::new(&config.music_dir).join(file), file)
            .await
            .unwrap();
    }
    let server = TestServer::new(api_common::create_test_app_with_config(pool.clone(), config));
    server
        .post("/api/setup/init")
        .json(&json!({"username":"admin","password":"password123"}))
        .await;
    let login = async |username: &str| {
        let login: Value = server
            .post("/api/auth/login")
            .json(&json!({"username":username,"password":"password123"}))
            .await
            .json();
        format!("Bearer {}", login["access_token"].as_str().unwrap())
    };
    let admin = login("admin").await;
    let station: Value = server
        .post("/api/stations")
        .add_header("Authorization", &admin)
        .json(&json!({"name":"Shared"}))
        .await
        .json();
    sqlx::query(
        "WITH s AS (INSERT INTO songs (title, file_path, artist, artists, artists_source) VALUES
             ('One', 'one.mp3', 'Oliver Heldens / Hi-Lo', '{}', 'pending'),
             ('Two', 'two.mp3', 'Kasia & Basia', '{Kasia,Basia}', 'text') RETURNING id)
         INSERT INTO station_songs (station_id, song_id) SELECT $1::uuid, id FROM s",
    )
    .bind(station["id"].as_str().unwrap())
    .execute(&pool)
    .await
    .unwrap();
    let user: Value = server
        .post("/api/users")
        .add_header("Authorization", &admin)
        .json(&json!({"username":"demo","password":"password123","role":"demo"}))
        .await
        .json();
    let user = user["id"].as_str().unwrap();
    let sandbox = format!("/api/users/{user}/sandbox");
    server
        .post(&sandbox)
        .add_header("Authorization", &admin)
        .json(&json!({"station_id":station["id"]}))
        .await
        .assert_status_ok();
    let demo = login("demo").await;
    let artists = async || {
        let page = server.get("/api/songs/artists").add_header("Authorization", &demo).await;
        assert_eq!(page.status_code(), 200, "{}", page.text());
        let page: Value = page.json();
        let names = page["artists"].as_array().unwrap().iter();
        names.map(|artist| artist["name"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(artists().await, ["Basia", "Hi-Lo", "Kasia", "Oliver Heldens"]);

    let saved = server
        .put("/api/admin/artist-names")
        .add_header("Authorization", &admin)
        .json(&json!({"names":["Kasia & Basia"]}))
        .await;
    assert_eq!(saved.status_code(), 200, "{}", saved.text());
    assert_eq!(saved.json::<Value>()["changed_songs"], 1, "songs of sandboxes are not counted");
    let corrected = ["Hi-Lo", "Kasia & Basia", "Oliver Heldens"];
    assert_eq!(artists().await, corrected);

    // The seed still has the lists of before.
    server
        .post(&format!("{sandbox}/reset"))
        .add_header("Authorization", &admin)
        .await
        .assert_status_ok();
    assert_eq!(artists().await, corrected);

    // One from before there were any.
    sqlx::query(
        "UPDATE demo_sandboxes SET seed = jsonb_set(seed - 'schema_version', '{songs}',
             (SELECT jsonb_agg(s - '{artists,artists_source}'::text[]) FROM jsonb_array_elements(seed->'songs') s))",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(artists().await, corrected);
}
