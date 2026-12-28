//! Jingles from the upload to the queue, over HTTP and with the block worker.

mod api_common;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use api_common::wav;
use axum::http::Method;
use axum_test::multipart::{MultipartForm, Part};
use axum_test::TestServer;
use chrono::Local;
use serde_json::{json, Value};
use sqlx::PgPool;
use surcast_backend::blocks::worker::{Worker, WorkerContext};
use surcast_backend::listeners::ListenersState;
use surcast_backend::stations::{queue_repo, repository};
use surcast_backend::tts::TtsService;
use uuid::Uuid;

struct Api {
    server: TestServer,
    token: String,
    pool: PgPool,
    station: Uuid,
    jingles_dir: PathBuf,
    worker: Arc<Worker>,
}

impl Api {
    async fn new(pool: PgPool) -> Self {
        let config = api_common::test_config();
        let jingles_dir = PathBuf::from(&config.jingles_dir);
        let worker = Worker::new(WorkerContext {
            db: pool.clone(),
            streamers: Arc::new(Mutex::new(HashMap::new())),
            lifecycle: Arc::default(),
            listeners: ListenersState::new(),
            music_dir: config.music_dir.clone(),
            tts: TtsService::new(&config.tts_dir),
        });
        let server = TestServer::new(api_common::create_test_app_with_config(pool.clone(), config));
        let credentials = json!({"username": "admin", "password": "admin123"});
        server.post("/api/setup/init").json(&credentials).await;
        let login = server.post("/api/auth/login").json(&credentials).await;
        let token = login.json::<Value>()["access_token"].as_str().unwrap().to_owned();
        let mut api = Self {
            server,
            token,
            pool,
            station: Uuid::nil(),
            jingles_dir,
            worker,
        };
        api.station = api.create("/api/stations", json!({"name": "Radio"})).await;
        api
    }

    async fn request(&self, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut request = self.server.method(method, path).authorization_bearer(&self.token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.await;
        let body = serde_json::from_str(&response.text()).unwrap_or_default();
        (response.status_code().as_u16(), body)
    }

    async fn get(&self, path: &str) -> Value {
        let (status, body) = self.request(Method::GET, path, None).await;
        assert_eq!(status, 200, "GET {path}: {body}");
        body
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.request(Method::POST, path, Some(body)).await
    }

    async fn put(&self, path: &str, body: Value) -> (u16, Value) {
        self.request(Method::PUT, path, Some(body)).await
    }

    async fn delete(&self, path: &str) -> u16 {
        self.request(Method::DELETE, path, None).await.0
    }

    async fn create(&self, path: &str, body: Value) -> Uuid {
        let (status, body) = self.post(path, body).await;
        assert_eq!(status, 201, "POST {path}: {body}");
        id(&body)
    }

    fn path(&self, rest: impl std::fmt::Display) -> String {
        format!("/api/stations/{}/jingles/{rest}", self.station)
    }

    async fn set(&self, name: &str, order: &str) -> Uuid {
        let body = json!({"name": name, "playback_order": order, "show_title": false});
        self.create(&self.path("sets"), body).await
    }

    async fn upload(&self, set: Uuid, files: Vec<(&str, Vec<u8>)>) -> Value {
        let form = files.into_iter().fold(MultipartForm::new(), |form, (name, bytes)| {
            form.add_part("file", Part::bytes(bytes).file_name(name))
        });
        let response = self
            .server
            .post(&self.path(format_args!("sets/{set}/jingles")))
            .authorization_bearer(&self.token)
            .multipart(form)
            .await;
        assert_eq!(response.status_code(), 201, "{}", response.text());
        response.json()
    }

    /// Rows without files, for tests that never touch the audio.
    async fn add_jingles(&self, set: Uuid, names: &[&str]) -> Vec<Uuid> {
        let mut ids = Vec::new();
        for (position, name) in names.iter().enumerate() {
            let id = sqlx::query_scalar(
                "INSERT INTO station_jingles (set_id, name, position, file_path, duration_ms) VALUES ($1, $2, $3, '/gone/' || $2, 4200) RETURNING id",
            )
            .bind(set)
            .bind(name)
            .bind(position as i32)
            .fetch_one(&self.pool)
            .await
            .unwrap();
            ids.push(id);
        }
        ids
    }

    async fn queue_songs(&self, titles: &str) -> Vec<Uuid> {
        let mut items = Vec::new();
        for title in titles.chars() {
            let item = sqlx::query_scalar(
                "WITH song AS (INSERT INTO songs (title, duration, file_path) VALUES ($2, 180, $2 || '.mp3') RETURNING id)
                 INSERT INTO station_queue (station_id, song_id, position)
                 SELECT $1, song.id, (SELECT COALESCE(MAX(position), -1) + 1 FROM station_queue WHERE station_id = $1) FROM song
                 RETURNING id",
            )
            .bind(self.station)
            .bind(title.to_string())
            .fetch_one(&self.pool)
            .await
            .unwrap();
            items.push(item);
        }
        items
    }

    async fn play(&self, item: Uuid) {
        sqlx::query("UPDATE stations SET current_queue_item_id = $2, current_queue_cursor_format = 1 WHERE id = $1")
            .bind(self.station)
            .bind(item)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    async fn queue(&self) -> Vec<Value> {
        let queue = self.get(&format!("/api/stations/{}/queue", self.station)).await;
        serde_json::from_value(queue).unwrap()
    }

    /// Titles of the queue in play order.
    async fn layout(&self) -> String {
        let titles: Vec<String> = self.queue().await.iter().map(|item| text(&item["title"]).to_owned()).collect();
        titles.join(" ")
    }

    async fn tick(&self) {
        self.worker.tick_station(self.station).await.unwrap();
    }

    fn files(&self) -> usize {
        std::fs::read_dir(self.jingles_dir.join(self.station.to_string())).map_or(0, Iterator::count)
    }
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn id(body: &Value) -> Uuid {
    text(&body["id"]).parse().unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn upload_measures_good_files_and_reports_the_others(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let set = api.set("Idents", "shuffle").await;
    let too_large = vec![0; 100 * 1024 * 1024 + 1];
    let uploaded = api
        .upload(
            set,
            vec![
                ("broken.mp3", b"this is not audio".to_vec()),
                ("large.wav", too_large),
                ("Radio ident.v2.WAV", wav(1.5, 2.0, 1.5)),
                ("notes.txt", wav(0.0, 1.0, 0.0)),
                ("short.wav", wav(0.0, 1.0, 0.0)),
            ],
        )
        .await;

    assert_eq!(
        uploaded["errors"],
        json!([
            {"file_name": "broken.mp3", "code": "JINGLE_FILE_INVALID"},
            {"file_name": "large.wav", "code": "JINGLE_FILE_TOO_LARGE"},
            {"file_name": "notes.txt", "code": "JINGLE_FILE_INVALID"},
        ])
    );
    let [jingle, short] = uploaded["jingles"].as_array().unwrap().as_slice() else {
        panic!("{uploaded}");
    };
    assert_eq!((&jingle["name"], &jingle["position"]), (&json!("Radio ident.v2"), &json!(0)));
    assert_eq!((&short["name"], &short["position"]), (&json!("short"), &json!(1)));
    assert_eq!((&jingle["duration_ms"], &jingle["mime_type"]), (&json!(5_000), &json!("audio/wav")));
    assert!((-30.0..0.0).contains(&jingle["loudness"].as_f64().unwrap()), "{jingle}");
    assert!(jingle.get("file_path").is_none());
    assert_eq!(api.files(), 2, "rejected files leave nothing behind");

    let cues: Vec<(f64, f64, Option<f32>)> = sqlx::query_as("SELECT cue_in, cue_out, true_peak_db FROM station_jingles ORDER BY position")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert!((1.3..=1.6).contains(&cues[0].0), "{cues:?}");
    assert!((3.4..=4.0).contains(&cues[0].1), "{cues:?}");
    assert!(cues[0].2.is_some());
    assert_eq!((cues[1].0, cues[1].1), (0.0, 0.0), "the end of the sound must not be cut");

    // Players load it with the token in the address, and in parts.
    let file = api.path(format_args!("items/{}/file?token={}", text(&jingle["id"]), api.token));
    let part = api.server.get(&file).add_header("Range", "bytes=0-3").await;
    assert_eq!((part.status_code().as_u16(), part.as_bytes().as_ref()), (206, b"RIFF".as_slice()));
    assert_eq!(
        api.server
            .get(&api.path(format_args!("items/{}/file", text(&jingle["id"]))))
            .await
            .status_code(),
        401
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn files_disappear_with_their_jingle_set_and_station(pool: PgPool) {
    let api = Api::new(pool).await;
    let set = api.set("Idents", "shuffle").await;
    let sound = || wav(0.0, 1.0, 0.0);
    let uploaded = api
        .upload(set, vec![("a.wav", sound()), ("b.wav", sound()), ("b.wav", sound())])
        .await;
    assert_eq!(api.files(), 3, "equal names do not collide");
    let first = text(&uploaded["jingles"][0]["id"]).to_owned();
    assert_eq!(api.delete(&api.path(format_args!("items/{first}"))).await, 204);
    assert_eq!(api.delete(&api.path(format_args!("items/{first}"))).await, 404);
    assert_eq!(api.files(), 2);
    assert_eq!(api.delete(&api.path(format_args!("sets/{set}"))).await, 204);
    assert_eq!(api.files(), 0);

    let set = api.set("Idents", "shuffle").await;
    api.upload(set, vec![("a.wav", sound())]).await;
    assert_eq!(api.delete(&format!("/api/stations/{}", api.station)).await, 204);
    assert!(!api.jingles_dir.join(api.station.to_string()).exists());
}

#[sqlx::test(migrations = "./migrations")]
async fn sets_have_unique_names_and_an_order(pool: PgPool) {
    let api = Api::new(pool).await;
    let set = api.set("  Idents ", "sequential").await;
    let (status, body) = api.post(&api.path("sets"), json!({"name": "Idents"})).await;
    assert_eq!((status, &body["code"]), (409, &json!("JINGLE_SET_NAME_TAKEN")));
    let other = api.set("News", "random").await;
    let renamed = json!({"name": "Idents", "playback_order": "random", "show_title": true});
    let (status, body) = api.put(&api.path(format_args!("sets/{other}")), renamed).await;
    assert_eq!((status, &body["code"]), (409, &json!("JINGLE_SET_NAME_TAKEN")));
    assert_eq!(api.post(&api.path("sets"), json!({"name": " "})).await.0, 400);

    let ids = api.add_jingles(set, &["a", "b", "c"]).await;
    let order = api.path(format_args!("sets/{set}/order"));
    let (status, body) = api.put(&order, json!({"jingle_ids": [ids[2], ids[0], ids[1]]})).await;
    assert_eq!(status, 200, "{body}");
    let names: Vec<&str> = body["jingles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|jingle| text(&jingle["name"]))
        .collect();
    assert_eq!(names, ["c", "a", "b"]);
    for wrong in [
        vec![ids[0], ids[1]],
        vec![ids[0], ids[0], ids[1]],
        vec![ids[0], ids[1], Uuid::new_v4()],
    ] {
        assert_eq!(api.put(&order, json!({"jingle_ids": wrong})).await.0, 400);
    }

    let item = api.path(format_args!("items/{}", ids[0]));
    let (_, moved) = api.put(&item, json!({"set_id": other, "name": "A", "enabled": false})).await;
    assert_eq!(
        (&moved["set_id"], &moved["name"], &moved["enabled"]),
        (&json!(other), &json!("A"), &json!(false))
    );
    let sets = api.get(&api.path("sets")).await;
    assert_eq!(sets[0]["jingles"].as_array().unwrap().len(), 2);
    assert_eq!(sets[1]["jingles"][0]["id"], json!(ids[0]));

    // Nothing of another station can be reached through this one.
    let foreign = api.create("/api/stations", json!({"name": "Other"})).await;
    for path in [format!("sets/{set}/order"), format!("items/{}", ids[1])] {
        let path = format!("/api/stations/{foreign}/jingles/{path}");
        assert_eq!(api.put(&path, json!({"jingle_ids": []})).await.0, 404, "{path}");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn rules_are_validated_and_start_their_interval_when_saved(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let set = api.set("Idents", "shuffle").await;
    let rule = |changes: Value| {
        let mut rule = json!({"set_id": set, "trigger": "song", "placement": "before"});
        rule.as_object_mut().unwrap().extend(changes.as_object().unwrap().clone());
        rule
    };
    for change in [
        json!({"set_id": Uuid::new_v4()}),
        json!({"playlist_id": Uuid::new_v4()}),
        json!({"trigger": "playlist_start"}),
        json!({"trigger": "schedule"}),
        json!({"trigger": "interval", "every_minutes": 0}),
        json!({"trigger": "interval", "every_minutes": 1441}),
        json!({"trigger": "interval", "match_title": "x"}),
        json!({"days": [7]}),
        json!({"window_start": "08:00"}),
        json!({"mode": "overlay", "overlay_offset_ms": -1}),
        json!({"mode": "overlay", "overlay_offset_ms": 60_001}),
        json!({"mode": "overlay", "duck_db": -40.5}),
        json!({"mode": "overlay", "duck_db": 1}),
    ] {
        let (status, body) = api.post(&api.path("rules"), rule(change.clone())).await;
        assert_eq!((status, &body["code"]), (400, &json!("JINGLE_RULE_INVALID")), "{change}: {body}");
    }

    let interval = rule(json!({"trigger": "interval", "every_minutes": 15, "days": [0, 6], "name": " Quarter "}));
    let (status, created) = api.post(&api.path("rules"), interval).await;
    assert_eq!(status, 201, "{created}");
    assert_eq!((&created["every_minutes"], &created["name"]), (&json!(15), &json!("Quarter")));
    assert!(created.get("pregenerate").is_none() && created.get("template_id").is_none());
    sqlx::query("UPDATE station_jingle_rules SET last_fired_at = NOW() - INTERVAL '1 day', songs_counter = 2")
        .execute(&pool)
        .await
        .unwrap();
    let path = api.path(format_args!("rules/{}", id(&created)));
    let (status, updated) = api.put(&path, rule(json!({"trigger": "interval", "every_minutes": 20}))).await;
    assert_eq!((status, &updated["every_minutes"]), (200, &json!(20)));
    let restarted: bool =
        sqlx::query_scalar("SELECT last_fired_at > NOW() - INTERVAL '1 minute' AND songs_counter = 0 FROM station_jingle_rules")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(restarted);
    assert_eq!(api.get(&api.path("rules")).await, json!([updated]));
    assert_eq!(api.delete(&path).await, 204);
    assert_eq!(api.delete(&path).await, 404);
}

#[sqlx::test(migrations = "./migrations")]
async fn one_tick_places_speech_and_jingles_and_both_leave_with_their_song(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let items = api.queue_songs("abc").await;
    api.play(items[0]).await;
    let set = api.set("Idents", "sequential").await;
    let jingles = api.add_jingles(set, &["J1", "J2", "J3"]).await;
    let template: Uuid =
        sqlx::query_scalar("INSERT INTO tts_templates (name, kind, content) VALUES ('T', 'handlebars', 'Hi') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    api.create(&api.path("rules"), json!({"set_id": set, "trigger": "song", "placement": "before"}))
        .await;
    api.create(
        &format!("/api/stations/{}/tts/rules", api.station),
        json!({"template_id": template, "trigger": "song", "placement": "before"}),
    )
    .await;

    api.tick().await;
    assert_eq!(api.layout().await, "a J1 T b J2 T c");
    let queue = api.queue().await;
    assert_eq!((&queue[1]["kind"], &queue[2]["kind"]), (&json!("jingle"), &json!("tts")));
    assert!(queue[1]["tts"].is_null() && queue[2]["jingle"].is_null() && queue[1]["song_id"].is_null());
    assert_eq!(queue[1]["duration"], 5, "rounded up");
    let jingle = &queue[1]["jingle"];
    assert_eq!((&jingle["jingle_id"], &jingle["set_name"]), (&json!(jingles[0]), &json!("Idents")));
    assert_eq!(
        (&jingle["anchor_item_id"], &jingle["placement"]),
        (&json!(items[1]), &json!("before"))
    );

    // The other ways to change a queue keep both beside the song.
    let order: Vec<&Value> = [0, 6, 3].iter().map(|&index| &queue[index]["id"]).collect();
    let reorder = format!("/api/stations/{}/queue/reorder", api.station);
    assert_eq!(api.put(&reorder, json!({"queue_item_ids": order})).await.0, 200);
    assert_eq!(api.layout().await, "a J2 T c J1 T b");
    assert_eq!(api.delete(&format!("/api/stations/{}/queue/{}", api.station, items[2])).await, 204);
    assert_eq!(api.layout().await, "a J1 T b");

    // The sequence goes on for the next song.
    api.queue_songs("d").await;
    api.tick().await;
    assert_eq!(api.layout().await, "a J1 T b J3 T d");

    // Deleting a jingle takes it out of the queue, and only it.
    assert_eq!(api.delete(&api.path(format_args!("items/{}", jingles[0]))).await, 204);
    assert_eq!(api.layout().await, "a T b J3 T d");
    api.tick().await;
    assert_eq!(api.layout().await, "a T b J3 T d", "the rule already decided about b");
    assert_eq!(api.delete(&api.path(format_args!("sets/{set}"))).await, 204);
    assert_eq!(api.layout().await, "a T b T d");
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM station_queue")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 5, "no row may stay behind without its jingle");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_played_jingle_leaves_the_queue_and_an_empty_set_waits(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let items = api.queue_songs("ab").await;
    api.play(items[0]).await;
    let set = api.set("Idents", "shuffle").await;
    let jingle = api.add_jingles(set, &["J"]).await[0];
    let item = api.path(format_args!("items/{jingle}"));
    assert_eq!(api.put(&item, json!({"enabled": false})).await.0, 200);
    api.create(&api.path("rules"), json!({"set_id": set, "trigger": "song", "placement": "after"}))
        .await;
    api.tick().await;
    assert_eq!(api.layout().await, "a b");
    assert_eq!(api.put(&item, json!({"enabled": true})).await.0, 200);
    api.tick().await;
    assert_eq!(api.layout().await, "a J b J");

    let played = api.queue().await[1]["id"].clone();
    sqlx::query("UPDATE stations SET current_queue_item_id = $1, consumed_queue_item_ids = ARRAY[$2, $3::uuid]")
        .bind(items[1])
        .bind(items[0])
        .bind(text(&played).parse::<Uuid>().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    api.tick().await;
    assert_eq!(api.layout().await, "a b J");
}

#[sqlx::test(migrations = "./migrations")]
async fn jingles_can_be_queued_by_hand_and_by_clocks(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let items = api.queue_songs("ab").await;
    api.play(items[0]).await;
    let set = api.set("Idents", "shuffle").await;
    let path = api.path("queue");
    let (status, body) = api.post(&path, json!({"set_id": set})).await;
    assert_eq!((status, &body["code"]), (409, &json!("JINGLE_SET_EMPTY")));

    let jingles = api.add_jingles(set, &["J1", "J2"]).await;
    let queued = api
        .create(
            &path,
            json!({"jingle_id": jingles[1], "queue_item_id": items[1], "placement": "before"}),
        )
        .await;
    assert_eq!(api.layout().await, "a J2 b");
    let row = &api.queue().await[1];
    assert_eq!((id(row), &row["jingle"]["rule_id"]), (queued, &Value::Null));
    // Behind the song on air at the earliest.
    api.create(&path, json!({"jingle_id": jingles[0], "queue_item_id": items[0]})).await;
    assert_eq!(api.layout().await, "a J1 J2 b");
    api.create(&path, json!({"set_id": set})).await;
    let mut tx = queue_repo::begin_queue_change(&pool, api.station).await.unwrap();
    let today = Local::now().date_naive();
    assert!(surcast_backend::jingles::append_to_queue(&mut tx, api.station, set, today)
        .await
        .unwrap());
    assert!(
        !surcast_backend::jingles::append_to_queue(&mut tx, api.station, Uuid::new_v4(), today)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    // One round of the set, which the jingles chosen by name do not count for.
    let layout = api.layout().await;
    let round: HashSet<&str> = layout.strip_prefix("a J1 J2 b ").unwrap().split(' ').collect();
    assert_eq!(round, HashSet::from(["J1", "J2"]));

    for body in [json!({}), json!({"set_id": set, "jingle_id": jingles[0]})] {
        assert_eq!(api.post(&path, body).await.0, 400);
    }
    for body in [
        json!({"set_id": Uuid::new_v4()}),
        json!({"jingle_id": Uuid::new_v4()}),
        json!({"set_id": set, "queue_item_id": Uuid::new_v4()}),
    ] {
        assert_eq!(api.post(&path, body).await.0, 404);
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn playback_gets_the_file_the_cue_points_and_whether_to_show_the_title(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let set = api.set("Idents", "sequential").await;
    let jingles = api.add_jingles(set, &["whole", "trimmed"]).await;
    sqlx::query("UPDATE station_jingles SET cue_in = 0.5, cue_out = 3 WHERE id = $1")
        .bind(jingles[1])
        .execute(&pool)
        .await
        .unwrap();
    for _ in 0..2 {
        api.create(&api.path("queue"), json!({"set_id": set})).await;
    }
    let songs = repository::find_station_song_info(&pool, api.station, "/music").await.unwrap();
    let cues: Vec<_> = songs
        .iter()
        .map(|song| (song.cue_in, song.cue_out, song.cross_start_next))
        .collect();
    assert_eq!(cues, [(0.0, 4.2, 3.95), (0.5, 3.0, 2.75)]);
    assert!(songs
        .iter()
        .all(|song| song.playable && song.analyzed && !song.show_title && !song.kind.is_song()));
    assert_eq!(songs[0].file_path, "/gone/whole");

    let shown = json!({"name": "Idents", "playback_order": "sequential", "show_title": true});
    assert_eq!(api.put(&api.path(format_args!("sets/{set}")), shown).await.0, 200);
    let songs = repository::find_station_song_info(&pool, api.station, "/music").await.unwrap();
    assert!(songs.iter().all(|song| song.show_title));
}

/// Whether each row of the queue stays in a recording without jingles and
/// speech.
async fn kept(api: &Api) -> Vec<bool> {
    let rows = repository::find_station_song_info(&api.pool, api.station, "/music").await.unwrap();
    rows.iter().map(|row| row.keep_in_recordings).collect()
}

#[sqlx::test(migrations = "./migrations")]
async fn the_mark_of_a_rule_reaches_its_jingles_and_no_others(pool: PgPool) {
    let api = Api::new(pool).await;
    let items = api.queue_songs("ab").await;
    api.play(items[0]).await;
    let set = api.set("Idents", "sequential").await;
    let jingle = api.add_jingles(set, &["J"]).await[0];
    let rules = api.path("rules");
    let rule = json!({"set_id": set, "trigger": "song", "placement": "before", "match_title": "b"});
    let (status, created) = api.post(&rules, rule.clone()).await;
    assert_eq!((status, &created["keep_in_recordings"]), (201, &json!(false)));
    api.create(&api.path("queue"), json!({"jingle_id": jingle})).await;
    api.tick().await;
    assert_eq!(api.layout().await, "a J b J");
    assert_eq!(kept(&api).await, [true, false, true, false]);

    // The one that waits is replaced.
    let mut marked = rule.clone();
    marked["keep_in_recordings"] = json!(true);
    let path = api.path(format_args!("rules/{}", id(&created)));
    let (status, updated) = api.put(&path, marked).await;
    assert_eq!((status, &updated["keep_in_recordings"]), (200, &json!(true)));
    assert_eq!(api.get(&rules).await, json!([updated]));
    api.tick().await;
    assert_eq!(api.layout().await, "a J b J");
    assert_eq!(kept(&api).await, [true, true, true, false]);
    let queue = api.queue().await;
    assert_eq!(queue[1]["jingle"]["keep_in_recordings"], json!(true));
    assert_eq!(queue[3]["jingle"]["keep_in_recordings"], json!(false));

    // Left out it is off, like every other setting of a rule.
    let (status, updated) = api.put(&path, rule).await;
    assert_eq!((status, &updated["keep_in_recordings"]), (200, &json!(false)));
    api.tick().await;
    assert_eq!(kept(&api).await, [true, false, true, false]);
}

#[sqlx::test(migrations = "./migrations")]
async fn the_mark_of_a_set_counts_for_its_jingles_except_in_ad_breaks(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let (status, created) = api.post(&api.path("sets"), json!({"name": "Openings"})).await;
    assert_eq!((status, &created["keep_in_recordings"]), (201, &json!(false)));
    let set = id(&created);
    let path = api.path(format_args!("sets/{set}"));
    let jingle = api.add_jingles(set, &["J"]).await[0];
    let queue = api.path("queue");
    let first = api.create(&queue, json!({"jingle_id": jingle})).await;
    api.create(&queue, json!({"jingle_id": jingle, "keep_in_recordings": true})).await;
    assert_eq!(kept(&api).await, [false, true], "a jingle added by hand has a mark of its own");

    let marked = json!({"name": "Openings", "keep_in_recordings": true});
    let (status, saved) = api.put(&path, marked).await;
    assert_eq!((status, &saved["keep_in_recordings"]), (200, &json!(true)));
    assert_eq!(api.get(&api.path("sets")).await[0]["keep_in_recordings"], json!(true));
    assert_eq!(kept(&api).await, [true, true]);
    let rows = api.queue().await;
    let own = [0, 1].map(|index: usize| rows[index]["jingle"]["keep_in_recordings"].clone());
    assert_eq!(own, [json!(false), json!(true)]);

    // Advertising never stays, whatever is marked.
    sqlx::query("UPDATE jingle_blocks SET ad_group = gen_random_uuid(), keep_in_recordings = true WHERE queue_item_id = $1")
        .bind(first)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(kept(&api).await, [false, true]);

    let (status, saved) = api.put(&path, json!({"name": "Openings"})).await;
    assert_eq!((status, &saved["keep_in_recordings"]), (200, &json!(false)));
    let (_, other) = api
        .post(&api.path("sets"), json!({"name": "Closings", "keep_in_recordings": true}))
        .await;
    assert_eq!(other["keep_in_recordings"], json!(true));
}

#[sqlx::test(migrations = "./migrations")]
async fn permissions_separate_reading_the_program_and_the_queue(pool: PgPool) {
    let mut api = Api::new(pool.clone()).await;
    let set = api.set("Idents", "shuffle").await;
    let uploaded = api.upload(set, vec![("J.wav", wav(0.0, 1.0, 0.0))]).await;
    let user = json!({"username": "ola", "password": "password123", "role": "user", "role_ids": []});
    let user_id = api.create("/api/users", user).await;
    let admin = std::mem::take(&mut api.token);

    let login = api
        .server
        .post("/api/auth/login")
        .json(&json!({"username": "ola", "password": "password123"}))
        .await;
    let token = login.json::<Value>()["access_token"].as_str().unwrap().to_owned();
    let new_set = json!({"name": "New"});
    let block = json!({"set_id": set});
    let press = json!({"jingle_id": uploaded["jingles"][0]["id"]});
    // The deck finds the station stopped.
    for (permissions, expected) in [
        (vec!["station.view"], [200, 403, 403, 403, 403]),
        (vec!["station.view", "station.programming"], [200, 201, 403, 403, 403]),
        (vec!["station.view", "station.queue"], [200, 403, 201, 409, 409]),
    ] {
        api.token.clone_from(&admin);
        let role = json!({
            "name": permissions.join("+"), "description": "", "permissions": [], "all_stations_permissions": [], "all_playlists_permissions": [], "playlists": [],
            "stations": [{"station_id": api.station, "permissions": permissions}],
        });
        let role = api.create("/api/roles", role).await;
        let (status, body) = api.put(&format!("/api/users/{user_id}"), json!({"role_ids": [role]})).await;
        assert_eq!(status, 200, "{body}");
        api.token.clone_from(&token);
        let answers = [
            api.request(Method::GET, &api.path("sets"), None).await.0,
            api.post(&api.path("sets"), new_set.clone()).await.0,
            api.post(&api.path("queue"), block.clone()).await.0,
            api.post(&api.path("play"), press.clone()).await.0,
            api.request(Method::POST, &api.path("stop"), None).await.0,
        ];
        assert_eq!(answers, expected, "{permissions:?}");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn the_deck_refuses_what_it_cannot_play(pool: PgPool) {
    let api = Api::new(pool).await;
    let set = api.set("Idents", "shuffle").await;
    let sound = || wav(0.0, 1.0, 0.0);
    let uploaded = api.upload(set, vec![("J.wav", sound()), ("Off.wav", sound())]).await;
    let jingles = [0, 1].map(|index| id(&uploaded["jingles"][index]));
    let disable = json!({"enabled": false});
    assert_eq!(api.put(&api.path(format_args!("items/{}", jingles[1])), disable).await.0, 200);
    let play = api.path("play");

    let (status, body) = api.post(&play, json!({"jingle_id": jingles[0], "duck": false})).await;
    assert_eq!((status, &body["code"]), (409, &json!("STREAM_NOT_PLAYING")));
    let (status, body) = api.request(Method::POST, &api.path("stop"), None).await;
    assert_eq!((status, &body["code"]), (409, &json!("STREAM_NOT_PLAYING")));
    for unknown in [Uuid::new_v4(), jingles[1]] {
        let (status, body) = api.post(&play, json!({"jingle_id": unknown})).await;
        assert_eq!((status, &body["code"]), (404, &json!("NOT_FOUND")));
    }
    for duck_db in [-40.5, 1.0] {
        let (status, _) = api.post(&play, json!({"jingle_id": jingles[0], "duck_db": duck_db})).await;
        assert_eq!(status, 400, "{duck_db}");
    }

    // Nothing of another station can be played on this one.
    let foreign = api.create("/api/stations", json!({"name": "Other"})).await;
    let foreign = format!("/api/stations/{foreign}/jingles/play");
    assert_eq!(api.post(&foreign, json!({"jingle_id": jingles[0]})).await.0, 404);
    assert!(api.queue().await.is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn the_deck_says_when_the_file_of_a_jingle_is_missing(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let set = api.set("Idents", "shuffle").await;
    let uploaded = api.upload(set, vec![("J.wav", wav(0.0, 1.0, 0.0))]).await;
    let press = json!({"jingle_id": uploaded["jingles"][0]["id"]});
    let play = api.path("play");
    let (status, body) = api.post(&play, press.clone()).await;
    assert_eq!((status, &body["code"]), (409, &json!("STREAM_NOT_PLAYING")), "the file is there");

    let folder = api.jingles_dir.to_str().unwrap();
    for path in ["/gone/J.wav", folder] {
        sqlx::query("UPDATE station_jingles SET file_path = $1")
            .bind(path)
            .execute(&pool)
            .await
            .unwrap();
        let (status, body) = api.post(&play, press.clone()).await;
        assert_eq!((status, &body["code"]), (404, &json!("NOT_FOUND")), "{path}");
    }
}

fn play_settings(value: &Value) -> Value {
    json!([value["mode"], value["overlay_offset_ms"], value["duck_db"], value["overlay_target"]])
}

#[sqlx::test(migrations = "./migrations")]
async fn overlays_of_a_rule_stay_with_their_song_and_leave_once_heard(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let items = api.queue_songs("abc").await;
    api.play(items[0]).await;
    let set = api.set("Sweepers", "sequential").await;
    api.add_jingles(set, &["J"]).await;
    let rule = json!({"set_id": set, "trigger": "song", "placement": "before"});
    let (status, created) = api.post(&api.path("rules"), rule.clone()).await;
    assert_eq!((status, play_settings(&created)), (201, json!(["insert", 1000, -12.0, "song"])));
    let mut overlay = rule;
    let settings = json!({"mode": "overlay", "overlay_offset_ms": 2500, "duck_db": -18.5, "overlay_target": "block"});
    overlay.as_object_mut().unwrap().extend(settings.as_object().unwrap().clone());
    let path = api.path(format_args!("rules/{}", id(&created)));
    let (status, updated) = api.put(&path, overlay).await;
    let expected = json!(["overlay", 2500, -18.5, "block"]);
    assert_eq!((status, play_settings(&updated)), (200, expected.clone()));
    assert_eq!(api.get(&api.path("rules")).await, json!([updated]));

    api.tick().await;
    assert_eq!(api.layout().await, "J a J b J c");
    let queue = api.queue().await;
    assert_eq!(play_settings(&queue[2]["jingle"]), expected);
    assert_eq!(queue[2]["jingle"]["anchor_item_id"], json!(items[1]));

    // b moves behind c, and c is removed.
    let reorder = format!("/api/stations/{}/queue/reorder", api.station);
    let order: Vec<&Value> = [0, 1, 2, 4, 5, 3].iter().map(|&index| &queue[index]["id"]).collect();
    assert_eq!(api.put(&reorder, json!({"queue_item_ids": order})).await.0, 200);
    assert_eq!(api.layout().await, "J a J c J b");
    assert_eq!(api.delete(&format!("/api/stations/{}/queue/{}", api.station, items[2])).await, 204);
    assert_eq!(api.layout().await, "J a J b");

    // The one over a was heard, a goes on.
    sqlx::query("UPDATE stations SET consumed_queue_item_ids = ARRAY[$1::uuid]")
        .bind(id(&queue[0]))
        .execute(&pool)
        .await
        .unwrap();
    api.tick().await;
    assert_eq!(api.layout().await, "a J b");
}

#[sqlx::test(migrations = "./migrations")]
async fn an_overlay_is_laid_over_a_row_by_hand_or_refused(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let items = api.queue_songs("abc").await;
    api.play(items[1]).await;
    let set = api.set("Sweepers", "sequential").await;
    let jingle = api.add_jingles(set, &["J"]).await[0];
    let path = api.path("queue");

    let (status, body) = api.post(&path, json!({"jingle_id": jingle, "mode": "overlay"})).await;
    assert_eq!((status, &body["code"]), (409, &json!("STREAM_NOT_PLAYING")));
    let too_quiet = json!({"jingle_id": jingle, "queue_item_id": items[2], "mode": "overlay", "duck_db": -41});
    assert_eq!(api.post(&path, too_quiet).await.0, 400);
    assert_eq!(api.layout().await, "a b c", "neither left a row");

    let over = |item: Uuid, placement: &str| json!({"jingle_id": jingle, "queue_item_id": item, "placement": placement, "mode": "overlay"});
    let first = api.create(&path, over(items[2], "after")).await;
    assert_eq!(api.layout().await, "a b c J");
    let row = &api.queue().await[3]["jingle"];
    assert_eq!(play_settings(row), json!(["overlay", 1000, -12.0, "song"]));
    assert_eq!((&row["anchor_item_id"], &row["placement"]), (&json!(items[2]), &json!("after")));

    // What the other overlay lies over, and what plays instead of a.
    api.create(&path, over(first, "before")).await;
    api.create(&path, over(items[0], "before")).await;
    assert_eq!(api.layout().await, "a J b J c J");
    assert_eq!(api.queue().await[1]["jingle"]["anchor_item_id"], json!(items[1]));
}

#[sqlx::test(migrations = "./migrations")]
async fn a_bridge_keeps_its_times_and_stands_at_its_boundary(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let items = api.queue_songs("abc").await;
    api.play(items[0]).await;
    let set = api.set("Sweepers", "sequential").await;
    let jingle = api.add_jingles(set, &["J"]).await[0];
    let bridge_settings = |value: &Value| {
        let fields = ["mode", "lead_in_ms", "lead_out_ms", "duck", "duck_db"];
        json!(fields.map(|field| value[field].clone()))
    };

    let rules = api.path("rules");
    let mut rule = json!({"set_id": set, "trigger": "song", "placement": "after", "match_title": "a", "mode": "bridge"});
    for (field, value) in [("lead_in_ms", -1), ("lead_out_ms", 60_001)] {
        let mut wrong = rule.clone();
        wrong[field] = json!(value);
        assert_eq!(api.post(&rules, wrong).await.0, 400, "{field}");
    }
    let (status, created) = api.post(&rules, rule.clone()).await;
    assert_eq!(
        (status, bridge_settings(&created)),
        (201, json!(["bridge", 5_000, 10_000, true, -12.0]))
    );
    rule["lead_in_ms"] = json!(0);
    rule["lead_out_ms"] = json!(60_000);
    rule["duck"] = json!(false);
    rule["duck_db"] = json!(-20);
    let (status, updated) = api.put(&api.path(format_args!("rules/{}", id(&created))), rule).await;
    let expected = json!(["bridge", 0, 60_000, false, -20.0]);
    assert_eq!((status, bridge_settings(&updated)), (200, expected.clone()));
    assert_eq!(api.get(&rules).await, json!([updated]));
    api.tick().await;
    assert_eq!(api.layout().await, "a J b c");
    assert_eq!(bridge_settings(&api.queue().await[1]["jingle"]), expected);

    let queue = api.path("queue");
    let over = |item: Uuid| json!({"jingle_id": jingle, "queue_item_id": item, "placement": "before", "mode": "bridge"});
    api.create(&queue, over(items[2])).await;
    assert_eq!(api.layout().await, "a J b J c");
    // The boundary in front of the song on air has passed.
    api.create(&queue, over(items[0])).await;
    assert_eq!(api.layout().await, "a J J b J c");
    let row = &api.queue().await[2]["jingle"];
    assert_eq!((&row["anchor_item_id"], &row["placement"]), (&json!(items[0]), &json!("after")));
}

#[sqlx::test(migrations = "./migrations")]
async fn jingles_and_rules_have_dates(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let set = api.set("Idents", "sequential").await;
    let jingles = api.add_jingles(set, &["J1", "J2"]).await;
    let item = api.path(format_args!("items/{}", jingles[0]));
    let (status, jingle) = api
        .put(&item, json!({"valid_from": "2020-01-01", "valid_until": "2020-12-31"}))
        .await;
    assert_eq!(status, 200, "{jingle}");
    let (_, renamed) = api.put(&item, json!({"name": "Old"})).await;
    assert_eq!(
        (&renamed["valid_from"], &renamed["valid_until"]),
        (&json!("2020-01-01"), &json!("2020-12-31"))
    );
    let (status, body) = api.put(&item, json!({"name": "New", "valid_until": "2019-12-31"})).await;
    assert_eq!((status, &body["code"]), (400, &json!("VALIDITY_INVALID")));
    let sets = api.get(&api.path("sets")).await;
    assert_eq!(sets[0]["jingles"][0]["name"], "Old", "nothing of a refused change is kept");

    // The set passes it over; by hand it still plays.
    let queue = api.path("queue");
    api.create(&queue, json!({"set_id": set})).await;
    api.create(&queue, json!({"set_id": set})).await;
    api.create(&queue, json!({"jingle_id": jingles[0]})).await;
    assert_eq!(api.layout().await, "J2 J2 Old");
    api.put(
        &api.path(format_args!("items/{}", jingles[1])),
        json!({"valid_until": "2020-12-31"}),
    )
    .await;
    let (status, body) = api.post(&queue, json!({"set_id": set})).await;
    assert_eq!((status, &body["code"]), (409, &json!("JINGLE_SET_EMPTY")));

    let rule = |until: Value| {
        json!({"set_id": set, "trigger": "song", "placement": "before", "holiday_rule": "only",
               "valid_from": "2026-01-01", "valid_until": until})
    };
    let rules = api.path("rules");
    let (status, body) = api.post(&rules, rule(json!("2025-12-31"))).await;
    assert_eq!((status, &body["code"]), (400, &json!("JINGLE_RULE_INVALID")));
    let (status, saved) = api.post(&rules, rule(json!("2026-01-01"))).await;
    assert_eq!(status, 201, "{saved}");
    assert_eq!(
        (&saved["holiday_rule"], &saved["valid_until"]),
        (&json!("only"), &json!("2026-01-01"))
    );
    let (_, open) = api.put(&api.path(format_args!("rules/{}", id(&saved))), rule(Value::Null)).await;
    assert_eq!(open["valid_until"], Value::Null);
}
