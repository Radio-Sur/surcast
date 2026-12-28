//! Campaigns, ad breaks and the report over HTTP. How breaks are filled has
//! tests beside the code.

mod api_common;

use api_common::wav;
use axum::http::Method;
use axum_test::multipart::{MultipartForm, Part};
use axum_test::{TestResponse, TestServer};
use chrono::{DateTime, Days, Local, SecondsFormat, TimeZone, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

struct Api {
    server: TestServer,
    token: String,
    db: PgPool,
    station: String,
}

impl Api {
    async fn new(db: PgPool) -> Self {
        let server = TestServer::new(api_common::create_test_app(db.clone()));
        let credentials = json!({"username": "admin", "password": "admin123"});
        server.post("/api/setup/init").json(&credentials).await;
        let login = server.post("/api/auth/login").json(&credentials).await;
        let mut api = Self {
            token: text(&login.json::<Value>()["access_token"]),
            server,
            db,
            station: String::new(),
        };
        api.station = api.create("/api/stations", json!({"name": "Radio"})).await;
        api
    }

    async fn raw(&self, method: Method, path: &str, body: Option<Value>) -> TestResponse {
        let request = self.server.method(method, path).authorization_bearer(&self.token);
        match body {
            Some(body) => request.json(&body).await,
            None => request.await,
        }
    }

    async fn send(&self, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let response = self.raw(method, path, body).await;
        let body = serde_json::from_str(&response.text()).unwrap_or_default();
        (response.status_code().as_u16(), body)
    }

    async fn get(&self, path: &str) -> Value {
        let (status, body) = self.send(Method::GET, path, None).await;
        assert_eq!(status, 200, "GET {path}: {body}");
        body
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.send(Method::POST, path, Some(body)).await
    }

    async fn put(&self, path: &str, body: Value) -> (u16, Value) {
        self.send(Method::PUT, path, Some(body)).await
    }

    async fn delete(&self, path: &str) -> u16 {
        self.send(Method::DELETE, path, None).await.0
    }

    async fn create(&self, path: &str, body: Value) -> String {
        let (status, body) = self.post(path, body).await;
        assert_eq!(status, 201, "POST {path}: {body}");
        text(&body["id"])
    }

    fn on(&self, rest: &str) -> String {
        format!("/api/stations/{}/{rest}", self.station)
    }

    async fn upload(&self, campaign: &str, files: Vec<(&str, Vec<u8>)>) -> Value {
        let form = files.into_iter().fold(MultipartForm::new(), |form, (name, bytes)| {
            form.add_part("file", Part::bytes(bytes).file_name(name))
        });
        let response = self
            .server
            .post(&self.on(&format!("campaigns/{campaign}/spots")))
            .authorization_bearer(&self.token)
            .multipart(form)
            .await;
        assert_eq!(response.status_code(), 201, "{}", response.text());
        response.json()
    }

    /// The set behind the spots, which no answer mentions.
    async fn spot_set(&self) -> Uuid {
        sqlx::query_scalar("SELECT id FROM station_jingle_sets WHERE campaign_id IS NOT NULL")
            .fetch_one(&self.db)
            .await
            .unwrap()
    }

    async fn play(&self, campaign: &str, name: &str, at: DateTime<Local>, seconds: f64) {
        sqlx::query(
            "INSERT INTO ad_plays (station_id, campaign_id, spot_id, queue_item_id, campaign_name, advertiser, spot_name, duration_ms,
                                   started_at, ended_at, seconds_heard, completed, listeners)
             VALUES ($1::uuid, $2::uuid, uuid_generate_v4(), uuid_generate_v4(), $3, '=Acme', 'Spot \"A\"', 30000, $4, $4, $5, $5 >= 27, 12)",
        )
        .bind(&self.station)
        .bind(campaign)
        .bind(name)
        .bind(at)
        .bind(seconds)
        .execute(&self.db)
        .await
        .unwrap();
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_else(|| panic!("no text: {value}")).to_owned()
}

fn campaign(changes: Value) -> Value {
    let mut campaign = json!({
        "name": "Spring", "advertiser": "Acme", "starts_on": "2026-05-01", "ends_on": "2126-05-31", "plays_per_day": 4,
    });
    campaign.as_object_mut().unwrap().extend(changes.as_object().unwrap().clone());
    campaign
}

fn noon(day: u32) -> DateTime<Local> {
    Local.with_ymd_and_hms(2026, 5, day, 12, 0, 0).unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn campaigns_are_validated_and_know_their_state(db: PgPool) {
    let api = Api::new(db).await;
    let path = api.on("campaigns");
    for change in [
        json!({"name": " "}),
        json!({"advertiser": ""}),
        json!({"name": "x".repeat(256)}),
        json!({"ends_on": "2026-04-30"}),
        json!({"plays_per_day": 0}),
        json!({"plays_per_day": 1001}),
        json!({"total_plays": 0}),
        json!({"days": [7]}),
        json!({"days": [1, 1]}),
        json!({"window_start": "08:00:00"}),
        json!({"window_start": "08:00:00", "window_end": "08:00:00"}),
    ] {
        let (status, body) = api.post(&path, campaign(change.clone())).await;
        assert_eq!((status, &body["code"]), (400, &json!("CAMPAIGN_INVALID")), "{change}: {body}");
    }
    assert_eq!(api.get(&path).await, json!([]));

    let (status, created) = api.post(&path, campaign(json!({"name": " Spring "}))).await;
    assert_eq!(status, 201, "{created}");
    assert_eq!((&created["name"], &created["state"]), (&json!("Spring"), &json!("running")));
    assert_eq!(created["today"], json!({"planned": 4, "aired": 0}));
    assert_eq!(created["spots"], json!([]));
    assert_eq!(api.get(&path).await, json!([created]));

    let one = format!("{path}/{}", text(&created["id"]));
    for (change, state) in [
        (json!({"enabled": false}), "paused"),
        (json!({"starts_on": "2126-05-01"}), "planned"),
        (json!({"ends_on": "2026-05-02"}), "ended"),
        (json!({"total_plays": 9}), "running"),
    ] {
        let (status, updated) = api.put(&one, campaign(change)).await;
        assert_eq!((status, &updated["state"]), (200, &json!(state)), "{updated}");
    }

    let foreign = api.create("/api/stations", json!({"name": "Other"})).await;
    let foreign = format!("/api/stations/{foreign}/campaigns/{}", text(&created["id"]));
    assert_eq!(api.put(&foreign, campaign(json!({}))).await.0, 404);
    assert_eq!(api.delete(&foreign).await, 404);
    assert_eq!(api.delete(&one).await, 204);
    assert_eq!(api.delete(&one).await, 404);
}

#[sqlx::test(migrations = "./migrations")]
async fn spots_are_uploaded_weighted_and_heard_in_the_panel(db: PgPool) {
    let api = Api::new(db).await;
    let id = api.create(&api.on("campaigns"), campaign(json!({}))).await;
    let uploaded = api
        .upload(&id, vec![("Sale.wav", wav(0.0, 1.0, 0.0)), ("notes.txt", b"no sound".to_vec())])
        .await;
    assert_eq!(
        uploaded["errors"],
        json!([{"file_name": "notes.txt", "code": "JINGLE_FILE_INVALID"}])
    );
    let spot = &uploaded["spots"][0];
    assert_eq!(
        (&spot["name"], &spot["weight"], &spot["enabled"]),
        (&json!("Sale"), &json!(1), &json!(true))
    );

    let path = api.on(&format!("campaigns/{id}/spots/{}", text(&spot["id"])));
    let (status, updated) = api.put(&path, json!({"weight": 5, "enabled": false})).await;
    assert_eq!(status, 200, "{updated}");
    assert_eq!((&updated["name"], &updated["weight"]), (&json!("Sale"), &json!(5)));
    assert_eq!(api.get(&api.on("campaigns")).await[0]["spots"], json!([updated]));
    for change in [json!({"weight": 0}), json!({"weight": 101}), json!({"name": " "})] {
        let (status, body) = api.put(&path, change.clone()).await;
        assert_eq!((status, &body["code"]), (400, &json!("CAMPAIGN_INVALID")), "{change}");
    }

    let file = api
        .server
        .get(&format!("{path}/file?token={}", api.token))
        .add_header("Range", "bytes=0-3")
        .await;
    assert_eq!((file.status_code().as_u16(), file.as_bytes().as_ref()), (206, b"RIFF".as_slice()));
    let other = api.create(&api.on("campaigns"), campaign(json!({}))).await;
    let elsewhere = path.replace(&id, &other);
    assert_eq!(api.raw(Method::GET, &format!("{elsewhere}/file"), None).await.status_code(), 404);
    assert_eq!(api.delete(&elsewhere).await, 404);
    assert_eq!(api.delete(&path).await, 204);
    assert_eq!(api.get(&api.on("campaigns")).await[0]["spots"], json!([]));
}

#[sqlx::test(migrations = "./migrations")]
async fn spots_are_nowhere_among_the_jingles(db: PgPool) {
    let api = Api::new(db).await;
    let id = api.create(&api.on("campaigns"), campaign(json!({"name": "Idents"}))).await;
    let uploaded = api.upload(&id, vec![("Sale.wav", wav(0.0, 1.0, 0.0))]).await;
    let spot = text(&uploaded["spots"][0]["id"]);
    let set = api.spot_set().await;

    let sets = api.on("jingles/sets");
    assert_eq!(api.get(&sets).await, json!([]));
    // Their names are free, too.
    let jingles = api.create(&sets, json!({"name": "Idents"})).await;
    assert_eq!(
        api.put(&format!("{sets}/{set}"), json!({"name": "Mine", "playback_order": "random"}))
            .await
            .0,
        404
    );
    assert_eq!(api.put(&format!("{sets}/{set}/order"), json!({"jingle_ids": [spot]})).await.0, 404);
    assert_eq!(api.delete(&format!("{sets}/{set}")).await, 404);
    let item = api.on(&format!("jingles/items/{spot}"));
    assert_eq!(api.put(&item, json!({"name": "Mine"})).await.0, 404);
    assert_eq!(api.raw(Method::GET, &format!("{item}/file"), None).await.status_code(), 404);
    assert_eq!(api.delete(&item).await, 404);
    for body in [json!({"set_id": set}), json!({"jingle_id": spot})] {
        assert_eq!(api.post(&api.on("jingles/queue"), body).await.0, 404);
    }

    let rule = json!({"set_id": set, "trigger": "song", "placement": "before"});
    let (status, body) = api.post(&api.on("jingles/rules"), rule).await;
    assert_eq!((status, &body["code"]), (400, &json!("JINGLE_RULE_INVALID")));
    let items = json!([{"source_type": "global_library"}, {"source_type": "jingle_set", "jingle_set_id": set}]);
    let (status, body) = api.post(&api.on("clocks"), json!({"name": "Hour", "items": items})).await;
    assert_eq!((status, &body["code"]), (400, &json!("CLOCK_INVALID")));

    // Nor do they open or close a break.
    let breaks = api.on("ad-breaks");
    for field in ["opening_set_id", "closing_set_id"] {
        let mut request = json!({"times": ["12:00:00"], "max_seconds": 60});
        request[field] = json!(set);
        let (status, body) = api.post(&breaks, request.clone()).await;
        assert_eq!((status, &body["code"]), (400, &json!("AD_BREAK_INVALID")), "{field}");
        request[field] = json!(jingles);
        api.create(&breaks, request).await;
    }
    assert_eq!(api.get(&api.on("campaigns")).await[0]["spots"][0]["id"], json!(spot));
}

#[sqlx::test(migrations = "./migrations")]
async fn breaks_come_at_times_or_in_intervals(db: PgPool) {
    let api = Api::new(db).await;
    let path = api.on("ad-breaks");
    for body in [
        json!({"max_seconds": 60}),
        json!({"max_seconds": 60, "times": ["12:00:00"], "every_minutes": 30}),
        json!({"max_seconds": 60, "every_minutes": 0}),
        json!({"max_seconds": 60, "every_minutes": 1441}),
        json!({"max_seconds": 4, "every_minutes": 30}),
        json!({"max_seconds": 3601, "every_minutes": 30}),
        json!({"max_seconds": 60, "every_minutes": 30, "days": [-1]}),
    ] {
        let (status, answer) = api.post(&path, body.clone()).await;
        assert_eq!((status, &answer["code"]), (400, &json!("AD_BREAK_INVALID")), "{body}");
    }
    let times = json!({"name": " Noon ", "times": ["18:00:00", "12:00:00", "12:00:00"], "days": [0], "max_seconds": 90});
    let (status, created) = api.post(&path, times).await;
    assert_eq!(status, 201, "{created}");
    assert_eq!(
        (&created["name"], &created["times"]),
        (&json!("Noon"), &json!(["12:00:00", "18:00:00"]))
    );

    let one = format!("{path}/{}", text(&created["id"]));
    let (status, updated) = api.put(&one, json!({"every_minutes": 30, "max_seconds": 120})).await;
    assert_eq!(
        (status, &updated["every_minutes"], &updated["times"]),
        (200, &json!(30), &json!([]))
    );
    assert_eq!(api.get(&path).await, json!([updated]));
    assert_eq!(api.delete(&one).await, 204);
    assert_eq!(api.delete(&one).await, 404);
}

#[sqlx::test(migrations = "./migrations")]
async fn breaks_have_speech_until_its_template_is_deleted(db: PgPool) {
    let api = Api::new(db).await;
    let path = api.on("ad-breaks");
    let template = async |name: &str| {
        let body = json!({"name": name, "kind": "handlebars", "content": "Hello", "language": "en-US"});
        api.create("/api/admin/tts/templates", body).await
    };
    let (opening, closing) = (template("Ads").await, template("Back").await);

    for field in ["opening_template_id", "closing_template_id"] {
        let mut unknown = json!({"every_minutes": 30, "max_seconds": 60});
        unknown[field] = json!(Uuid::new_v4());
        let (status, body) = api.post(&path, unknown).await;
        assert_eq!((status, &body["code"]), (400, &json!("AD_BREAK_INVALID")), "{field}");
    }
    let both = json!({"every_minutes": 30, "max_seconds": 60, "opening_template_id": opening, "closing_template_id": closing});
    let (status, created) = api.post(&path, both.clone()).await;
    assert_eq!(status, 201, "{created}");
    let speech = |ad_break: &Value| (ad_break["opening_template_id"].clone(), ad_break["closing_template_id"].clone());
    assert_eq!(speech(&created), (json!(opening), json!(closing)));
    let one = format!("{path}/{}", text(&created["id"]));
    let (_, silent) = api.put(&one, json!({"every_minutes": 30, "max_seconds": 60})).await;
    assert_eq!(speech(&silent), (Value::Null, Value::Null));
    assert_eq!(api.put(&one, both).await.0, 200);

    // The break waits in the queue.
    let group = Uuid::new_v4();
    for (position, id) in [&opening, &closing].into_iter().enumerate() {
        sqlx::query(
            "WITH item AS (INSERT INTO station_queue (station_id, position) VALUES ($1::uuid, $2) RETURNING id)
             INSERT INTO tts_blocks (queue_item_id, template_id, ad_group, ad_airs_at) SELECT id, $3::uuid, $4::uuid, NOW() FROM item",
        )
        .bind(&api.station)
        .bind(position as i32)
        .bind(id)
        .bind(group)
        .execute(&api.db)
        .await
        .unwrap();
    }
    assert_eq!(api.get(&api.on("queue")).await[0]["tts"]["ad_break"], json!(true));
    assert_eq!(api.delete(&format!("/api/admin/tts/templates/{opening}")).await, 204);
    assert_eq!(speech(&api.get(&path).await[0]), (Value::Null, json!(closing)));
    let queue = api.get(&api.on("queue")).await;
    let templates: Vec<&Value> = queue.as_array().unwrap().iter().map(|item| &item["tts"]["template_id"]).collect();
    assert_eq!(templates, [&json!(closing)]);
}

#[sqlx::test(migrations = "./migrations")]
async fn the_report_compares_plan_and_plays_and_outlives_the_campaign(db: PgPool) {
    let api = Api::new(db).await;
    let id = api.create(&api.on("campaigns"), campaign(json!({}))).await;
    sqlx::query("UPDATE station_campaigns SET created_at = '2026-01-01'")
        .execute(&api.db)
        .await
        .unwrap();
    for (day, seconds) in [(1, 30.0), (1, 28.5), (2, 26.0), (2, 30.0)] {
        api.play(&id, "Spring", noon(day), seconds).await;
    }
    let period = "from=2026-04-30&to=2026-05-02";
    let days = json!([
        {"day": "2026-05-01", "planned": 4, "aired": 2, "missed": 2},
        {"day": "2026-05-02", "planned": 4, "aired": 1, "missed": 3},
    ]);
    let report = api.on(&format!("campaigns/plays?{period}"));
    let before = api.get(&report).await;
    assert_eq!(
        before,
        json!([{"campaign_id": id, "name": "Spring", "advertiser": "Acme", "deleted": false,
                "planned": 8, "aired": 3, "missed": 5, "days": days}])
    );

    // What was planned then does not follow the campaign.
    let one = api.on(&format!("campaigns/{id}"));
    assert_eq!(api.put(&one, campaign(json!({"plays_per_day": 9}))).await.0, 200);
    assert_eq!(api.get(&report).await, before);

    let plays = api.get(&format!("{one}/plays?{period}&per_page=3")).await;
    assert_eq!((&plays["total"], plays["plays"].as_array().unwrap().len()), (&json!(4), 3));
    let play = &plays["plays"][0];
    assert_eq!((&play["spot_name"], &play["listeners"]), (&json!("Spot \"A\""), &json!(12)));

    assert_eq!(api.delete(&one).await, 204);
    let after = api.get(&report).await;
    assert_eq!((&after[0]["deleted"], &after[0]["days"]), (&json!(true), &days));
    assert_eq!(api.get(&format!("{one}/plays?{period}")).await["total"], 4);

    for wrong in ["from=2026-05-02&to=2026-05-01", "from=2020-01-01&to=2026-05-01", "from=nonsense"] {
        assert_eq!(
            api.send(Method::GET, &api.on(&format!("campaigns/plays?{wrong}")), None).await.0,
            400,
            "{wrong}"
        );
    }
    let unknown = api.on(&format!("campaigns/{}/plays", Uuid::new_v4()));
    assert_eq!(api.send(Method::GET, &unknown, None).await.0, 404);
}

#[sqlx::test(migrations = "./migrations")]
async fn today_is_not_missed_yet(db: PgPool) {
    let api = Api::new(db).await;
    let id = api.create(&api.on("campaigns"), campaign(json!({}))).await;
    api.play(&id, "Spring", Local::now(), 30.0).await;
    let created = &api.get(&api.on("campaigns")).await[0];
    assert_eq!(
        (&created["today"], &created["aired_total"]),
        (&json!({"planned": 4, "aired": 1}), &json!(1))
    );
    let report = &api.get(&api.on("campaigns/plays")).await[0];
    // Nothing was promised before it was created.
    assert_eq!(
        (&report["planned"], &report["aired"], &report["missed"]),
        (&json!(4), &json!(1), &json!(0))
    );
    let tomorrow = Local::now().date_naive() + Days::new(1);
    let later = format!("campaigns/plays?from={tomorrow}&to={tomorrow}");
    assert_eq!(api.get(&api.on(&later)).await, json!([]));
}

#[sqlx::test(migrations = "./migrations")]
async fn the_export_is_a_safe_table(db: PgPool) {
    let api = Api::new(db).await;
    let id = api
        .create(&api.on("campaigns"), campaign(json!({"name": "=1+1", "advertiser": "Żółć, \"Ł\""})))
        .await;
    sqlx::query("UPDATE station_campaigns SET created_at = '2026-01-01'")
        .execute(&api.db)
        .await
        .unwrap();
    api.play(&id, "+Spring", noon(1), 30.0).await;
    api.play(&id, "+Spring", noon(2), 9.96).await;
    let export = api.on(&format!("campaigns/{id}/plays/export?from=2026-05-01&to=2026-05-02"));

    let response = api.raw(Method::GET, &export, None).await;
    assert_eq!(response.status_code(), 200);
    assert_eq!(response.header("content-type"), "text/csv; charset=utf-8");
    assert!(response.header("content-disposition").to_str().unwrap().starts_with("attachment"));
    assert_eq!(
        std::str::from_utf8(response.as_bytes()).unwrap(),
        "\u{feff}day,campaign,advertiser,planned,aired,missed\r\n\
         2026-05-01,\"'=1+1\",\"Żółć, \"\"Ł\"\"\",4,1,3\r\n\
         2026-05-02,\"'=1+1\",\"Żółć, \"\"Ł\"\"\",4,0,4\r\n"
    );

    let response = api.raw(Method::GET, &format!("{export}&rows=plays"), None).await;
    let time = |day| noon(day).with_timezone(&Utc).to_rfc3339_opts(SecondsFormat::Secs, true);
    assert_eq!(
        std::str::from_utf8(response.as_bytes()).unwrap(),
        format!(
            "\u{feff}started_at,campaign,advertiser,spot,seconds,seconds_heard,completed,listeners\r\n\
             {},\"'+Spring\",\"'=Acme\",\"Spot \"\"A\"\"\",30.0,10.0,false,12\r\n\
             {},\"'+Spring\",\"'=Acme\",\"Spot \"\"A\"\"\",30.0,30.0,true,12\r\n",
            time(2),
            time(1)
        )
    );
    assert_eq!(api.send(Method::GET, &format!("{export}&rows=all"), None).await.0, 400);
}

#[sqlx::test(migrations = "./migrations")]
async fn programming_and_reports_are_separate_permissions(db: PgPool) {
    let mut api = Api::new(db).await;
    let id = api.create(&api.on("campaigns"), campaign(json!({}))).await;
    let user = json!({"username": "ola", "password": "password123", "role": "user", "role_ids": []});
    let user = api.create("/api/users", user).await;
    let login = json!({"username": "ola", "password": "password123"});
    let login = api.server.post("/api/auth/login").json(&login).await;
    let ola = text(&login.json::<Value>()["access_token"]);
    let admin = std::mem::take(&mut api.token);

    for (permissions, expected) in [
        (vec!["station.view"], [200, 403, 403, 403, 403, 403]),
        (vec!["station.view", "station.programming"], [200, 201, 201, 403, 403, 403]),
        (vec!["station.view", "station.reports"], [200, 403, 403, 200, 200, 200]),
    ] {
        api.token.clone_from(&admin);
        let role = json!({
            "name": permissions.join("+"), "description": "", "permissions": [], "all_stations_permissions": [], "all_playlists_permissions": [], "playlists": [],
            "stations": [{"station_id": api.station, "permissions": permissions}],
        });
        let role = api.create("/api/roles", role).await;
        let (status, body) = api.put(&format!("/api/users/{user}"), json!({"role_ids": [role]})).await;
        assert_eq!(status, 200, "{body}");
        api.token.clone_from(&ola);
        let mut answers = Vec::new();
        for (path, body) in [
            ("campaigns".to_owned(), None),
            ("campaigns".to_owned(), Some(campaign(json!({})))),
            ("ad-breaks".to_owned(), Some(json!({"every_minutes": 30, "max_seconds": 60}))),
            ("campaigns/plays".to_owned(), None),
            (format!("campaigns/{id}/plays"), None),
            (format!("campaigns/{id}/plays/export"), None),
        ] {
            let method = if body.is_some() { Method::POST } else { Method::GET };
            answers.push(api.raw(method, &api.on(&path), body).await.status_code().as_u16());
        }
        assert_eq!(answers, expected, "{permissions:?}");
    }
}
