mod api_common;

use axum_test::TestServer;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

async fn setup_with_station(pool: PgPool) -> (TestServer, String, Uuid) {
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

    let station_resp = server
        .post("/api/stations")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Schedule Station"}))
        .await;
    let station_id: Uuid = station_resp.json::<serde_json::Value>()["id"].as_str().unwrap().parse().unwrap();

    (server, token, station_id)
}

#[sqlx::test(migrations = "./migrations")]
async fn test_create_schedule_event_returns_201(pool: PgPool) {
    let (server, token, station_id) = setup_with_station(pool).await;

    let resp = server
        .post(&format!("/api/stations/{station_id}/schedule-events"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({
            "title": "Morning Show",
            "start_date": "2025-01-01",
            "start_time": "08:00",
            "end_time": "10:00",
            "source_type": "station_library"
        }))
        .await;
    assert_eq!(resp.status_code(), 201);
    let body = resp.json::<serde_json::Value>();
    assert_eq!(body["title"].as_str().unwrap(), "Morning Show");
    assert_eq!(body["source_type"].as_str().unwrap(), "station_library");
}

#[sqlx::test(migrations = "./migrations")]
async fn test_list_schedule_events_returns_200(pool: PgPool) {
    let (server, token, station_id) = setup_with_station(pool).await;

    let create_resp = server
        .post(&format!("/api/stations/{station_id}/schedule-events"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({
            "title": "Event 1",
            "start_date": "2025-01-01",
            "start_time": "08:00",
            "end_time": "10:00",
            "source_type": "station_library"
        }))
        .await;
    assert_eq!(create_resp.status_code(), 201);

    let resp = server
        .get(&format!("/api/stations/{station_id}/schedule-events"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 200);
    let list = resp.json::<Vec<serde_json::Value>>();
    assert!(!list.is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn test_create_then_list_then_update_then_delete(pool: PgPool) {
    let (server, token, station_id) = setup_with_station(pool).await;

    let create_resp = server
        .post(&format!("/api/stations/{station_id}/schedule-events"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({
            "title": "My Event",
            "start_date": "2025-06-01",
            "start_time": "14:00",
            "end_time": "16:00",
            "source_type": "station_library"
        }))
        .await;
    assert_eq!(create_resp.status_code(), 201);
    let event_id: Uuid = create_resp.json::<serde_json::Value>()["id"].as_str().unwrap().parse().unwrap();

    let list_resp = server
        .get(&format!("/api/stations/{station_id}/schedule-events"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(list_resp.status_code(), 200);
    let list = list_resp.json::<Vec<serde_json::Value>>();
    assert!(list.iter().any(|e| e["id"].as_str().unwrap() == event_id.to_string()));

    let update_resp = server
        .put(&format!("/api/stations/{station_id}/schedule-events/{event_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"title": "Updated Event"}))
        .await;
    assert_eq!(update_resp.status_code(), 200);
    assert_eq!(update_resp.json::<serde_json::Value>()["title"].as_str().unwrap(), "Updated Event");

    let delete_resp = server
        .delete(&format!("/api/stations/{station_id}/schedule-events/{event_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(delete_resp.status_code(), 204);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_create_schedule_returns_201(pool: PgPool) {
    let (server, token, station_id) = setup_with_station(pool).await;

    let resp = server
        .post(&format!("/api/stations/{station_id}/schedules"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({
            "day_of_week": 1,
            "start_time": "09:00",
            "end_time": "17:00",
            "source_type": "station_library"
        }))
        .await;
    assert_eq!(resp.status_code(), 201);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_list_schedules_returns_200(pool: PgPool) {
    let (server, token, station_id) = setup_with_station(pool).await;

    server
        .post(&format!("/api/stations/{station_id}/schedules"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({
            "day_of_week": 1,
            "start_time": "09:00",
            "end_time": "17:00",
            "source_type": "station_library"
        }))
        .await;

    let resp = server
        .get(&format!("/api/stations/{station_id}/schedules"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 200);
    let schedules = resp.json::<Vec<serde_json::Value>>();
    assert!(!schedules.is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn test_update_schedule_returns_200(pool: PgPool) {
    let (server, token, station_id) = setup_with_station(pool).await;

    let resp = server
        .post(&format!("/api/stations/{station_id}/schedules"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({
            "day_of_week": 1,
            "start_time": "09:00",
            "end_time": "17:00",
            "source_type": "station_library"
        }))
        .await;
    let schedule_id = resp.json::<serde_json::Value>()["id"].as_str().unwrap().to_string();

    let resp = server
        .put(&format!("/api/stations/{station_id}/schedules/{schedule_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"start_time": "10:00", "end_time": "18:00"}))
        .await;
    assert_eq!(resp.status_code(), 200);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_delete_schedule_returns_204(pool: PgPool) {
    let (server, token, station_id) = setup_with_station(pool).await;

    let resp = server
        .post(&format!("/api/stations/{station_id}/schedules"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({
            "day_of_week": 1,
            "start_time": "09:00",
            "end_time": "17:00",
            "source_type": "station_library"
        }))
        .await;
    let schedule_id = resp.json::<serde_json::Value>()["id"].as_str().unwrap().to_string();

    let resp = server
        .delete(&format!("/api/stations/{station_id}/schedules/{schedule_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert!(resp.status_code() == 204 || resp.status_code() == 200);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_get_auto_fill_returns_200(pool: PgPool) {
    let (server, token, station_id) = setup_with_station(pool).await;

    let resp = server
        .get(&format!("/api/stations/{station_id}/auto-fill"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 200);
    assert_eq!(resp.json::<serde_json::Value>()["avoid_artist_repeat"], false);
}

#[sqlx::test(migrations = "./migrations")]
async fn artist_repeat_defaults_off_without_overwriting_saved_preferences(pool: PgPool) {
    let (server, token, station_id) = setup_with_station(pool.clone()).await;
    let path = format!("/api/stations/{station_id}/auto-fill");
    // The database default for newly created stations is off too.
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT avoid_artist_repeat FROM station_auto_fill WHERE station_id=$1")
            .bind(station_id)
            .fetch_one(&pool)
            .await
            .unwrap()
    );
    sqlx::query("DELETE FROM station_auto_fill WHERE station_id=$1")
        .bind(station_id)
        .execute(&pool)
        .await
        .unwrap();
    let response = server.get(&path).add_header("Authorization", &format!("Bearer {token}")).await;
    assert_eq!(response.json::<serde_json::Value>()["avoid_artist_repeat"], false);
    for (body, expected) in [
        (json!({"songs_ahead":7}), false),
        (json!({"avoid_artist_repeat":true}), true),
        (json!({"songs_ahead":8}), true),
    ] {
        let response = server
            .put(&path)
            .add_header("Authorization", &format!("Bearer {token}"))
            .json(&body)
            .await;
        assert_eq!(response.status_code(), 200);
        assert_eq!(response.json::<serde_json::Value>()["avoid_artist_repeat"], expected);
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn test_update_auto_fill_returns_200(pool: PgPool) {
    let (server, token, station_id) = setup_with_station(pool).await;

    let resp = server
        .put(&format!("/api/stations/{station_id}/auto-fill"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({
            "enabled": true,
            "mode": "random",
            "source_type": "station_library",
            "avoid_artist_repeat": true,
            "min_song_gap": 3,
            "songs_ahead": 5
        }))
        .await;
    assert!(resp.status_code() == 200 || resp.status_code() == 201);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_trigger_auto_fill_returns_200(pool: PgPool) {
    let (server, token, station_id) = setup_with_station(pool).await;

    let resp = server
        .post(&format!("/api/stations/{station_id}/auto-fill/trigger"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert!(resp.status_code() == 200 || resp.status_code() == 202);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_create_overlapping_events_returns_409(pool: PgPool) {
    let (server, token, station_id) = setup_with_station(pool).await;

    let first = server
        .post(&format!("/api/stations/{station_id}/schedule-events"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({
            "title": "First Event",
            "start_date": "2025-01-01",
            "start_time": "08:00",
            "end_time": "10:00",
            "source_type": "station_library"
        }))
        .await;
    assert_eq!(first.status_code(), 201);

    let resp = server
        .post(&format!("/api/stations/{station_id}/schedule-events"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({
            "title": "Overlapping Event",
            "start_date": "2025-01-01",
            "start_time": "09:00",
            "end_time": "11:00",
            "source_type": "station_library"
        }))
        .await;
    assert_eq!(resp.status_code(), 409);
}

struct Api {
    server: TestServer,
    token: String,
    base: String,
}

impl Api {
    async fn new(pool: PgPool) -> (Self, Uuid) {
        let (server, token, station_id) = setup_with_station(pool).await;
        let base = format!("/api/stations/{station_id}");
        (Self { server, token, base }, station_id)
    }

    async fn call(&self, method: axum::http::Method, path: &str, body: serde_json::Value) -> (u16, serde_json::Value) {
        let response = self
            .server
            .method(method, &format!("{}{path}", self.base))
            .add_header("Authorization", &format!("Bearer {}", self.token))
            .json(&body)
            .await;
        let status = response.status_code().as_u16();
        (status, serde_json::from_str(&response.text()).unwrap_or_default())
    }

    async fn post(&self, path: &str, body: serde_json::Value) -> (u16, serde_json::Value) {
        self.call(axum::http::Method::POST, path, body).await
    }

    async fn put(&self, path: &str, body: serde_json::Value) -> (u16, serde_json::Value) {
        self.call(axum::http::Method::PUT, path, body).await
    }

    async fn get(&self, path: &str) -> serde_json::Value {
        self.call(axum::http::Method::GET, path, json!(null)).await.1
    }

    async fn delete(&self, path: &str) -> (u16, serde_json::Value) {
        self.call(axum::http::Method::DELETE, path, json!(null)).await
    }
}

fn code((status, body): &(u16, serde_json::Value)) -> (u16, &str) {
    (*status, body["code"].as_str().unwrap_or_default())
}

async fn insert_playlist(pool: &PgPool, name: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO playlists (name, created_by) VALUES ($1, (SELECT id FROM users LIMIT 1)) RETURNING id")
        .bind(name)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn insert_jingle_set(pool: &PgPool, station_id: Uuid) -> Uuid {
    sqlx::query_scalar("INSERT INTO station_jingle_sets (station_id, name) VALUES ($1, 'Station IDs') RETURNING id")
        .bind(station_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn clocks_are_saved_as_a_whole_and_validated(pool: PgPool) {
    let (api, station_id) = Api::new(pool.clone()).await;
    let playlist = insert_playlist(&pool, "Hits").await;
    let set = insert_jingle_set(&pool, station_id).await;
    let hits = json!({"source_type": "playlist", "playlist_id": playlist, "count": 2, "mode": "oldest"});
    let jingle = json!({"source_type": "jingle_set", "jingle_set_id": set});
    let (status, clock) = api.post("/clocks", json!({"name": " Prime time ", "items": [hits, jingle]})).await;
    assert_eq!(status, 201, "{clock}");
    assert_eq!(clock["name"], "Prime time");
    assert_eq!(clock["items"][0]["playlist_name"], "Hits");
    assert_eq!(clock["items"][0]["count"], 2);
    assert_eq!(clock["items"][0]["mode"], "oldest");
    assert_eq!(clock["items"][1]["jingle_set_name"], "Station IDs");
    assert_eq!(clock["items"][1]["count"], 1);
    assert_eq!(api.get("/clocks").await, json!([clock]));

    for (name, items) in [
        ("", json!([hits])),
        ("No items", json!([])),
        ("Only jingles", json!([jingle])),
        ("Too many", json!([{"source_type": "station_library", "count": 51}])),
        ("No playlist", json!([{"source_type": "playlist"}])),
        ("Two sources", json!([{"source_type": "station_library", "playlist_id": playlist}])),
        (
            "Unknown playlist",
            json!([{"source_type": "playlist", "playlist_id": Uuid::new_v4()}]),
        ),
        (
            "Unknown set",
            json!([hits, {"source_type": "jingle_set", "jingle_set_id": Uuid::new_v4()}]),
        ),
    ] {
        let refused = api.post("/clocks", json!({"name": name, "items": items})).await;
        assert_eq!(code(&refused), (400, "CLOCK_INVALID"), "{name}");
    }
    let taken = api.post("/clocks", json!({"name": "Prime time", "items": [hits]})).await;
    assert_eq!(code(&taken), (409, "CLOCK_NAME_TAKEN"));

    let path = format!("/clocks/{}", clock["id"].as_str().unwrap());
    let (status, renamed) = api
        .put(&path, json!({"name": "Night", "items": [{"source_type": "global_library"}]}))
        .await;
    assert_eq!(status, 200, "{renamed}");
    assert_eq!(renamed["items"].as_array().unwrap().len(), 1);
    assert_eq!(api.get("/clocks").await, json!([renamed]));
}

#[sqlx::test(migrations = "./migrations")]
async fn a_clock_in_use_cannot_be_deleted(pool: PgPool) {
    let (api, _) = Api::new(pool.clone()).await;
    let (_, clock) = api
        .post("/clocks", json!({"name": "Day", "items": [{"source_type": "station_library"}]}))
        .await;
    let clock_id = clock["id"].as_str().unwrap();
    let path = format!("/clocks/{clock_id}");
    let slot = |day: i32| json!({"day_of_week": day, "start_time": "09:00", "end_time": "10:00", "source_type": "clock"});

    let missing = api.post("/schedules", slot(1)).await;
    assert_eq!(code(&missing), (400, "CLOCK_INVALID"));

    let mut with_clock = slot(1);
    with_clock["clock_id"] = json!(clock_id);
    with_clock["start_mode"] = json!("exact");
    let (status, schedule) = api.post("/schedules", with_clock).await;
    assert_eq!(status, 201, "{schedule}");
    assert_eq!(
        (&schedule["clock_id"], &schedule["clock_name"], &schedule["start_mode"]),
        (&json!(clock_id), &json!("Day"), &json!("exact"))
    );
    assert_eq!(code(&api.delete(&path).await), (409, "CLOCK_IN_USE"));

    // Another source lets go of the clock and keeps the start mode.
    let schedule_path = format!("/schedules/{}", schedule["id"].as_str().unwrap());
    let (_, changed) = api.put(&schedule_path, json!({"source_type": "station_library"})).await;
    assert_eq!((&changed["clock_id"], &changed["start_mode"]), (&json!(null), &json!("exact")));

    let event = json!({
        "start_date": "2030-01-01", "start_time": "09:00", "end_time": "10:00",
        "source_type": "clock", "clock_id": clock_id, "start_mode": "next"
    });
    let (status, event) = api.post("/schedule-events", event).await;
    assert_eq!(status, 201, "{event}");
    assert_eq!((&event["clock_name"], &event["start_mode"]), (&json!("Day"), &json!("next")));
    assert_eq!(code(&api.delete(&path).await), (409, "CLOCK_IN_USE"));
    let event_path = format!("/schedule-events/{}", event["id"].as_str().unwrap());
    assert_eq!(api.delete(&event_path).await.0, 204);

    let (status, auto_fill) = api
        .put(
            "/auto-fill",
            json!({"source_type": "clock", "clock_id": clock_id, "artist_separation_minutes": 60}),
        )
        .await;
    assert_eq!(status, 200, "{auto_fill}");
    assert_eq!(
        (&auto_fill["clock_name"], &auto_fill["artist_separation_minutes"]),
        (&json!("Day"), &json!(60))
    );
    assert_eq!(code(&api.delete(&path).await), (409, "CLOCK_IN_USE"));

    let (_, auto_fill) = api
        .put("/auto-fill", json!({"source_type": "station_library", "mode": "shuffle"}))
        .await;
    assert_eq!(
        (&auto_fill["clock_id"], &auto_fill["mode"], &auto_fill["artist_separation_minutes"]),
        (&json!(null), &json!("shuffle"), &json!(60))
    );
    assert_eq!(api.delete(&path).await.0, 204);
    assert_eq!(api.put("/auto-fill", json!({"song_separation_minutes": 10081})).await.0, 400);
}

#[sqlx::test(migrations = "./migrations")]
async fn rotations_are_validated_and_ordered(pool: PgPool) {
    let (api, _) = Api::new(pool.clone()).await;
    let playlist = insert_playlist(&pool, "Power").await;
    let rotation = |name: &str| json!({"playlist_id": playlist, "name": name, "pace": "songs", "every": 4});
    let mut ids = Vec::new();
    for name in ["A", "B", "C"] {
        let (status, created) = api.post("/rotations", rotation(name)).await;
        assert_eq!(status, 201, "{created}");
        assert_eq!(created["playlist_name"], "Power");
        ids.push(created["id"].clone());
    }
    for (field, value) in [
        ("every", json!(0)),
        ("every", json!(1441)),
        ("minute_of_hour", json!(60)),
        ("days", json!([1, 1])),
        ("days", json!([7])),
        ("window_start", json!("10:00:00")),
        ("playlist_id", json!(Uuid::new_v4())),
    ] {
        let mut body = rotation("Bad");
        body[field] = value.clone();
        let refused = api.post("/rotations", body).await;
        assert_eq!(code(&refused), (400, "ROTATION_INVALID"), "{field} {value}");
    }

    let path = format!("/rotations/{}", ids[0].as_str().unwrap());
    let hourly = json!({
        "playlist_id": playlist, "name": "News", "enabled": false, "pace": "hourly", "minute_of_hour": 58,
        "days": [0, 4], "window_start": "22:00:00", "window_end": "02:00:00", "mode": "sequential"
    });
    let (status, changed) = api.put(&path, hourly.clone()).await;
    assert_eq!(status, 200, "{changed}");
    for (field, value) in hourly.as_object().unwrap() {
        assert_eq!(&changed[field], value, "{field}");
    }

    let order = json!([ids[2], ids[0], ids[1]]);
    let (status, _) = api.put("/rotations/order", json!({"rotation_ids": order})).await;
    assert_eq!(status, 200);
    let listed = api.get("/rotations").await;
    let listed: Vec<_> = listed.as_array().unwrap().iter().map(|rotation| rotation["id"].clone()).collect();
    assert_eq!(json!(listed), order);
    for incomplete in [
        json!([ids[0], ids[1]]),
        json!([ids[0], ids[1], ids[1]]),
        json!([ids[0], ids[1], Uuid::new_v4()]),
    ] {
        let refused = api.put("/rotations/order", json!({"rotation_ids": incomplete})).await;
        assert_eq!(code(&refused), (400, "ROTATION_INVALID"));
    }
    assert_eq!(api.delete(&path).await.0, 204);
    assert_eq!(api.delete(&path).await.0, 404);
}

#[sqlx::test(migrations = "./migrations")]
async fn null_clears_a_field_and_an_absent_one_stays(pool: PgPool) {
    let (api, _) = Api::new(pool.clone()).await;
    let playlist = insert_playlist(&pool, "Show").await;
    let (status, event) = api
        .post(
            "/schedule-events",
            json!({
                "title": "Show", "start_date": "2030-01-07", "start_time": "09:00", "end_time": "10:00",
                "source_type": "playlist", "playlist_id": playlist, "auto_dj_mode": "random", "auto_dj_songs_ahead": 3,
                "recurrence_type": "custom_days", "recurrence_days": [0, 2], "recurrence_count": 5, "recurrence_end_date": "2030-12-31"
            }),
        )
        .await;
    assert_eq!(status, 201, "{event}");
    let path = format!("/schedule-events/{}", event["id"].as_str().unwrap());

    let (status, kept) = api.put(&path, json!({"recurrence_days": [1, 3]})).await;
    assert_eq!(status, 200, "{kept}");
    let mut expected = event.clone();
    expected["recurrence_days"] = json!([1, 3]);
    assert_eq!(kept, expected);

    let cleared = [
        "title",
        "auto_dj_mode",
        "auto_dj_songs_ahead",
        "recurrence_count",
        "recurrence_end_date",
    ];
    let nulls: serde_json::Map<_, _> = cleared.iter().map(|field| ((*field).to_owned(), json!(null))).collect();
    let (status, changed) = api.put(&path, json!(nulls)).await;
    assert_eq!(status, 200, "{changed}");
    for field in cleared {
        expected[field] = json!(null);
    }
    assert_eq!(changed, expected);
}

#[sqlx::test(migrations = "./migrations")]
async fn unknown_ids_and_absurd_numbers_are_refused_not_saved(pool: PgPool) {
    let (mut api, _) = Api::new(pool.clone()).await;
    let playlist = insert_playlist(&pool, "Hits").await;
    let slot = |program: serde_json::Value| {
        let mut slot = json!({"day_of_week": 1, "start_date": "2030-01-01", "start_time": "09:00", "end_time": "10:00",
            "source_type": "station_library"});
        slot.as_object_mut().unwrap().extend(program.as_object().unwrap().clone());
        slot
    };
    let unknown = Uuid::new_v4();
    for path in ["/schedules", "/schedule-events"] {
        let missing = api
            .post(path, slot(json!({"source_type": "playlist", "playlist_id": unknown})))
            .await;
        assert_eq!(code(&missing), (404, "NOT_FOUND"), "{path}");
        for wrong in [
            json!({"auto_dj_songs_ahead": 1_000_000}),
            json!({"auto_dj_songs_ahead": -1}),
            json!({"auto_dj_min_gap": -1}),
        ] {
            assert_eq!(api.post(path, slot(wrong.clone())).await.0, 400, "{path} {wrong}");
        }
    }
    let missing = api.put("/auto-fill", json!({"source_playlist_id": unknown})).await;
    assert_eq!(code(&missing), (404, "NOT_FOUND"));
    for wrong in [json!({"songs_ahead": 1_000_000}), json!({"min_song_gap": -1})] {
        assert_eq!(api.put("/auto-fill", wrong.clone()).await.0, 400, "{wrong}");
    }
    let missing = api.post("/auto-fill/playlists", json!({"playlist_id": unknown})).await;
    assert_eq!(code(&missing), (404, "NOT_FOUND"));
    for weight in [-1, i32::MAX] {
        let entry = json!({"playlist_id": playlist, "weight": weight});
        assert_eq!(api.post("/auto-fill/playlists", entry).await.0, 400, "{weight}");
    }

    // The slug works like the id, and a station that is gone is not found.
    api.base = "/api/stations/schedule-station".into();
    let (status, schedule) = api.post("/schedules", slot(json!({}))).await;
    assert_eq!(status, 201, "{schedule}");
    assert_eq!(api.get("/schedules").await[0]["id"], schedule["id"]);
    api.base = format!("/api/stations/{unknown}");
    for path in ["/schedules", "/schedule-events", "/auto-fill"] {
        let gone = api.call(axum::http::Method::GET, path, json!(null)).await;
        assert_eq!(code(&gone), (404, "NOT_FOUND"), "{path}");
    }
    assert_eq!(code(&api.put("/auto-fill", json!({"enabled": false})).await), (404, "NOT_FOUND"));
    assert_eq!(code(&api.post("/auto-fill/trigger", json!(null)).await), (404, "NOT_FOUND"));
}

#[sqlx::test(migrations = "./migrations")]
async fn holidays_are_kept_per_station(pool: PgPool) {
    let (api, station_id) = Api::new(pool).await;
    let (status, christmas) = api
        .post("/holidays", json!({"name": " Christmas ", "date": "2026-12-25", "yearly": true}))
        .await;
    assert_eq!(status, 201, "{christmas}");
    assert_eq!(christmas["name"], "Christmas");
    assert_eq!(christmas["station_id"], json!(station_id));
    let (status, easter) = api.post("/holidays", json!({"name": "Easter", "date": "2026-04-05"})).await;
    assert_eq!((status, &easter["yearly"]), (201, &json!(false)));
    assert_eq!(api.get("/holidays").await, json!([easter, christmas]), "by date");

    let path = format!("/holidays/{}", easter["id"].as_str().unwrap());
    let (status, moved) = api.put(&path, json!({"name": "Easter", "date": "2027-03-28"})).await;
    assert_eq!((status, &moved["date"]), (200, &json!("2027-03-28")));
    for name in [" ".to_owned(), "x".repeat(256)] {
        let refused = json!({"name": name, "date": "2027-03-28"});
        assert_eq!(code(&api.post("/holidays", refused.clone()).await), (400, "HOLIDAY_INVALID"));
        assert_eq!(code(&api.put(&path, refused).await), (400, "HOLIDAY_INVALID"));
    }
    let no_date = json!({"name": "Leap day", "date": "2027-02-29"});
    assert_eq!(api.post("/holidays", no_date).await.0, 422);

    assert_eq!(api.delete(&path).await.0, 204);
    assert_eq!(api.delete(&path).await.0, 404);
    assert_eq!(api.get("/holidays").await, json!([christmas]));
}

fn weekly(day: i32, start: &str, end: &str) -> serde_json::Value {
    json!({"day_of_week": day, "start_time": start, "end_time": end, "source_type": "station_library"})
}

fn event(date: &str, start: &str, end: &str) -> serde_json::Value {
    json!({"start_date": date, "start_time": start, "end_time": end, "source_type": "station_library"})
}

#[sqlx::test(migrations = "./migrations")]
async fn slots_across_midnight_are_compared_as_real_intervals(pool: PgPool) {
    let (api, _) = Api::new(pool).await;
    assert_eq!(api.post("/schedules", weekly(0, "23:00", "02:00")).await.0, 201);
    let refused = api.post("/schedules", weekly(1, "01:00", "03:00")).await;
    assert_eq!(code(&refused), (409, "SCHEDULE_OVERLAP"));
    // A day apart.
    assert_eq!(api.post("/schedules", weekly(0, "00:00", "01:00")).await.0, 201);
    // Sunday night runs into Monday.
    let refused = api.post("/schedules", weekly(6, "22:00", "00:30")).await;
    assert_eq!(code(&refused), (409, "SCHEDULE_OVERLAP"));
    assert_eq!(api.post("/schedules", weekly(6, "22:00", "00:00")).await.0, 201);

    // The last night of a year.
    assert_eq!(api.post("/schedule-events", event("2026-12-31", "23:00", "02:00")).await.0, 201);
    let refused = api.post("/schedule-events", event("2027-01-01", "01:00", "03:00")).await;
    assert_eq!(code(&refused), (409, "SCHEDULE_OVERLAP"));
    assert_eq!(api.post("/schedule-events", event("2026-12-31", "00:00", "01:00")).await.0, 201);
}

#[sqlx::test(migrations = "./migrations")]
async fn slots_for_holidays_may_lie_over_the_others(pool: PgPool) {
    let (api, _) = Api::new(pool).await;
    for (path, slot) in [
        ("/schedules", weekly(4, "10:00", "12:00")),
        ("/schedule-events", event("2026-12-25", "10:00", "12:00")),
    ] {
        let slot = |rule: &str| {
            let mut slot = slot.clone();
            slot["holiday_rule"] = json!(rule);
            slot
        };
        let (status, usual) = api.post(path, slot("skip")).await;
        assert_eq!((status, &usual["holiday_rule"]), (201, &json!("skip")));
        assert_eq!(code(&api.post(path, slot("any")).await), (409, "SCHEDULE_OVERLAP"));
        let (status, special) = api.post(path, slot("only")).await;
        assert_eq!(status, 201, "{special}");
        assert_eq!(code(&api.post(path, slot("only")).await), (409, "SCHEDULE_OVERLAP"));
        // It would no longer be out of the way.
        let special = format!("{path}/{}", special["id"].as_str().unwrap());
        let refused = api.put(&special, json!({"holiday_rule": "any"})).await;
        assert_eq!(code(&refused), (409, "SCHEDULE_OVERLAP"));
        assert_eq!(api.post(path, slot("sometimes")).await.0, 422);
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn single_dates_are_skipped_and_brought_back(pool: PgPool) {
    let (api, _) = Api::new(pool).await;
    let mut show = event("2026-01-05", "10:00", "12:00");
    show["recurrence_type"] = json!("weekly");
    let (_, show) = api.post("/schedule-events", show).await;
    assert_eq!(show["excluded_dates"], json!([]));
    let path = format!("/schedule-events/{}", show["id"].as_str().unwrap());
    let special = event("2026-01-19", "11:00", "13:00");
    assert_eq!(
        code(&api.post("/schedule-events", special.clone()).await),
        (409, "SCHEDULE_OVERLAP")
    );

    let skip = json!({"excluded_dates": ["2026-01-19", "2026-01-12", "2026-01-19"]});
    let (status, skipped) = api.put(&path, skip).await;
    assert_eq!(status, 200, "{skipped}");
    assert_eq!(skipped["excluded_dates"], json!(["2026-01-12", "2026-01-19"]));
    let mut series = skipped.clone();
    series["excluded_dates"] = json!([]);
    assert_eq!(series, show, "the series itself stays");

    // Another event has the date now, so it cannot come back.
    assert_eq!(api.post("/schedule-events", special).await.0, 201);
    let back = json!({"excluded_dates": ["2026-01-12"]});
    assert_eq!(code(&api.put(&path, back).await), (409, "SCHEDULE_OVERLAP"));
    let (status, back) = api.put(&path, json!({"excluded_dates": ["2026-01-19"]})).await;
    assert_eq!((status, &back["excluded_dates"]), (200, &json!(["2026-01-19"])));

    let (_, weekly) = api.post("/schedules", weekly(0, "10:00", "12:00")).await;
    let path = format!("/schedules/{}", weekly["id"].as_str().unwrap());
    let (_, skipped) = api.put(&path, json!({"excluded_dates": ["2026-01-19"]})).await;
    assert_eq!(skipped["excluded_dates"], json!(["2026-01-19"]));
    let (_, later) = api.put(&path, json!({"end_time": "13:00"})).await;
    assert_eq!(later["excluded_dates"], json!(["2026-01-19"]));
}

#[sqlx::test(migrations = "./migrations")]
async fn an_event_that_overlaps_already_can_still_skip_a_date(pool: PgPool) {
    let (api, station_id) = Api::new(pool.clone()).await;
    // Saved before overlaps across midnight were found.
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "INSERT INTO station_schedule_events (station_id, start_date, start_time, end_time, recurrence_type, source_type)
         VALUES ($1, '2026-01-05', '23:00', '02:00', 'weekly', 'station_library'),
                ($1, '2026-01-06', '01:00', '03:00', 'weekly', 'station_library') RETURNING id",
    )
    .bind(station_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    let path = format!("/schedule-events/{}", ids[0]);
    let change = json!({"title": "Night", "excluded_dates": ["2026-01-12"]});
    assert_eq!(api.put(&path, change).await.0, 200);
    let longer = api.put(&path, json!({"end_time": "02:30"})).await;
    assert_eq!(code(&longer), (409, "SCHEDULE_OVERLAP"));
}

#[sqlx::test(migrations = "./migrations")]
async fn songs_get_dates_without_a_new_analysis(pool: PgPool) {
    let (mut api, station_id) = Api::new(pool.clone()).await;
    let song: Uuid = sqlx::query_scalar(
        "WITH song AS (INSERT INTO songs (title, file_path, duration, loudness, cue_in, analyzed_at)
                       VALUES ('Song', 'song.mp3', 180, -9.5, 1.5, NOW()) RETURNING id)
         INSERT INTO station_songs (station_id, song_id) SELECT $1, id FROM song RETURNING song_id",
    )
    .bind(station_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let station = std::mem::replace(&mut api.base, "/api".into());
    let path = format!("/songs/{song}");
    let before = api.get(&path).await;
    assert_eq!((&before["valid_from"], &before["valid_until"]), (&json!(null), &json!(null)));

    let (status, dated) = api
        .put(&path, json!({"valid_from": "2026-12-01", "valid_until": "2026-12-31"}))
        .await;
    assert_eq!(status, 200, "{dated}");
    assert_eq!(
        (&dated["valid_from"], &dated["valid_until"]),
        (&json!("2026-12-01"), &json!("2026-12-31"))
    );
    for field in ["title", "loudness", "cue_in", "analyzed_at"] {
        assert_eq!(dated[field], before[field], "{field}");
    }
    // Absent dates stay, and the wrong order is refused as a whole.
    let (_, renamed) = api.put(&path, json!({"title": "Carol"})).await;
    assert_eq!(
        (&renamed["title"], &renamed["valid_until"]),
        (&json!("Carol"), &json!("2026-12-31"))
    );
    let refused = api.put(&path, json!({"title": "No", "valid_until": "2026-11-30"})).await;
    assert_eq!(code(&refused), (400, "VALIDITY_INVALID"));
    let (_, open) = api.put(&path, json!({"valid_from": null})).await;
    assert_eq!((&open["title"], &open["valid_from"]), (&json!("Carol"), &json!(null)));

    api.base = station;
    let library = api.get("/songs").await;
    assert_eq!(library["songs"][0]["valid_until"], "2026-12-31");
}
