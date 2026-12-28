mod api_common;

use axum_test::{TestResponse, TestServer};
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

struct Api {
    server: TestServer,
    token: String,
    db: PgPool,
    /// The station under test and another one that must never show.
    station: Uuid,
    other: Uuid,
}

impl Api {
    async fn new(pool: PgPool) -> Self {
        let server = TestServer::new(api_common::create_test_app(pool.clone()));
        let credentials = json!({"username": "admin", "password": "admin123"});
        server.post("/api/setup/init").json(&credentials).await;
        let login = server.post("/api/auth/login").json(&credentials).await;
        let token = login.json::<Value>()["access_token"].as_str().unwrap().to_string();
        let mut stations = Vec::new();
        for name in ["radio", "other"] {
            let id: Uuid = sqlx::query_scalar("INSERT INTO stations (name, slug, created_by) SELECT $1, $1, id FROM users RETURNING id")
                .bind(name)
                .fetch_one(&pool)
                .await
                .unwrap();
            stations.push(id);
        }
        Self {
            server,
            token,
            db: pool,
            station: stations[0],
            other: stations[1],
        }
    }

    async fn raw(&self, path: &str) -> TestResponse {
        self.server
            .get(path)
            .add_header("Authorization", &format!("Bearer {}", self.token))
            .await
    }

    async fn get(&self, path: &str) -> Value {
        let response = self.raw(path).await;
        assert_eq!(response.status_code(), 200, "{path}: {}", response.text());
        response.json()
    }

    async fn song(&self, title: &str, artist: &str) -> Uuid {
        sqlx::query_scalar("INSERT INTO songs (title, artist, file_path) VALUES ($1, $2, $1 || '.mp3') RETURNING id")
            .bind(title)
            .bind(artist)
            .fetch_one(&self.db)
            .await
            .unwrap()
    }

    /// Lists the artists behind the credit of the plays with this title.
    async fn credit(&self, title: &str, artists: &[&str]) {
        sqlx::query("UPDATE play_history SET artists = $2 WHERE title = $1")
            .bind(title)
            .bind(artists)
            .execute(&self.db)
            .await
            .unwrap();
    }

    async fn play(&self, station: Uuid, play: Play<'_>) {
        sqlx::query(
            "INSERT INTO play_history (station_id, kind, song_id, title, artist, album, started_at, ended_at, listeners_start, listeners_end) \
             VALUES ($1, $2, $3, $4, $5, 'Album', $6, $7, $8, $9)",
        )
        .bind(station)
        .bind(play.kind)
        .bind(play.song)
        .bind(play.title)
        .bind(play.artist)
        .bind(play.at)
        .bind(play.end.map(|_| play.at + TimeDelta::minutes(3)))
        .bind(play.start)
        .bind(play.end)
        .execute(&self.db)
        .await
        .unwrap();
    }
}

struct Play<'a> {
    kind: &'a str,
    song: Option<Uuid>,
    title: &'a str,
    artist: &'a str,
    at: DateTime<Utc>,
    start: i32,
    end: Option<i32>,
}

fn play<'a>(kind: &'a str, title: &'a str, artist: &'a str, at: DateTime<Utc>) -> Play<'a> {
    Play {
        kind,
        song: None,
        title,
        artist,
        at,
        start: 1,
        end: Some(1),
    }
}

fn titles(answer: &Value) -> Vec<&str> {
    answer["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["title"].as_str().unwrap())
        .collect()
}

fn time(text: &str) -> DateTime<Utc> {
    text.parse().unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn the_history_is_paged_and_filtered(pool: PgPool) {
    let api = Api::new(pool).await;
    for (kind, title, artist, at) in [
        ("song", "First", "Anna", "2026-05-01T10:00:00Z"),
        ("tts", "Ident", "", "2026-05-01T10:03:00Z"),
        ("song", "100% Pure", "Bob", "2026-05-01T10:04:00Z"),
        ("live", "Show", "DJ Anna", "2026-05-01T11:00:00Z"),
        ("song", "Last", "Bob", "2026-05-01T12:00:00Z"),
    ] {
        api.play(api.station, play(kind, title, artist, time(at))).await;
    }
    api.play(api.other, play("song", "Foreign", "Anna", time("2026-05-01T10:30:00Z")))
        .await;

    let all = api.get("/api/stations/radio/history").await;
    assert_eq!(titles(&all), ["Last", "Show", "100% Pure", "Ident", "First"]);
    assert_eq!((&all["total"], &all["page"]), (&json!(5), &json!(1)));
    let entry = &all["entries"][0];
    assert_eq!(entry["kind"], "song");
    assert_eq!(entry["started_at"], "2026-05-01T12:00:00Z");
    assert_eq!(entry["ended_at"], "2026-05-01T12:03:00Z");
    assert_eq!((&entry["listeners_start"], &entry["listeners_end"]), (&json!(1), &json!(1)));

    let base = format!("/api/stations/{}/history", api.station);
    for (query, expected, total) in [
        ("page=2&per_page=2", vec!["100% Pure", "Ident"], 5),
        ("page=9&per_page=2", vec![], 5),
        ("kind=live", vec!["Show"], 1),
        ("q=anna", vec!["Show", "First"], 2),
        // Wildcards are ordinary characters.
        ("q=0%25", vec!["100% Pure"], 1),
        ("q=_", vec![], 0),
        ("q=%20", vec!["Last", "Show", "100% Pure", "Ident", "First"], 5),
        // The start is part of the range, the end is not.
        ("from=2026-05-01T10:03:00Z&to=2026-05-01T11:00:00Z", vec!["100% Pure", "Ident"], 2),
        ("from=2026-05-01T13:00:00%2B02:00&kind=song", vec!["Last"], 1),
    ] {
        let answer = api.get(&format!("{base}?{query}")).await;
        assert_eq!(titles(&answer), expected, "{query}");
        assert_eq!(answer["total"], total, "{query}");
    }
    assert_eq!(api.raw(&format!("{base}?kind=nonsense")).await.status_code(), 400);
    assert_eq!(api.raw("/api/stations/missing/history").await.status_code(), 404);
}

#[sqlx::test(migrations = "./migrations")]
async fn the_export_is_a_safe_table_of_the_chosen_time(pool: PgPool) {
    let api = Api::new(pool).await;
    api.play(api.station, play("song", "Too early", "x", time("2026-04-30T23:59:59Z")))
        .await;
    api.play(api.station, play("song", "=1+1", "Żółć, \"Ł\"", time("2026-05-01T00:00:00Z")))
        .await;
    api.play(
        api.station,
        Play {
            end: None,
            ..play("live", "", "DJ", time("2026-05-01T01:00:00Z"))
        },
    )
    .await;
    api.play(api.other, play("song", "Foreign", "x", time("2026-05-01T00:30:00Z")))
        .await;

    let response = api
        .raw("/api/stations/radio/history/export?from=2026-05-01T00:00:00Z&to=2026-05-02T00:00:00Z")
        .await;
    assert_eq!(response.status_code(), 200);
    assert_eq!(response.header("content-type"), "text/csv; charset=utf-8");
    assert!(response.header("content-disposition").to_str().unwrap().starts_with("attachment"));
    assert_eq!(
        std::str::from_utf8(response.as_bytes()).unwrap(),
        "\u{feff}started_at,ended_at,kind,title,artist,album,playlist,listeners_start,listeners_end,artists\r\n\
         2026-05-01T01:00:00Z,,live,\"\",\"DJ\",\"Album\",\"\",1,,\"\"\r\n\
         2026-05-01T00:00:00Z,2026-05-01T00:03:00Z,song,\"'=1+1\",\"Żółć, \"\"Ł\"\"\",\"Album\",\"\",1,1,\"Żółć, \"\"Ł\"\"\"\r\n"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn the_export_lists_artists_unless_there_are_none(pool: PgPool) {
    let api = Api::new(pool).await;
    api.play(api.station, play("song", "Nameless", "", time("2026-05-01T00:00:00Z")))
        .await;
    api.play(api.station, play("live", "", "DJ", time("2026-05-01T01:00:00Z"))).await;
    api.play(api.station, play("song", "Duet", "A & B", time("2026-05-02T00:00:00Z")))
        .await;
    api.credit("Duet", &["A", "B"]).await;

    let export = async |range: &str| api.raw(&format!("/api/stations/radio/history/export{range}")).await.text();
    let without = export("?to=2026-05-02T00:00:00Z").await;
    assert!(
        without.starts_with("\u{feff}started_at,") && without.contains(",listeners_end\r\n"),
        "{without}"
    );
    assert!(without.contains(",song,\"Nameless\",\"\",\"Album\",\"\",1,1\r\n"), "{without}");
    let with = export("").await;
    assert!(with.contains(",listeners_end,artists\r\n"), "{with}");
    assert!(with.contains(",song,\"Duet\",\"A & B\",\"Album\",\"\",1,1,\"A; B\"\r\n"), "{with}");
    assert!(with.contains(",song,\"Nameless\",\"\",\"Album\",\"\",1,1,\"\"\r\n"), "{with}");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_song_counts_for_every_one_of_its_artists(pool: PgPool) {
    let api = Api::new(pool).await;
    let at = |minutes| Utc::now() - TimeDelta::minutes(minutes);
    for (kind, title, artist, minutes) in [
        ("song", "Duet", "Oliver Heldens / Hi-Lo", 50),
        ("song", "Duet", "Oliver Heldens / Hi-Lo", 40),
        // From before there were lists.
        ("song", "Solo", "Hi-Lo", 30),
        ("song", "Nameless", "", 20),
        ("live", "Set", "DJ", 10),
    ] {
        api.play(api.station, play(kind, title, artist, at(minutes))).await;
    }
    api.credit("Duet", &["Oliver Heldens", "Hi-Lo", "Guest"]).await;

    let report = api.get("/api/stations/radio/reports/top?range=24h").await;
    assert_eq!(
        report["artists"],
        json!([{"artist": "Hi-Lo", "plays": 3}, {"artist": "Guest", "plays": 2}, {"artist": "Oliver Heldens", "plays": 2}])
    );
    assert_eq!(report["songs"][0]["artists"], json!(["Oliver Heldens", "Hi-Lo", "Guest"]));

    let history = api.get("/api/stations/radio/history").await;
    let artists: Vec<&Value> = history["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| &entry["artists"])
        .collect();
    let duet = json!(["Oliver Heldens", "Hi-Lo", "Guest"]);
    assert_eq!(artists, [&json!([]), &json!([]), &json!(["Hi-Lo"]), &duet, &duet]);
    // Not a part of the credit.
    let found = api.get("/api/stations/radio/history?q=guest").await;
    assert_eq!((titles(&found), &found["total"]), (vec!["Duet", "Duet"], &json!(2)));
}

#[sqlx::test(migrations = "./migrations")]
async fn spellings_of_an_artist_are_ranked_as_one(pool: PgPool) {
    let api = Api::new(pool).await;
    let at = |minutes| Utc::now() - TimeDelta::minutes(minutes);
    for (title, artist, minutes) in [
        ("Solo", "HI-LO", 50),
        ("Solo", "HI-LO", 40),
        ("Duet", "Oliver Heldens / Hi-Lo", 30),
        ("Duet", "Oliver Heldens / Hi-Lo", 20),
        ("Twice", "Hi-Lo & hi-lo", 10),
    ] {
        api.play(api.station, play("song", title, artist, at(minutes))).await;
    }
    api.credit("Duet", &["Oliver Heldens", "Hi-Lo"]).await;
    api.credit("Twice", &["Hi-Lo", "hi-lo"]).await;

    let report = api.get("/api/stations/radio/reports/top?range=24h").await;
    assert_eq!(
        report["artists"],
        json!([{"artist": "Hi-Lo", "plays": 5}, {"artist": "Oliver Heldens", "plays": 2}])
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn a_long_export_is_complete(pool: PgPool) {
    let api = Api::new(pool).await;
    sqlx::query(
        "INSERT INTO play_history (station_id, kind, title, started_at) \
         SELECT $1, 'song', 'Song ' || n, NOW() - n * INTERVAL '1 minute' FROM generate_series(1, 3000) n",
    )
    .bind(api.station)
    .execute(&api.db)
    .await
    .unwrap();
    let text = api.raw("/api/stations/radio/history/export").await.text();
    assert_eq!(text.matches("\r\n").count(), 3001);
    assert!(text.ends_with("\r\n") && text.contains("\"Song 3000\""));
}

#[sqlx::test(migrations = "./migrations")]
async fn songs_are_ranked_by_plays_with_their_effect_on_listeners(pool: PgPool) {
    let api = Api::new(pool).await;
    let hit = api.song("Hit", "Anna").await;
    let now = Utc::now();
    let listened = |song, title, hours, start, end| Play {
        song,
        start,
        end,
        ..play("song", title, "Anna", now - TimeDelta::hours(hours))
    };
    // Renamed in between; the last play is still running.
    api.play(api.station, listened(Some(hit), "Hti", 5, 10, Some(16))).await;
    api.play(api.station, listened(Some(hit), "Hit", 4, 20, Some(18))).await;
    api.play(api.station, listened(Some(hit), "Hit", 0, 40, None)).await;
    // Deleted from the library.
    api.play(api.station, listened(None, "Gone", 3, 5, Some(5))).await;
    api.play(api.station, listened(None, "Gone", 2, 5, Some(5))).await;
    api.play(api.station, listened(None, "Old", 30, 5, Some(5))).await;
    api.play(api.station, play("song", "Single", "Bob", now - TimeDelta::hours(1)))
        .await;
    api.play(api.station, play("tts", "Ident", "", now - TimeDelta::hours(1))).await;
    api.play(api.station, play("live", "Show", "DJ", now - TimeDelta::hours(1))).await;
    api.play(api.other, listened(Some(hit), "Hit", 1, 900, Some(0))).await;

    let report = api.get("/api/stations/radio/reports/top?range=24h").await;
    assert_eq!(
        report["songs"],
        json!([
            {
                "song_id": hit, "title": "Hit", "artist": "Anna", "artists": ["Anna"], "plays": 3, "avg_listeners": 24.0, "avg_change": 2.0
            },
            {
                "song_id": null, "title": "Gone", "artist": "Anna", "artists": ["Anna"], "plays": 2, "avg_listeners": 5.0,
                "avg_change": 0.0
            },
            {
                "song_id": null, "title": "Single", "artist": "Bob", "artists": ["Bob"], "plays": 1, "avg_listeners": 1.0,
                "avg_change": 0.0
            },
        ])
    );
    assert_eq!(
        report["artists"],
        json!([{"artist": "Anna", "plays": 5}, {"artist": "Bob", "plays": 1}])
    );
    let limited = api.get("/api/stations/radio/reports/top?range=7d&limit=1").await;
    assert_eq!(limited["songs"].as_array().unwrap().len(), 1);
    assert_eq!(limited["artists"], json!([{"artist": "Anna", "plays": 6}]));
}

#[sqlx::test(migrations = "./migrations")]
async fn the_listeners_report_counts_people_players_and_mounts(pool: PgPool) {
    let api = Api::new(pool).await;
    let mount: Uuid =
        sqlx::query_scalar("INSERT INTO station_mounts (station_id, path, is_default) VALUES ($1, '/radio.mp3', true) RETURNING id")
            .bind(api.station)
            .fetch_one(&api.db)
            .await
            .unwrap();
    // Connected and disconnected so many minutes ago.
    for (station, mount, hash, agent, connected, disconnected) in [
        (api.station, Some(mount), "a", "VLC/3.0.20 LibVLC/3.0.20", 60, Some(50)),
        (api.station, Some(mount), "a", "VLC/3.0.16 LibVLC/3.0.16", 40, Some(20)),
        (api.station, None, "b", "curl/8.0", 30, Some(27)),
        // Came long before the range and is still there.
        (api.station, Some(mount), "c", "", 3_000, None),
        // Left before the range.
        (api.station, Some(mount), "d", "curl/8.0", 4_000, Some(3_000)),
        (api.other, None, "e", "curl/8.0", 30, None),
    ] {
        sqlx::query(
            "INSERT INTO listener_sessions (station_id, mount_id, listener_hash, user_agent, connected_at, disconnected_at) \
             VALUES ($1, $2, $3, $4, NOW() - $5 * INTERVAL '1 minute', NOW() - $6 * INTERVAL '1 minute')",
        )
        .bind(station)
        .bind(mount)
        .bind(hash)
        .bind(agent)
        .bind(connected)
        .bind(disconnected)
        .execute(&api.db)
        .await
        .unwrap();
    }
    for (station, listeners, minutes) in [
        (api.station, 3, 45),
        (api.station, 2, 10),
        (api.station, 50, 3_000),
        (api.other, 70, 10),
    ] {
        sqlx::query("INSERT INTO listener_stats (station_id, listeners, recorded_at) VALUES ($1, $2, NOW() - $3 * INTERVAL '1 minute')")
            .bind(station)
            .bind(listeners)
            .bind(minutes)
            .execute(&api.db)
            .await
            .unwrap();
    }

    let report = api.get("/api/stations/radio/reports/listeners?range=24h").await;
    assert_eq!(
        (&report["unique"], &report["sessions"], &report["peak"]),
        (&json!(3), &json!(4), &json!(3))
    );
    let expected = (10 + 20 + 3 + 3_000) as f64 * 60.0 / 4.0;
    let average = report["avg_seconds"].as_f64().unwrap();
    assert!((average - expected).abs() < 30.0, "{average} is not about {expected}");
    assert_eq!(
        report["players"],
        json!([{"name": "VLC", "sessions": 2}, {"name": "Unknown", "sessions": 1}, {"name": "curl", "sessions": 1}])
    );
    assert_eq!(
        report["mounts"],
        json!([{"mount_id": mount, "path": "/radio.mp3", "sessions": 3}, {"mount_id": null, "path": "", "sessions": 1}])
    );

    let empty: Uuid =
        sqlx::query_scalar("INSERT INTO stations (name, slug, created_by) SELECT 'empty', 'empty', id FROM users RETURNING id")
            .fetch_one(&api.db)
            .await
            .unwrap();
    assert_eq!(
        api.get(&format!("/api/stations/{empty}/reports/listeners")).await,
        json!({"unique": 0, "sessions": 0, "avg_seconds": 0.0, "peak": 0, "players": [], "mounts": []})
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn listener_counts_tell_people_and_connections_apart(pool: PgPool) {
    let api = Api::new(pool).await;
    for (listeners, unique, minutes) in [(4, None, 300), (6, Some(5), 1)] {
        sqlx::query(
            "INSERT INTO listener_stats (station_id, listeners, unique_listeners, recorded_at) \
             VALUES ($1, $2, $3, NOW() - $4 * INTERVAL '1 minute')",
        )
        .bind(api.station)
        .bind(listeners)
        .bind(unique)
        .bind(minutes)
        .execute(&api.db)
        .await
        .unwrap();
    }
    // The poller does not run here, so the last sample answers.
    let live = api.get("/api/stations/radio/listeners/live").await;
    assert_eq!(
        (&live["listeners"], &live["unique"], &live["online"]),
        (&json!(6), &json!(5), &json!(false))
    );
    let history = api.get("/api/stations/radio/listeners/history?range=24h").await;
    let points: Vec<_> = history["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|point| (point["listeners"].clone(), point["unique"].clone()))
        .collect();
    assert_eq!(points, [(json!(4), Value::Null), (json!(6), json!(5))]);
}
