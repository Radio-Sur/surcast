//! `/listen/<mount>` against a scripted and a real Icecast.

mod api_common;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use reqwest::{Client, Response};
use serde_json::{json, Value};
use sqlx::PgPool;
use surcast_backend::listeners::{self, ListenersState};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use uuid::Uuid;

const STREAM: &str = "HTTP/1.0 200 OK\r\nServer: Icecast 2.4.4\r\nContent-Type: audio/mpeg\r\n\r\n";

/// Sends the same answer to everybody and keeps the connections open.
struct Scripted {
    port: u16,
    requests: Arc<Mutex<Vec<String>>>,
    closed: Arc<Mutex<usize>>,
}

impl Scripted {
    async fn start(answer: &'static str, body: Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (requests, closed) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(0)));
        let log = (requests.clone(), closed.clone());
        let body = Arc::new(body);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let ((requests, closed), body) = (log.clone(), body.clone());
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    while !head.ends_with(b"\r\n\r\n") {
                        head.push(stream.read_u8().await.unwrap());
                    }
                    requests.lock().unwrap().push(String::from_utf8(head).unwrap());
                    let _ = stream.write_all(answer.as_bytes()).await;
                    let _ = stream.write_all(&body).await;
                    let _ = stream.read(&mut [0]).await;
                    *closed.lock().unwrap() += 1;
                });
            }
        });
        Self { port, requests, closed }
    }
}

/// Serves the application on a real port, as `main` does.
async fn serve(pool: &PgPool) -> String {
    let app = api_common::create_test_app(pool.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await });
    format!("http://{address}")
}

/// A station with an enabled mount and one that is switched off.
async fn station(pool: &PgPool) -> Uuid {
    let station: Uuid = sqlx::query_scalar(
        "WITH owner AS (INSERT INTO users (username, password_hash, role) VALUES ('owner', 'x', 'admin') RETURNING id) \
         INSERT INTO stations (name, slug, created_by) SELECT 'Radio', 'radio', id FROM owner RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO station_mounts (station_id, path, enabled, is_default) \
         VALUES ($1, '/hq/Moja Stacja.mp3', true, true), ($1, '/off.mp3', false, false)",
    )
    .bind(station)
    .execute(pool)
    .await
    .unwrap();
    station
}

async fn use_port(pool: &PgPool, port: u16) {
    sqlx::query("UPDATE icecast_settings SET port = $1")
        .bind(i32::from(port))
        .execute(pool)
        .await
        .unwrap();
}

/// Waits until `condition` holds.
async fn until(what: &str, mut condition: impl AsyncFnMut() -> bool) {
    for _ in 0..400 {
        if condition().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting until {what}");
}

async fn read_bytes(mut response: Response, length: usize) -> Vec<u8> {
    let mut audio = Vec::new();
    while audio.len() < length {
        let chunk = timeout(Duration::from_secs(5), response.chunk()).await.expect("audio stalled");
        audio.extend_from_slice(&chunk.unwrap().expect("the stream ended"));
    }
    audio
}

#[sqlx::test(migrations = "./migrations")]
async fn audio_and_station_details_arrive_unchanged(pool: PgPool) {
    station(&pool).await;
    let audio: Vec<u8> = (0..400_000u32).map(|n| (n * 7 % 251) as u8).collect();
    let icecast = Scripted::start(
        "ICY 200 OK\r\nicy-name:Zażółć\r\nicy-metaint:16000\r\nice-audio-info: ice-samplerate=44100\r\n\
         content-type:audio/mpeg\r\nSet-Cookie: a=b\r\n\r\n",
        audio.clone(),
    )
    .await;
    use_port(&pool, icecast.port).await;
    let url = format!("{}/listen/hq/Moja%20Stacja.mp3", serve(&pool).await);

    let response = Client::new()
        .get(&url)
        .header("Icy-MetaData", "1")
        .header("User-Agent", "VLC/3.0")
        .header("Range", "bytes=0-1")
        .header("Authorization", "Bearer secret")
        .header("X-Forwarded-For", "203.0.113.7")
        .header("Origin", "https://player.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let headers = response.headers();
    assert_eq!(headers["content-type"], "audio/mpeg");
    assert_eq!(headers["icy-metaint"], "16000");
    assert_eq!(headers["icy-name"].as_bytes(), "Zażółć".as_bytes());
    assert_eq!(headers["ice-audio-info"], "ice-samplerate=44100");
    assert_eq!(headers["access-control-allow-origin"], "*");
    assert!(!headers.contains_key("set-cookie"));
    assert!(read_bytes(response, audio.len()).await == audio);

    let request = icecast.requests.lock().unwrap()[0].clone();
    assert!(request.starts_with("GET /hq/Moja%20Stacja.mp3 HTTP/1.0\r\n"), "{request}");
    assert!(request.contains("\r\nIcy-MetaData: 1\r\n"), "{request}");
    assert!(request.contains("\r\nX-Forwarded-For: 203.0.113.7\r\n"), "{request}");
    assert!(request.contains("\r\nUser-Agent: VLC/3.0 surcast/"), "{request}");
    for private in ["Range", "Authorization", "secret"] {
        assert!(!request.to_ascii_lowercase().contains(&private.to_ascii_lowercase()), "{request}");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn a_listener_who_leaves_frees_the_connection_at_once(pool: PgPool) {
    station(&pool).await;
    // Nothing is sent, so only the closed connection can tell.
    let icecast = Scripted::start(STREAM, Vec::new()).await;
    use_port(&pool, icecast.port).await;
    let url = format!("{}/listen/hq/Moja%20Stacja.mp3", serve(&pool).await);

    let response = Client::new().get(&url).send().await.unwrap();
    assert_eq!(response.status(), 200);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(*icecast.closed.lock().unwrap(), 0);
    drop(response);
    timeout(
        Duration::from_secs(1),
        until("Icecast is left", async || *icecast.closed.lock().unwrap() == 1),
    )
    .await
    .expect("the connection to Icecast stays open");

    let head = Client::new().head(&url).send().await.unwrap();
    assert_eq!(
        (head.status().as_u16(), &head.headers()["content-type"]),
        (200, &"audio/mpeg".parse().unwrap())
    );
    until("HEAD leaves nothing behind", async || *icecast.closed.lock().unwrap() == 2).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn only_enabled_mounts_are_passed_on(pool: PgPool) {
    station(&pool).await;
    let icecast = Scripted::start(STREAM, Vec::new()).await;
    use_port(&pool, icecast.port).await;
    let server = serve(&pool).await;
    for path in [
        "off.mp3",
        "stranger.mp3",
        "admin/stats.xml",
        "status-json.xsl",
        "hq/../admin/",
        "hq%2F..%2Fadmin%2F",
    ] {
        let response = Client::new().get(format!("{server}/listen/{path}")).send().await.unwrap();
        assert_eq!(response.status(), 404, "{path}");
    }
    assert!(icecast.requests.lock().unwrap().is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn refusals_keep_their_status_and_foreign_content_is_not_served(pool: PgPool) {
    station(&pool).await;
    let url = format!("{}/listen/hq/Moja%20Stacja.mp3", serve(&pool).await);
    for (answer, status) in [
        ("HTTP/1.0 404 File Not Found\r\nContent-Type: text/html\r\n\r\n<b>404</b>", 404),
        ("HTTP/1.1 503 Service Unavailable\r\n\r\n", 503),
        ("HTTP/1.0 200 OK\r\nContent-Type: text/html\r\n\r\n<script>alert(1)</script>", 502),
        ("HTTP/1.0 302 Found\r\nLocation: http://127.0.0.1/\r\n\r\n", 502),
        ("SSH-2.0-OpenSSH_9.9\r\n\r\n", 502),
    ] {
        use_port(&pool, Scripted::start(answer, Vec::new()).await.port).await;
        let response = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap()
            .get(&url)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), status, "{answer}");
        assert!(response.json::<Value>().await.unwrap()["code"].is_string());
    }
    use_port(&pool, free_port()).await;
    assert_eq!(reqwest::get(&url).await.unwrap().status(), 502);
}

#[sqlx::test(migrations = "./migrations")]
async fn streams_are_advertised_at_the_public_address(pool: PgPool) {
    station(&pool).await;
    let server = serve(&pool).await;
    let advertised = async || {
        let config: Value = reqwest::get(format!("{server}/api/config")).await.unwrap().json().await.unwrap();
        let playing: Value = reqwest::get(format!("{server}/api/nowplaying"))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        (text(&config["icecast_public_url"]), text(&playing[0]["station"]["listen_url"]))
    };
    let icecast = (
        "http://localhost:8000".to_owned(),
        "http://localhost:8000/hq/Moja%20Stacja.mp3".to_owned(),
    );
    assert_eq!(advertised().await, icecast);
    let set = async |url: &str, proxied: bool| {
        sqlx::query("UPDATE web_settings SET public_url = $1, proxy_streams = $2")
            .bind(url)
            .bind(proxied)
            .execute(&pool)
            .await
            .unwrap();
    };
    set("https://radio.example/", true).await;
    assert_eq!(
        advertised().await,
        (
            "https://radio.example/listen".to_owned(),
            "https://radio.example/listen/hq/Moja%20Stacja.mp3".to_owned()
        )
    );
    set("https://radio.example", false).await;
    assert_eq!(advertised().await, icecast);
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn icecast_installed() -> bool {
    std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|directory| directory.join("icecast").is_file()))
}

/// Feeds a mount of a real Icecast with counted bytes until dropped.
async fn broadcast(port: u16, password: &str) -> tokio::task::JoinHandle<()> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let credentials = base64::engine::general_purpose::STANDARD.encode(format!("source:{password}"));
    let request = format!(
        "PUT /hq/Moja%20Stacja.mp3 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {credentials}\r\n\
         Content-Type: audio/mpeg\r\nIce-Name: Zażółć\r\nExpect: 100-continue\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = [0; 12];
    stream.read_exact(&mut answer).await.unwrap();
    assert_eq!(&answer, b"HTTP/1.1 100", "the source password was refused");
    tokio::spawn(async move {
        let period: Vec<u8> = (0..251).collect();
        while stream.write_all(&period.repeat(8)).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
}

/// Runs with every Icecast that is first on `PATH`; checked with 2.4.4 and
/// 2.5.0.
#[sqlx::test(migrations = "./migrations")]
async fn listeners_of_a_real_icecast_are_told_apart(pool: PgPool) {
    if !icecast_installed() {
        eprintln!("skipped: Icecast is not installed");
        return;
    }
    let server = serve(&pool).await;
    let http = Client::new();
    let credentials = json!({"username": "admin", "password": "admin123"});
    http.post(format!("{server}/api/setup/init"))
        .json(&credentials)
        .send()
        .await
        .unwrap();
    let login: Value = http
        .post(format!("{server}/api/auth/login"))
        .json(&credentials)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let station = station(&pool).await;
    let (port, password) = (free_port(), "s&<\"x>'");
    let started: Value = http
        .patch(format!("{server}/api/admin/icecast"))
        .bearer_auth(login["access_token"].as_str().unwrap())
        .json(&json!({"port": port, "source_password": password, "admin_password": "a&<b"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(started["running"], true, "{started}");
    let source = broadcast(port, password).await;

    let url = format!("{server}/listen/hq/Moja%20Stacja.mp3");
    let listen = async |address: &str, metadata: bool| {
        let mut request = http.get(&url).header("User-Agent", "VLC/3.0").header("X-Forwarded-For", address);
        if metadata {
            request = request.header("Icy-MetaData", "1");
        }
        request.send().await.unwrap()
    };
    let titled = listen("203.0.113.7", true).await;
    assert_eq!(titled.status(), 200);
    assert_eq!(titled.headers()["icy-name"].as_bytes(), "Zażółć".as_bytes());
    let interval: usize = titled.headers()["icy-metaint"].to_str().unwrap().parse().unwrap();
    // Behind the first interval comes the length of the title, not audio.
    let audio = read_bytes(titled, interval + 1).await;
    assert_ne!(audio[interval], (audio[interval - 1] + 1) % 251);

    let first = listen("203.0.113.7", false).await;
    assert!(!first.headers().contains_key("icy-metaint"));
    let audio = read_bytes(listen("203.0.113.7", false).await, 20_000).await;
    assert!(audio.windows(2).all(|pair| (pair[0] + 1) % 251 == pair[1]), "the audio is damaged");

    let state = ListenersState::new();
    listeners::spawn_poller(pool.clone(), state.clone(), api_common::test_config().jwt_secret);
    let count = async || state.live(station).await.map(|live| (live.listeners, live.unique));
    until("one listener is counted", async || count().await == Some((1, Some(1)))).await;
    let second = listen("203.0.113.8", false).await;
    let again = listen("203.0.113.8", false).await;
    until("a repeated listener is one person", async || count().await == Some((3, Some(2)))).await;

    // 2.5 is told the addresses, so its own logs name the listeners too.
    let version = std::process::Command::new("icecast").arg("-v").output().unwrap().stdout;
    if !version.starts_with(b"Icecast 2.4") {
        let listed = http
            .get(format!("http://127.0.0.1:{port}/admin/listclients?mount=/hq/Moja%20Stacja.mp3"))
            .basic_auth("admin", Some("a&<b"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(listed.contains("<ip>203.0.113.8</ip>"), "{listed}");
    }

    let agents: Vec<String> = sqlx::query_scalar("SELECT DISTINCT user_agent FROM listener_sessions")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(agents, ["VLC/3.0"]);
    drop((first, second, again));
    until("everybody has left", async || count().await == Some((0, Some(0)))).await;
    source.abort();
}
