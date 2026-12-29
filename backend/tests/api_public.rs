//! `/api/v1` and whether its documentation tells the truth.

mod api_common;

use std::collections::{BTreeSet, HashMap};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Mutex;

use api_common::wav;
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
        self.call_with(&self.api.token, method, path, body, status).await
    }

    async fn call_with(&self, token: &str, method: &str, path: &str, body: Option<Value>, status: u16) -> Value {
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
        let answer = self.api.request(method, &format!("/api/v1{path}"), token, body).await;
        assert_eq!(answer.status_code(), status, "{method} {path}: {}", answer.text());
        self.contract.check(&lower, path, &answer);
        serde_json::from_slice(answer.as_bytes()).unwrap_or_default()
    }

    async fn create(&self, path: &str, body: Value) -> String {
        id(&self.call("POST", path, Some(body), 201).await)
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

    /// The bodies webhooks have sent, compared with what is said about them.
    async fn check_webhook_bodies(&self) {
        let bodies: Vec<(String, Value)> = sqlx::query_as("SELECT event_type, payload FROM webhook_deliveries")
            .fetch_all(&self.api.db)
            .await
            .unwrap();
        assert!(!bodies.is_empty());
        for (event_type, body) in bodies {
            let call = &self.contract.document["webhooks"][&event_type]["post"];
            let schema = &call["requestBody"]["content"]["application/json"]["schema"];
            let mut problems = self.contract.errors(schema, &body);
            self.contract.undocumented(schema, &body, "", &mut problems);
            assert!(problems.is_empty(), "{event_type}:\n{}\n{body:#}", problems.join("\n"));
        }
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
        .call(
            "PUT",
            &format!("/songs/{first}"),
            Some(json!({"album": "Singles 1987", "valid_from": "2020-01-01", "valid_until": null})),
            200,
        )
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
            Some(json!({"description": "The best", "record_format": "opus", "record_bitrate_kbps": 96})),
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

    let (jingle_set, jingle) = populate_jingles(caller, &station, &playlist).await;
    populate_program(caller, &station, &playlist, &jingle_set).await;
    let (campaign, spot) = populate_campaigns(caller, &station, &jingle_set).await;
    let webhook = populate_webhooks(caller, &station).await;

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
    let program = json!({"enabled": true, "format": "opus", "bitrate_kbps": 96, "segment_minutes": 30, "keep_days": 0, "max_gb": 0});
    caller.call("PUT", &on("program-recording"), Some(program), 200).await;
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
    let one_off = json!({"one_off": {"content": "Hello {{next.title}}", "language": "en"}});
    caller.call("POST", &on("tts/blocks"), Some(one_off), 201).await;
    caller
        .call("POST", &on(&format!("tts/blocks/{}/regenerate", id(&block))), None, 202)
        .await;

    caller
        .call(
            "PUT",
            &format!("/stations/{station}"),
            Some(json!({"transition_mode": "off", "description": "All day", "loudness_enabled": true, "loudness_target": -16.5})),
            200,
        )
        .await;
    caller.call("PUT", &on("stereo-tool"), Some(json!({"enabled": true})), 200).await;
    let mastering = json!({"enabled": true, "preset": "speech_general", "settings": {"leveler_speed": 55, "mono": 1}, "scope": "all"});
    caller.call("PUT", &on("master-me"), Some(mastering), 200).await;
    let emergency = json!({"enabled": true, "playlist_id": playlist, "after_seconds": 20});
    caller.call("PUT", &on("emergency"), Some(emergency), 200).await;
    let preset = format!("/api/v1{}", on("stereo-tool/preset?file_name=loud.sts"));
    let uploaded = api
        .server
        .put(&preset)
        .add_header("Authorization", format!("Bearer {}", api.token))
        .bytes("[Bass Boost]\nOn=1\n".into())
        .await;
    assert_eq!(uploaded.status_code(), 200, "{}", uploaded.text());
    caller.contract.check("put", &on("stereo-tool/preset"), &uploaded);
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
    sqlx::query(
        "WITH show AS (UPDATE live_broadcasts SET tracklist = true, recording_ms = 1000 RETURNING id) \
         INSERT INTO broadcast_tracks (broadcast_id, song_id, title, artist, artists, duration_ms, started_at, offset_ms) \
         SELECT id, $1::uuid, 'Blue Monday', 'New Order', ARRAY['New Order'], 448000, NOW(), 0 FROM show",
    )
    .bind(&first)
    .execute(&api.db)
    .await
    .unwrap();
    std::fs::create_dir_all(folder.join("program")).unwrap();
    std::fs::write(folder.join("program/now.mp3"), b"the program").unwrap();
    sqlx::query(
        "INSERT INTO station_program_recordings (station_id, path, format, started_at, ended_at, bytes) \
         VALUES ($1::uuid, $1 || '/program/now.mp3', 'mp3', NOW() - INTERVAL '1 hour', NOW(), 11)",
    )
    .bind(&station)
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

    populate_duplicates(caller).await;

    HashMap::from([
        ("stations", station),
        ("songs", first),
        ("playlists", playlist),
        ("uploads", job["job_id"].as_str().unwrap().to_owned()),
        ("broadcasts", api.id_of("SELECT id FROM live_broadcasts").await),
        ("program-recordings", api.id_of("SELECT id FROM station_program_recordings").await),
        ("items", jingle),
        ("campaigns", campaign),
        ("spots", spot),
        ("webhooks", webhook),
    ])
}

/// Songs with the same name: finds them, merges two and tells one apart.
async fn populate_duplicates(caller: &Caller<'_>) {
    let mut songs = Vec::new();
    for (title, audio) in [
        ("Regret", &b"fourth"[..]),
        ("REGRET!", &b"fifth"[..]),
        ("Regret (feat. Nobody)", &b"sixth"[..]),
    ] {
        songs.push(id(&caller.upload("/songs", song(title, audio), 201).await["song"]));
    }
    // No length can be read in these files.
    sqlx::query("UPDATE songs SET duration = 250, loudness = -12.5 WHERE title ILIKE 'regret%'")
        .execute(&caller.api.db)
        .await
        .unwrap();
    let page = caller.call("GET", "/songs/duplicates?page=1&per_page=5", None, 200).await;
    assert_eq!(page["groups"][0]["songs"].as_array().unwrap().len(), 3, "{page}");

    let path = "/songs/duplicates/merge";
    let merge = json!({"keep": songs[0], "remove": [songs[1]]});
    let kept = caller.call("POST", path, Some(merge.clone()), 200).await;
    assert_eq!(id(&kept), songs[0]);
    caller.call("POST", path, Some(merge), 404).await;
    let itself = json!({"keep": songs[0], "remove": [songs[0]]});
    caller.call("POST", path, Some(itself), 400).await;

    let path = "/songs/duplicates/dismiss";
    caller
        .call("POST", path, Some(json!({"song_ids": [songs[0], songs[2]]})), 204)
        .await;
    let page = caller.call("GET", "/songs/duplicates", None, 200).await;
    assert_eq!(page["total"], 0, "{page}");
}

/// Sets, uploads, rules of every trigger, and jingles in the queue. Returns a
/// set and one of its jingles.
async fn populate_jingles(caller: &Caller<'_>, station: &str, playlist: &str) -> (String, String) {
    let on = |rest: &str| format!("/stations/{station}/jingles/{rest}");
    let set = caller.create(&on("sets"), json!({"name": "Station ID"})).await;
    caller.call("POST", &on("sets"), Some(json!({"name": "Station ID"})), 409).await;
    let other = caller
        .create(
            &on("sets"),
            json!({"name": "News", "playback_order": "sequential", "show_title": true}),
        )
        .await;
    let changes = json!({"name": "Station ID", "playback_order": "random"});
    caller.call("PUT", &on(&format!("sets/{set}")), Some(changes), 200).await;

    let file = |name: &str, bytes: Vec<u8>| Part::bytes(bytes).file_name(name.to_owned());
    let files = MultipartForm::new()
        .add_part("file", file("Morning.wav", wav(0.0, 1.0, 0.0)))
        .add_part("file", file("Evening.wav", wav(0.0, 1.0, 0.0)))
        .add_part("file", file("notes.txt", b"no sound".to_vec()));
    let uploaded = caller.upload(&on(&format!("sets/{set}/jingles")), files, 201).await;
    assert_eq!(uploaded["errors"][0]["code"], "JINGLE_FILE_INVALID", "{uploaded}");
    let (morning, evening) = (id(&uploaded["jingles"][0]), id(&uploaded["jingles"][1]));
    let order = json!({"jingle_ids": [evening, morning]});
    caller.call("PUT", &on(&format!("sets/{set}/order")), Some(order), 200).await;
    let renamed = json!({"name": "Good morning", "enabled": true, "valid_from": null, "valid_until": "2099-12-31"});
    caller.call("PUT", &on(&format!("items/{morning}")), Some(renamed), 200).await;

    for condition in [
        json!({"trigger": "song", "placement": "before", "match_artist": "Order", "every_n": 2, "window_start": "22:00", "window_end": "02:00:00"}),
        json!({"trigger": "playlist_start", "placement": "before", "playlist_id": playlist}),
        json!({"trigger": "playlist_end", "placement": "after", "playlist_id": playlist}),
        json!({"trigger": "schedule", "placement": "after", "times": ["12:00", "18:00:00"], "days": [0, 6]}),
        json!({"trigger": "interval", "placement": "after", "every_minutes": 30, "enabled": false, "holiday_rule": "skip",
            "valid_from": "2026-12-01", "valid_until": "2026-12-31"}),
    ] {
        let mut rule = condition;
        rule["set_id"] = set.as_str().into();
        caller.create(&on("rules"), rule).await;
    }
    let incomplete = json!({"set_id": set, "trigger": "schedule", "placement": "after"});
    caller.call("POST", &on("rules"), Some(incomplete), 400).await;
    let rule = json!({"set_id": other, "trigger": "interval", "placement": "before"});
    let rule = on(&format!("rules/{}", caller.create(&on("rules"), rule).await));
    let changed = json!({"set_id": other, "trigger": "interval", "placement": "before", "every_minutes": 15, "name": "News"});
    caller.call("PUT", &rule, Some(changed), 200).await;
    caller.call("DELETE", &rule, None, 204).await;

    let queued = caller.create(&on("queue"), json!({"set_id": set})).await;
    let beside = json!({"jingle_id": morning, "queue_item_id": queued, "placement": "after"});
    caller.create(&on("queue"), beside).await;
    caller.call("POST", &on("queue"), Some(json!({"set_id": other})), 409).await;
    // What it does on a running station has tests of its own.
    let at_once = json!({"jingle_id": morning, "duck": true, "duck_db": -9.5});
    caller.call("POST", &on("play"), Some(at_once), 409).await;
    caller
        .call("POST", &on("play"), Some(json!({"jingle_id": Uuid::new_v4()})), 404)
        .await;
    caller.call("POST", &on("stop"), None, 409).await;
    let queue = caller.call("GET", &format!("/stations/{station}/queue"), None, 200).await;
    let jingles = queue.as_array().unwrap().iter().filter(|item| item["kind"] == "jingle");
    assert_eq!(jingles.count(), 2, "{queue}");

    caller.call("DELETE", &on(&format!("items/{evening}")), None, 204).await;
    caller.call("DELETE", &on(&format!("sets/{other}")), None, 204).await;
    (set, morning)
}

/// Campaigns with spots and plays, and breaks. Returns a campaign and one of
/// its spots.
async fn populate_campaigns(caller: &Caller<'_>, station: &str, jingle_set: &str) -> (String, String) {
    let on = |rest: &str| format!("/stations/{station}/{rest}");
    let settings = json!({"name": "Spring", "advertiser": "Acme", "starts_on": "2026-01-01", "ends_on": "2126-01-01", "plays_per_day": 8,
        "days": [0, 1, 2, 3, 4, 5, 6], "window_start": "06:00:00", "window_end": "20:00:00", "total_plays": 500});
    let campaign = caller.create(&on("campaigns"), settings.clone()).await;
    let one = on(&format!("campaigns/{campaign}"));
    caller.call("PUT", &one, Some(settings.clone()), 200).await;
    let mut wrong = settings.clone();
    wrong["ends_on"] = "2025-12-31".into();
    caller.call("POST", &on("campaigns"), Some(wrong), 400).await;

    let file = |name: &str, bytes: Vec<u8>| Part::bytes(bytes).file_name(name.to_owned());
    let files = MultipartForm::new()
        .add_part("file", file("Sale.wav", wav(0.0, 1.0, 0.0)))
        .add_part("file", file("Last days.wav", wav(0.0, 1.0, 0.0)))
        .add_part("file", file("notes.txt", b"no sound".to_vec()));
    let uploaded = caller.upload(&format!("{one}/spots"), files, 201).await;
    let (spot, other) = (id(&uploaded["spots"][0]), id(&uploaded["spots"][1]));
    caller
        .call("PUT", &format!("{one}/spots/{spot}"), Some(json!({"weight": 3})), 200)
        .await;
    caller.call("DELETE", &format!("{one}/spots/{other}"), None, 204).await;
    sqlx::query(
        "INSERT INTO ad_plays (station_id, campaign_id, spot_id, queue_item_id, campaign_name, advertiser, spot_name, duration_ms,
                               started_at, ended_at, seconds_heard, completed, listeners)
         VALUES ($1::uuid, $2::uuid, $3::uuid, uuid_generate_v4(), 'Spring', 'Acme', 'Sale', 1000, NOW(), NOW(), 1, true, 3)",
    )
    .bind(station)
    .bind(&campaign)
    .bind(&spot)
    .execute(&caller.api.db)
    .await
    .unwrap();

    let ended = caller.create(&on("campaigns"), settings).await;
    caller.call("DELETE", &on(&format!("campaigns/{ended}")), None, 204).await;

    let at_times = json!({"name": "News", "times": ["12:00:00"], "days": [0], "max_seconds": 90, "opening_set_id": jingle_set});
    caller.create(&on("ad-breaks"), at_times).await;
    let often = json!({"every_minutes": 30, "max_seconds": 60});
    let often = on(&format!("ad-breaks/{}", caller.create(&on("ad-breaks"), often).await));
    let changed = json!({"every_minutes": 20, "max_seconds": 60, "closing_set_id": jingle_set});
    caller.call("PUT", &often, Some(changed), 200).await;
    caller.call("DELETE", &often, None, 204).await;
    caller.call("POST", &on("ad-breaks"), Some(json!({"max_seconds": 60})), 400).await;
    (campaign, spot)
}

/// Clocks, rotations, schedules, events and AutoDJ with every source, pace and
/// start mode.
async fn populate_program(caller: &Caller<'_>, station: &str, playlist: &str, jingle_set: &str) {
    let on = |rest: &str| format!("/stations/{station}/{rest}");
    let items = json!([
        {"source_type": "playlist", "playlist_id": playlist, "count": 2, "mode": "oldest"},
        {"source_type": "jingle_set", "jingle_set_id": jingle_set},
        {"source_type": "station_library", "mode": "sequential"},
        {"source_type": "global_library", "mode": "random"},
    ]);
    let clock = caller.create(&on("clocks"), json!({"name": "Day", "items": items})).await;
    let clock_path = on(&format!("clocks/{clock}"));
    caller
        .call("POST", &on("clocks"), Some(json!({"name": "Day", "items": items})), 409)
        .await;
    let silent = json!({"name": "Jingles", "items": [items[1]]});
    caller.call("POST", &on("clocks"), Some(silent), 400).await;
    let changed = json!({"name": "Daytime", "items": items});
    caller.call("PUT", &clock_path, Some(changed), 200).await;

    let mut rotations = Vec::new();
    for pace in [
        json!({"pace": "songs", "every": 4, "name": "New releases"}),
        json!({"pace": "minutes", "every": 45, "mode": "reverse", "days": [5, 6]}),
        json!({"pace": "hourly", "minute_of_hour": 30, "window_start": "22:00", "window_end": "02:00"}),
    ] {
        let mut rotation = pace;
        rotation["playlist_id"] = playlist.into();
        rotations.push(caller.create(&on("rotations"), rotation).await);
    }
    rotations.reverse();
    let order = json!({"rotation_ids": rotations});
    caller.call("PUT", &on("rotations/order"), Some(order), 200).await;
    let rotation = on(&format!("rotations/{}", rotations[0]));
    let disabled = json!({"playlist_id": playlist, "pace": "hourly", "enabled": false});
    caller.call("PUT", &rotation, Some(disabled), 200).await;
    let half_open = json!({"playlist_id": playlist, "pace": "songs", "window_start": "22:00"});
    caller.call("PUT", &rotation, Some(half_open), 400).await;
    caller.call("DELETE", &on(&format!("rotations/{}", rotations[2])), None, 204).await;

    let holiday = json!({"name": "Christmas", "date": "2026-12-25", "yearly": true});
    let holiday = on(&format!("holidays/{}", caller.create(&on("holidays"), holiday).await));
    let moved = json!({"name": "Easter Monday", "date": "2027-03-29"});
    caller.call("PUT", &holiday, Some(moved), 200).await;
    let nameless = json!({"name": " ", "date": "2027-03-29"});
    caller.call("PUT", &holiday, Some(nameless), 400).await;

    let slot = json!({"day_of_week": 4, "start_time": "18:00", "end_time": "20:00", "playlist_id": playlist, "auto_dj_mode": "random"});
    let schedule = caller.create(&on("schedules"), slot.clone()).await;
    caller.call("POST", &on("schedules"), Some(slot), 409).await;
    let schedule = on(&format!("schedules/{schedule}"));
    let changes = json!({"end_time": "21:00", "holiday_rule": "skip", "excluded_dates": ["2027-01-01"]});
    caller.call("PUT", &schedule, Some(changes), 200).await;
    for (day, (start_mode, source)) in [
        ("queue", "clock"),
        ("next", "clock"),
        ("exact", "clock"),
        ("exact", "weighted_playlists"),
    ]
    .into_iter()
    .enumerate()
    {
        let clock = (source == "clock").then_some(&clock);
        let slot = json!({"day_of_week": day, "start_time": "22:00", "end_time": "02:00", "source_type": source, "clock_id": clock,
            "start_mode": start_mode});
        caller.create(&on("schedules"), slot).await;
        let event = json!({"start_date": format!("2027-01-0{}", day + 1), "start_time": "10:00", "end_time": "11:00", "source_type": source,
            "clock_id": clock, "start_mode": start_mode, "auto_dj_songs_ahead": 3});
        caller.create(&on("schedule-events"), event).await;
    }
    let event = json!({"title": "New Year", "start_date": "2026-12-31", "start_time": "22:00", "end_time": "02:00", "playlist_id": playlist,
        "recurrence_type": "custom_days", "recurrence_days": [0, 3], "recurrence_end_date": "2027-02-01"});
    let event = on(&format!("schedule-events/{}", caller.create(&on("schedule-events"), event).await));
    let changes = json!({"title": null, "recurrence_days": [0, 4], "recurrence_end_date": null, "recurrence_count": 5,
        "holiday_rule": "only", "excluded_dates": ["2027-01-04"]});
    caller.call("PUT", &event, Some(changes), 200).await;
    let unknown = json!({"playlist_id": Uuid::nil()});
    caller.call("PUT", &event, Some(unknown), 404).await;
    caller.call("DELETE", &event, None, 204).await;
    caller.call("DELETE", &schedule, None, 204).await;

    let weighted = json!({"playlist_id": playlist, "weight": 2});
    let weighted = caller.create(&on("auto-fill/playlists"), weighted).await;
    let weighted = on(&format!("auto-fill/playlists/{weighted}"));
    caller.call("PUT", &weighted, Some(json!({"weight": 3})), 200).await;
    for settings in [
        json!({"source_type": "weighted_playlists", "min_song_gap": 1}),
        json!({"source_type": "playlist", "source_playlist_id": playlist, "mode": "shuffle", "song_separation_minutes": 60}),
        json!({"source_type": "clock", "clock_id": clock, "songs_ahead": 8}),
    ] {
        caller.call("PUT", &on("auto-fill"), Some(settings), 200).await;
        caller.call("POST", &on("auto-fill/trigger"), None, 200).await;
    }
    caller.call("PUT", &on("auto-fill"), Some(json!({"clock_id": null})), 400).await;
    caller.call("DELETE", &clock_path, None, 409).await;
}

/// Webhooks of every kind, and every event sent to an address that is refused.
/// Returns the webhook that has deliveries.
async fn populate_webhooks(caller: &Caller<'_>, station: &str) -> String {
    let base = format!("/stations/{station}/webhooks");
    let events = json!(["song.changed", "live.started"]);
    for (kind, config) in [
        ("discord", json!({"url": "https://discord.com/api/webhooks/1/abc"})),
        ("slack", json!({"url": "https://hooks.slack.com/services/T/B/x"})),
        ("telegram", json!({"chat_id": "@myradio", "token": "123456:ABC-def"})),
        ("tunein", json!({"partner_id": "p", "partner_key": "k", "station_key_id": "s12345"})),
    ] {
        let webhook = json!({"name": kind, "kind": kind, "events": events, "config": config, "enabled": false});
        caller.create(&base, webhook).await;
    }
    let private = json!({"name": "Mine", "kind": "generic", "events": events, "config": {"url": "http://localhost:9/", "secret": "s"}});
    // Only administrators may reach the network of the server, and a limited
    // token of one does not count.
    let limited = json!({"name": "Webhooks", "scopes": ["webhooks:write"]});
    let limited = caller.api.create_token(limited).await;
    let webhook = id(&caller.call_with(&limited, "POST", &base, Some(private.clone()), 201).await);
    let path = format!("{base}/{webhook}");
    let document = &caller.contract.document["components"]["schemas"]["WebhookEventType"]["enum"];
    for event_type in document.as_array().unwrap() {
        let system = event_type.as_str().unwrap().starts_with("backup.");
        let test = json!({"event_type": event_type});
        let delivery = caller
            .call("POST", &format!("{path}/test"), Some(test), if system { 400 } else { 200 })
            .await;
        assert!(system || delivery["error"] == "address_refused", "{delivery}");
    }
    caller.check_webhook_bodies().await;
    let page = caller.call("GET", &format!("{path}/deliveries?per_page=2"), None, 200).await;
    assert_eq!(page["deliveries"].as_array().unwrap().len(), 2, "{page}");
    let renamed = json!({"name": "My program", "message": ""});
    caller.call_with(&limited, "PUT", &path, Some(renamed), 200).await;
    caller.call("POST", &base, Some(json!({"name": "Nothing"})), 400).await;

    for message in ["{{artist}} - {{title}}", "{{nonsense}}"] {
        let preview = json!({"event_type": "song.changed", "message": message});
        caller.call("POST", &format!("{base}/preview"), Some(preview), 200).await;
    }
    let temporary = caller.create(&base, private).await;
    caller.call("DELETE", &format!("{base}/{temporary}"), None, 204).await;
    webhook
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

    // New areas are read as soon as they are documented. A token of its own,
    // because so many requests are limited.
    let reader = api.create_token(json!({"name": "Reader"})).await;
    for (template, item) in caller.contract.document["paths"].as_object().unwrap() {
        // The first two never end and have their own tests, the third needs an
        // image inside of the file.
        if item.get("get").is_none() || ["/gateway", "/sse/nowplaying", "/songs/{id}/cover"].contains(&template.as_str()) {
            continue;
        }
        let path = fill(template, &ids).unwrap_or_else(|| panic!("`populate` creates nothing to read at {template}"));
        caller.call_with(&reader, "GET", &path, None, 200).await;
    }
    let (station, first) = (&ids["stations"], &ids["songs"]);
    caller.call("GET", &format!("/songs/{first}/cover"), None, 404).await;
    // There is no audio in its file.
    for (method, part) in [("POST", "tags"), ("DELETE", "cover")] {
        caller.call(method, &format!("/songs/{first}/{part}"), None, 400).await;
    }
    caller
        .call("GET", &format!("/stations/{station}/stream/status?verify_output=true"), None, 200)
        .await;
    caller
        .call("GET", &format!("/stations/{station}/history?kind=song&per_page=1"), None, 200)
        .await;
    let page = caller.call("GET", "/songs/search?q=NEW%20ORDER&page=2&per_page=1", None, 200).await;
    assert_eq!((page["page"].as_i64(), page["per_page"].as_i64()), (Some(2), Some(1)));
    assert_eq!(page["songs"].as_array().unwrap().len(), 1);
    let tone = caller.upload("/songs", song("Tone", wav(0.0, 2.0, 0.0).leak()), 201).await;
    let tone = id(&tone["song"]);
    for (method, part) in [("POST", "tags"), ("DELETE", "cover")] {
        caller.call(method, &format!("/songs/{tone}/{part}"), None, 200).await;
    }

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
    let recording = format!("/stations/{station}/program-recordings/{}", ids["program-recordings"]);
    caller.call("DELETE", &recording, None, 204).await;
    caller.call("DELETE", &recording, None, 404).await;
    caller
        .call("DELETE", &format!("/songs/{first}/stations/{station}"), None, 204)
        .await;
    caller.call("DELETE", "/songs/missing", None, 200).await;
    caller.call("DELETE", "/files/folders?path=Albums", None, 200).await;
    for path in ["stereo-tool/preset".to_owned(), format!("queue/playlist/{}", ids["playlists"])] {
        caller.call("DELETE", &format!("/stations/{station}/{path}"), None, 204).await;
    }
    caller.call("DELETE", &format!("/playlists/{}", ids["playlists"]), None, 204).await;
    caller.call("DELETE", &format!("/stations/{station}"), None, 204).await;

    let called = caller.contract.called.lock().unwrap().len();
    assert!(called > 120, "only {called} operations were compared");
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
