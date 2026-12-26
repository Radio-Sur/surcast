//! `/api/v1` and whether its documentation tells the truth.

mod api_common;

use std::collections::{BTreeSet, HashMap};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Mutex;

use axum::http::{HeaderMap, Method};
use axum_test::multipart::{MultipartForm, Part};
use axum_test::{TestResponse, TestServer};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

struct Api {
    server: TestServer,
    db: PgPool,
    recordings: PathBuf,
    session: String,
    /// Everything the administrator may do.
    token: String,
}

impl Api {
    async fn new(db: PgPool) -> Self {
        let config = api_common::test_config();
        let recordings = PathBuf::from(&config.recordings_dir);
        let server = TestServer::new(api_common::create_test_app_with_config(db.clone(), config));
        let credentials = json!({"username": "admin", "password": "admin123"});
        server.post("/api/setup/init").json(&credentials).await;
        let login: Value = server.post("/api/auth/login").json(&credentials).await.json();
        let mut api = Self {
            server,
            db,
            recordings,
            session: login["access_token"].as_str().unwrap().to_owned(),
            token: String::new(),
        };
        api.token = api.create_token(json!({"name": "Everything"})).await;
        api
    }

    async fn create_token(&self, body: Value) -> String {
        let created = self.request("POST", "/api/api-keys", &self.session, Some(body)).await;
        assert_eq!(created.status_code(), 201, "{}", created.text());
        created.json::<Value>()["key"].as_str().unwrap().to_owned()
    }

    async fn request(&self, method: &str, path: &str, token: &str, body: Option<Value>) -> TestResponse {
        let request = self
            .server
            .method(method.parse().unwrap(), path)
            .add_header("Authorization", format!("Bearer {token}"));
        match body {
            Some(body) => request.json(&body).await,
            None => request.await,
        }
    }

    async fn id_of(&self, sql: &str) -> String {
        let id: Uuid = sqlx::query_scalar(sql)
            .fetch_one(&self.db)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
        id.to_string()
    }
}

fn song(title: &str, audio: &'static [u8]) -> MultipartForm {
    let file = Part::bytes(audio).file_name(format!("{title}.mp3")).mime_type("audio/mpeg");
    MultipartForm::new()
        .add_text("title", title.to_owned())
        .add_text("artist", "New Order")
        .add_text("album", "Singles")
        .add_text("assign_to_all", "true")
        .add_part("file", file)
}

fn assert_error(answer: &TestResponse, status: u16, code: &str) {
    assert_eq!(answer.status_code(), status, "{}", answer.text());
    let body: Value = answer.json();
    assert_eq!(body["code"], code, "{body}");
    assert!(body["category"].is_string(), "{body}");
}

fn number(headers: &HeaderMap, name: &str) -> u64 {
    let value = headers.get(name).unwrap_or_else(|| panic!("no {name}"));
    value.to_str().unwrap().parse().unwrap()
}

/// The served document, and what was compared with it.
struct Contract {
    document: Value,
    called: Mutex<BTreeSet<String>>,
}

impl Contract {
    async fn load(api: &Api) -> Self {
        Self {
            document: api.server.get("/api/v1/openapi.json").await.json(),
            called: Mutex::default(),
        }
    }

    fn resolve<'a>(&'a self, schema: &'a Value) -> &'a Value {
        match schema["$ref"].as_str() {
            Some(reference) => self
                .document
                .pointer(&reference[1..])
                .unwrap_or_else(|| panic!("{reference} is missing")),
            None => schema,
        }
    }

    /// The path of the documentation behind a real one. Fixed parts win over
    /// parameters.
    fn template(&self, method: &str, path: &str) -> String {
        let path = path.split('?').next().unwrap();
        let parts: Vec<&str> = path.split('/').collect();
        let matches = |template: &&String| {
            let template: Vec<&str> = template.split('/').collect();
            template.len() == parts.len() && template.iter().zip(&parts).all(|(a, b)| a.starts_with('{') || a == b)
        };
        let paths = self.document["paths"].as_object().unwrap();
        paths
            .iter()
            .filter(|(_, item)| item.get(method).is_some())
            .map(|(path, _)| path)
            .filter(matches)
            .min_by_key(|path| path.matches('{').count())
            .unwrap_or_else(|| panic!("{method} {path} is not part of the public documentation"))
            .clone()
    }

    fn check(&self, method: &str, path: &str, answer: &TestResponse) {
        let template = self.template(method, path);
        let place = format!("{} {template}", method.to_uppercase());
        self.called.lock().unwrap().insert(place.clone());
        let status = answer.status_code().as_u16().to_string();
        let responses = &self.document["paths"][&template][method]["responses"];
        let response = self.resolve(&responses[&status]);
        assert!(response.is_object(), "{place}: {status} is not documented: {}", answer.text());

        let Some(content) = response["content"].as_object() else {
            assert!(
                answer.as_bytes().is_empty(),
                "{place}: {status} has a body, which is not documented"
            );
            return;
        };
        let header = answer.header("content-type");
        let sent = header.to_str().unwrap().split(';').next().unwrap();
        let documented = content
            .iter()
            .find(|(media, _)| *media == sent || media.strip_suffix('*').is_some_and(|kind| sent.starts_with(kind)));
        let (_, media) = documented.unwrap_or_else(|| panic!("{place}: the type {sent} is not documented"));
        if sent != "application/json" {
            return;
        }
        let body: Value = answer.json();
        let mut problems = self.errors(&media["schema"], &body);
        self.undocumented(&media["schema"], &body, "", &mut problems);
        assert!(
            problems.is_empty(),
            "{place}: the answer {status} differs from the documentation:\n{}\n{body:#}",
            problems.join("\n")
        );
    }

    fn errors(&self, schema: &Value, value: &Value) -> Vec<String> {
        let mut root = schema.clone();
        root["components"] = self.document["components"].clone();
        let validator = jsonschema::draft202012::options()
            .should_validate_formats(true)
            .build(&root)
            .unwrap_or_else(|error| panic!("{schema}: {error}"));
        let errors = validator.iter_errors(value);
        errors.map(|error| format!("{}: {error}", error.instance_path)).collect()
    }

    /// Fields nobody can know about. A schema does not forbid them, because
    /// clients have to expect new ones.
    fn undocumented(&self, schema: &Value, value: &Value, place: &str, problems: &mut Vec<String>) {
        let mut parts = vec![self.resolve(schema)];
        let mut known = 0;
        while known < parts.len() {
            for combination in ["allOf", "anyOf", "oneOf"] {
                let members = parts[known][combination].as_array().into_iter().flatten();
                let members: Vec<_> = members.map(|member| self.resolve(member)).collect();
                parts.extend(members);
            }
            known += 1;
        }
        match value {
            Value::Object(object) => {
                let open = parts
                    .iter()
                    .any(|part| part.get("additionalProperties").is_some_and(|more| *more != false));
                let described = parts.iter().any(|part| part.get("properties").is_some());
                if open || !described {
                    return;
                }
                for (field, value) in object {
                    let place = format!("{place}/{field}");
                    match parts.iter().find_map(|part| part["properties"].get(field)) {
                        Some(schema) => self.undocumented(schema, value, &place, problems),
                        None => problems.push(format!("{place}: not in the documentation")),
                    }
                }
            }
            Value::Array(values) => {
                if let Some(items) = parts.iter().find_map(|part| part.get("items")) {
                    for (index, value) in values.iter().enumerate() {
                        self.undocumented(items, value, &format!("{place}/{index}"), problems);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Calls operations and compares requests and answers with the documentation.
struct Caller<'a> {
    api: &'a Api,
    contract: Contract,
}

impl Caller<'_> {
    async fn call(&self, method: &str, path: &str, body: Option<Value>, status: u16) -> Value {
        let lower = method.to_lowercase();
        if let Some(body) = &body {
            let template = self.contract.template(&lower, path);
            let operation = &self.contract.document["paths"][&template][&lower];
            let schema = &operation["requestBody"]["content"]["application/json"]["schema"];
            let problems = self.contract.errors(schema, body);
            assert!(
                problems.is_empty(),
                "{method} {path} accepts {body}, unlike the documentation: {problems:?}"
            );
        }
        let answer = self.api.request(method, &format!("/api/v1{path}"), &self.api.token, body).await;
        assert_eq!(answer.status_code(), status, "{method} {path}: {}", answer.text());
        self.contract.check(&lower, path, &answer);
        serde_json::from_slice(answer.as_bytes()).unwrap_or_default()
    }

    async fn upload(&self, path: &str, form: MultipartForm, status: u16) -> Value {
        let request = self.api.server.post(&format!("/api/v1{path}"));
        let answer = request
            .add_header("Authorization", format!("Bearer {}", self.api.token))
            .multipart(form)
            .await;
        assert_eq!(answer.status_code(), status, "{path}: {}", answer.text());
        self.contract.check("post", path, &answer);
        answer.json()
    }
}

fn id(value: &Value) -> String {
    value["id"].as_str().unwrap_or_else(|| panic!("no id in {value}")).to_owned()
}

/// Fills every area through the API itself, so that requests are compared, too.
/// Returns what to put into the paths of operations that only read.
async fn populate(caller: &Caller<'_>) -> HashMap<&'static str, String> {
    let api = caller.api;
    let station = caller.call("POST", "/stations", Some(json!({"name": "My Radio"})), 201).await;
    let station = id(&station);
    let on = |rest: &str| format!("/stations/{station}/{rest}");

    let first = caller.upload("/songs", song("Blue Monday", b"first"), 201).await;
    let first = id(&first["song"]);
    let second = caller.upload("/songs", song("Temptation", b"second"), 201).await;
    let second = id(&second["song"]);
    let known = caller.upload("/songs", song("Again", b"second"), 200).await;
    assert_eq!(known["duplicate"]["song_id"], second);
    let job = caller.upload("/uploads", song("Ceremony", b"third"), 202).await;
    caller
        .call("PUT", &format!("/songs/{first}"), Some(json!({"album": "Singles 1987"})), 200)
        .await;
    caller
        .call("POST", "/songs/count", Some(json!({"artist_names": ["New Order"]})), 200)
        .await;
    caller.call("POST", "/songs/scan", None, 200).await;
    caller
        .call(
            "POST",
            &format!("/songs/{first}/stations"),
            Some(json!({"station_ids": [station]})),
            200,
        )
        .await;
    caller.call("POST", "/files/folders", Some(json!({"path": "Albums"})), 201).await;
    caller.call("POST", "/files/folders", Some(json!({"path": "Albums"})), 409).await;
    let moved = json!({"from": "Blue Monday.mp3", "to": "Albums/Blue Monday.mp3"});
    caller.call("POST", "/files/move", Some(moved), 204).await;

    let playlist = caller
        .call("POST", "/playlists", Some(json!({"name": "Hits", "mode": "standard"})), 201)
        .await;
    let playlist = id(&playlist);
    let list = |rest: &str| format!("/playlists/{playlist}/{rest}");
    caller
        .call(
            "PUT",
            &format!("/playlists/{playlist}"),
            Some(json!({"description": "The best"})),
            200,
        )
        .await;
    caller
        .call("POST", &list("songs"), Some(json!({"song_ids": [first, second]})), 201)
        .await;
    caller
        .call("PUT", &list("songs/reorder"), Some(json!({"song_ids": [second, first]})), 200)
        .await;
    caller
        .call("PUT", &list("songs/sort"), Some(json!({"by": "file_name", "order": "asc"})), 200)
        .await;

    caller
        .call("POST", &on("songs"), Some(json!({"song_ids": [first, second]})), 201)
        .await;
    let queued = caller
        .call("POST", &on("queue"), Some(json!({"song_ids": [first, second]})), 201)
        .await;
    caller
        .call("POST", &on("queue/insert"), Some(json!({"song_id": first, "position": 0})), 200)
        .await;
    let order = json!({"queue_item_ids": [queued[1]["id"], queued[0]["id"]]});
    caller.call("PUT", &on("queue/reorder"), Some(order), 200).await;
    caller
        .call("DELETE", &on(&format!("queue/{}", queued[1]["id"].as_str().unwrap())), None, 204)
        .await;
    caller.call("POST", &list(&format!("add-to-queue/{station}")), None, 201).await;

    let slot = json!({"day_of_week": 4, "start_time": "18:00", "end_time": "20:00", "playlist_id": playlist, "auto_dj_mode": "random"});
    let schedule = caller.call("POST", &on("schedules"), Some(slot.clone()), 201).await;
    caller.call("POST", &on("schedules"), Some(slot), 409).await;
    caller
        .call(
            "PUT",
            &on(&format!("schedules/{}", id(&schedule))),
            Some(json!({"end_time": "21:00"})),
            200,
        )
        .await;
    let event = json!({"title": "New Year", "start_date": "2026-12-31", "start_time": "22:00", "end_time": "02:00", "playlist_id": playlist,
        "recurrence_type": "custom_days", "recurrence_days": [0, 3], "recurrence_end_date": "2027-02-01"});
    let event = caller.call("POST", &on("schedule-events"), Some(event), 201).await;
    let changes = json!({"title": "Party", "recurrence_days": [0, 4]});
    caller
        .call("PUT", &on(&format!("schedule-events/{}", id(&event))), Some(changes), 200)
        .await;
    let weighted = json!({"playlist_id": playlist, "weight": 2});
    let weighted = caller.call("POST", &on("auto-fill/playlists"), Some(weighted), 201).await;
    caller
        .call(
            "PUT",
            &on(&format!("auto-fill/playlists/{}", id(&weighted))),
            Some(json!({"weight": 3})),
            200,
        )
        .await;
    caller
        .call(
            "PUT",
            &on("auto-fill"),
            Some(json!({"source_type": "weighted_playlists", "min_song_gap": 1})),
            200,
        )
        .await;
    caller.call("POST", &on("auto-fill/trigger"), None, 200).await;

    let mount = json!({"path": "/hd.flac", "format": "flac", "bitrate_kbps": 0, "sample_rate": 44100, "channels": 2});
    let mount = caller.call("POST", &on("mounts"), Some(mount), 201).await;
    caller
        .call(
            "PUT",
            &on(&format!("mounts/{}", id(&mount))),
            Some(json!({"name": "Lossless"})),
            200,
        )
        .await;
    let settings: Value = caller.call("GET", &on("live/settings"), None, 200).await;
    let mut changed = settings.clone();
    changed.as_object_mut().unwrap().remove("connection");
    changed["enabled"] = true.into();
    caller.call("PUT", &on("live/settings"), Some(changed), 200).await;
    caller.call("POST", &on("live/disconnect"), None, 409).await;
    let dj = json!({"username": "ian", "password": "safe-password", "enforce_schedule": true,
        "schedule": [{"day_of_week": 0, "start_time": "10:00", "end_time": "12:00"}]});
    let dj = caller.call("POST", &on("streamers"), Some(dj), 201).await;
    caller
        .call(
            "PUT",
            &on(&format!("streamers/{}", id(&dj))),
            Some(json!({"display_name": "Ian"})),
            200,
        )
        .await;

    // Templates belong to the administration of the server.
    let template = json!({"name": "Hello", "kind": "handlebars", "content": "Hello {{next.title}}", "language": "en"});
    let template = api.request("POST", "/api/admin/tts/templates", &api.session, Some(template)).await;
    let template = id(&template.json());
    let rule = json!({"template_id": template, "trigger": "song", "placement": "before", "every_n": 3, "times": [], "window_start": "08:00:00", "window_end": "20:00:00"});
    let rule = caller.call("POST", &on("tts/rules"), Some(rule.clone()), 201).await;
    let changed = json!({"template_id": template, "trigger": "schedule", "placement": "after", "times": ["12:00:00"], "days": [0]});
    caller
        .call("PUT", &on(&format!("tts/rules/{}", id(&rule))), Some(changed), 200)
        .await;
    let block = caller
        .call("POST", &on("tts/blocks"), Some(json!({"template_id": template})), 201)
        .await;
    caller
        .call("POST", &on(&format!("tts/blocks/{}/regenerate", id(&block))), None, 202)
        .await;

    caller
        .call(
            "PUT",
            &format!("/stations/{station}"),
            Some(json!({"transition_mode": "off", "description": "All day"})),
            200,
        )
        .await;
    for (action, status) in [("skip", 400), ("pause", 400), ("stop", 200)] {
        caller.call("POST", &on(&format!("stream/{action}")), None, status).await;
    }

    // What only a running station writes.
    let folder = api.recordings.join(&station);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("show.mp3"), b"a recorded show").unwrap();
    let path = format!("{station}/show.mp3");
    sqlx::query(
        "INSERT INTO live_broadcasts (station_id, streamer_name, ended_at, recording_path, recording_format, recording_bytes) \
         VALUES ($1::uuid, 'Ian', NOW(), $2, 'mp3', 15)",
    )
    .bind(&station)
    .bind(&path)
    .execute(&api.db)
    .await
    .unwrap();
    for (kind, ended) in [("song", true), ("live", true), ("tts", false)] {
        sqlx::query(
            "INSERT INTO play_history (station_id, kind, song_id, title, artist, started_at, ended_at, listeners_start, listeners_end) \
             VALUES ($1::uuid, $2, $3::uuid, 'Title', 'Artist', NOW(), CASE WHEN $4 THEN NOW() END, 3, CASE WHEN $4 THEN 4 END)",
        )
        .bind(&station)
        .bind(kind)
        .bind((kind == "song").then_some(&first))
        .bind(ended)
        .execute(&api.db)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO listener_sessions (station_id, mount_id, listener_hash, user_agent, connected_at) \
         SELECT station_id, id, '\\x01', 'VLC/3.0', NOW() - INTERVAL '5 minutes' FROM station_mounts",
    )
    .execute(&api.db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO listener_stats (station_id, listeners, recorded_at) VALUES ($1::uuid, 2, NOW() - INTERVAL '1 hour')")
        .bind(&station)
        .execute(&api.db)
        .await
        .unwrap();

    HashMap::from([
        ("stations", station),
        ("songs", first),
        ("playlists", playlist),
        ("uploads", job["job_id"].as_str().unwrap().to_owned()),
        ("broadcasts", api.id_of("SELECT id FROM live_broadcasts").await),
    ])
}

/// A path with real ids, by the part before each parameter.
fn fill(template: &str, ids: &HashMap<&str, String>) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in template.split('/') {
        let part = if part.starts_with('{') {
            ids.get(parts.last()?).map(String::as_str)?
        } else {
            part
        };
        // An id is not the name of a collection.
        parts.push(part);
    }
    Some(parts.join("/"))
}

#[sqlx::test(migrations = "./migrations")]
async fn every_answer_matches_the_documentation(pool: PgPool) {
    let api = Api::new(pool).await;
    let caller = Caller {
        contract: Contract::load(&api).await,
        api: &api,
    };
    let ids = populate(&caller).await;

    // New areas are read as soon as they are documented.
    for (template, item) in caller.contract.document["paths"].as_object().unwrap() {
        let content = &item["get"]["responses"]["200"]["content"];
        if content.is_null() || content.get("text/event-stream").is_some() || template == "/songs/{id}/cover" {
            continue;
        }
        match fill(template, &ids) {
            Some(path) => {
                caller.call("GET", &path, None, 200).await;
            }
            None => println!("GET {template} was not compared: `populate` creates nothing to read there"),
        }
    }
    let (station, first) = (&ids["stations"], &ids["songs"]);
    caller.call("GET", &format!("/songs/{first}/cover"), None, 404).await;
    caller
        .call("GET", &format!("/stations/{station}/stream/status?verify_output=true"), None, 200)
        .await;
    caller
        .call("GET", &format!("/stations/{station}/history?kind=song&per_page=1"), None, 200)
        .await;
    let page = caller.call("GET", "/songs/search?q=NEW%20ORDER&page=2&per_page=1", None, 200).await;
    assert_eq!((page["page"].as_i64(), page["per_page"].as_i64()), (Some(2), Some(1)));
    assert_eq!(page["songs"].as_array().unwrap().len(), 1);

    caller.call("GET", "/stations/nowhere", None, 404).await;
    caller
        .call(
            "POST",
            &format!("/stations/{station}/schedules"),
            Some(json!({"day_of_week": 1, "start_time": "10:00", "end_time": "11:00"})),
            400,
        )
        .await;
    let recording = format!("/stations/{station}/broadcasts/{}/recording", ids["broadcasts"]);
    caller.call("DELETE", &recording, None, 204).await;
    caller.call("DELETE", &recording, None, 404).await;
    caller
        .call("DELETE", &format!("/songs/{first}/stations/{station}"), None, 204)
        .await;
    caller.call("DELETE", "/songs/missing", None, 200).await;
    caller.call("DELETE", "/files/folders?path=Albums", None, 200).await;
    caller.call("DELETE", &format!("/playlists/{}", ids["playlists"]), None, 204).await;
    caller.call("DELETE", &format!("/stations/{station}"), None, 204).await;

    let called = caller.contract.called.lock().unwrap().len();
    assert!(called > 80, "only {called} operations were compared");
}

#[sqlx::test(migrations = "./migrations")]
async fn v1_is_the_public_part_only(pool: PgPool) {
    let api = Api::new(pool).await;
    for (method, path) in [
        ("GET", "users"),
        ("GET", "roles"),
        ("GET", "auth/me"),
        ("GET", "api-keys"),
        ("GET", "admin/icecast"),
        ("GET", "admin/settings"),
        ("GET", "setup/status"),
        ("GET", "ws"),
        ("GET", "docs"),
        ("POST", "auth/login"),
        // The operation exists, but not with this method.
        ("PATCH", "stations"),
        ("GET", "v1/stations"),
        ("GET", "songs/"),
        ("GET", "songs/../users"),
        ("GET", "%75sers"),
        ("GET", "no-such-thing"),
        ("GET", ""),
    ] {
        for token in [&api.token, &api.session] {
            let answer = api.request(method, &format!("/api/v1/{path}"), token, None).await;
            assert_error(&answer, 404, "NOT_FOUND");
        }
    }
    // Same handlers, same answers.
    let created = api
        .request("POST", "/api/v1/stations", &api.token, Some(json!({"name": "Radio"})))
        .await;
    assert_eq!(created.status_code(), 201);
    let (public, panel) = (
        api.request("GET", "/api/v1/stations/radio?x=1", &api.token, None).await,
        api.request("GET", "/api/stations/radio", &api.session, None).await,
    );
    assert_eq!(public.json::<Value>(), panel.json::<Value>());
    // The version is not optional where there is no other.
    let missing = api.request("GET", "/api/openapi.json", &api.token, None).await;
    assert_error(&missing, 404, "NOT_FOUND");
}

#[sqlx::test(migrations = "./migrations")]
async fn requests_are_limited_per_token_and_address(pool: PgPool) {
    let api = Api::new(pool).await;
    let other = api.create_token(json!({"name": "Other"})).await;

    let answer = api.request("GET", "/api/v1/stations", &api.token, None).await;
    let left = number(answer.headers(), "x-ratelimit-remaining");
    assert_eq!((number(answer.headers(), "x-ratelimit-limit"), left), (300, 299));
    assert!((1..=60).contains(&number(answer.headers(), "x-ratelimit-reset")));
    // The unversioned API is no way around it.
    let answer = api.request("GET", "/api/stations", &api.token, None).await;
    assert_eq!(number(answer.headers(), "x-ratelimit-remaining"), 298);
    for _ in 0..298 {
        let answer = api.request("GET", "/api/v1/health", &api.token, None).await;
        assert_eq!(answer.status_code(), 200);
    }
    let refused = api.request("GET", "/api/v1/stations", &api.token, None).await;
    assert_error(&refused, 429, "RATE_LIMITED");
    assert_eq!(number(refused.headers(), "x-ratelimit-remaining"), 0);
    assert_eq!(
        number(refused.headers(), "retry-after"),
        number(refused.headers(), "x-ratelimit-reset")
    );

    let answer = api.request("GET", "/api/v1/stations", &other, None).await;
    assert_eq!(number(answer.headers(), "x-ratelimit-remaining"), 299);
    let panel = api.request("GET", "/api/v1/stations", &api.session, None).await;
    assert_eq!(panel.status_code(), 200);
    assert!(panel.maybe_header("x-ratelimit-limit").is_none(), "the panel is not limited");

    // Without a token the address counts, also for guesses.
    let anonymous = api.server.get("/api/v1/nowplaying").await;
    assert_eq!(number(anonymous.headers(), "x-ratelimit-remaining"), 299);
    for _ in 0..299 {
        assert_error(
            &api.request("GET", "/api/v1/health", "sur_guess", None).await,
            401,
            "AUTH_INVALID_KEY",
        );
    }
    assert_error(&api.server.get("/api/v1/nowplaying").await, 429, "RATE_LIMITED");
    assert_error(&api.request("GET", "/api/v1/health", "sur_guess", None).await, 429, "RATE_LIMITED");
    let panel = api.server.get("/api/nowplaying").await;
    assert_eq!(panel.status_code(), 200, "players outside of v1 are not limited");
}

#[sqlx::test(migrations = "./migrations")]
async fn files_come_with_ranges_and_a_token_in_the_address(pool: PgPool) {
    let api = Api::new(pool).await;
    let caller = Caller {
        contract: Contract::load(&api).await,
        api: &api,
    };
    let ids = populate(&caller).await;
    let song = format!("/api/v1/songs/{}/file", ids["songs"]);
    let recording = format!("/api/v1/stations/my-radio/broadcasts/{}/recording", ids["broadcasts"]);

    let answer = api.server.get(&format!("{song}?token={}", api.token)).await;
    assert_eq!(
        (answer.status_code().as_u16(), answer.as_bytes().as_ref()),
        (200, b"first".as_slice())
    );
    let answer = api
        .server
        .get(&format!("{recording}?download=1&token={}", api.token))
        .add_header("Range", "bytes=2-9")
        .await;
    assert_eq!(
        (answer.status_code().as_u16(), answer.as_bytes().as_ref()),
        (206, b"recorded".as_slice())
    );
    assert!(answer.maybe_header("content-disposition").is_some());

    // Such a token has the same limits as in a header.
    let metadata = api.create_token(json!({"name": "Site", "scopes": ["metadata:read"]})).await;
    assert_error(
        &api.server.get(&format!("{song}?token={metadata}")).await,
        403,
        "TOKEN_SCOPE_MISSING",
    );
    // Other operations do not take it.
    let answer = api.server.get(&format!("/api/v1/stations?token={}", api.token)).await;
    assert_error(&answer, 401, "AUTH_MISSING");
}

#[sqlx::test(migrations = "./migrations")]
async fn other_websites_may_use_the_api(pool: PgPool) {
    let api = Api::new(pool).await;
    let preflight = api
        .server
        .method(Method::OPTIONS, "/api/v1/stations")
        .add_header("Origin", "https://radio.example")
        .add_header("Access-Control-Request-Method", "POST")
        .add_header("Access-Control-Request-Headers", "authorization,content-type")
        .await;
    assert_eq!(preflight.status_code(), 200);
    // A wildcard would not include `Authorization`.
    assert_eq!(preflight.header("access-control-allow-headers"), "authorization,content-type");
    for path in ["/api/v1/stations", "/api/v1/users"] {
        let answer = api.request("GET", path, &api.token, None).await;
        assert_eq!(answer.header("access-control-allow-origin"), "*", "{path}");
        let exposed = answer.header("access-control-expose-headers");
        assert!(exposed.to_str().unwrap().contains("x-ratelimit-remaining"), "{path}");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn what_is_on_air_is_streamed(pool: PgPool) {
    let app = api_common::create_test_app(pool.clone());
    sqlx::query("INSERT INTO users (username, password_hash, role) VALUES ('admin', '', 'admin')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO stations (name, slug, created_by) SELECT 'Radio', 'radio', id FROM users")
        .execute(&pool)
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await });

    let mut answer = reqwest::get(format!("http://{address}/api/v1/sse/nowplaying")).await.unwrap();
    assert_eq!(answer.headers()["content-type"], "text/event-stream");
    let read = async {
        let mut text = String::new();
        while !text.contains("\n\n") {
            text.push_str(std::str::from_utf8(&answer.chunk().await.unwrap().unwrap()).unwrap());
        }
        text
    };
    let text = tokio::time::timeout(std::time::Duration::from_secs(10), read).await.unwrap();
    let event: Value = serde_json::from_str(text.trim().strip_prefix("data: ").unwrap()).unwrap();
    assert_eq!(
        (&event["station"], &event["np"]["station"]["name"]),
        (&json!("radio"), &json!("Radio"))
    );
}
