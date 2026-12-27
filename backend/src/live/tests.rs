//! The harbor from the outside: real connections, a real database, and a
//! station that only remembers what it was given.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::prelude::{Engine, BASE64_STANDARD};
use chrono::{Datelike, Local, TimeDelta, Utc};
use sqlx::PgPool;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::CertificateDer;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tokio_rustls::TlsConnector;
use uuid::Uuid;

use super::harbor::{LiveServer, OnAir, Refusal, Stations};
use super::recordings;
use super::testsupport::{duration_of, encode};
use crate::broadcast::engine::LiveSession;
use crate::events::EventBus;
use crate::test_db::run_with_test_db;
use crate::web::certificate::self_signed;
use crate::web::TlsService;

const PASSWORD: &str = "pa:ss wörd";

#[derive(Default)]
struct FakeState {
    not_started: bool,
    /// The broadcast on air.
    current: Option<Uuid>,
    samples: usize,
    titles: Vec<String>,
    sessions: Vec<LiveSession>,
    /// Changes the DJ accounts of this database while one is connecting.
    change_accounts: Option<(PgPool, &'static str)>,
}

/// One station; the id does not matter to it.
#[derive(Clone)]
struct FakeStation {
    state: Arc<Mutex<FakeState>>,
    kicked: Arc<watch::Sender<bool>>,
}

impl FakeStation {
    fn new() -> Self {
        Self {
            state: Arc::default(),
            kicked: Arc::new(watch::channel(false).0),
        }
    }

    fn state(&self) -> MutexGuard<'_, FakeState> {
        self.state.lock().unwrap()
    }

    fn seconds(&self) -> f64 {
        self.state().samples as f64 / 2.0 / 44_100.0
    }

    async fn wait(&self, what: &str, condition: impl Fn(&FakeState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !condition(&self.state()) {
            assert!(Instant::now() < deadline, "timed out: {what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn heard(&self, seconds: f64) {
        self.wait("audio of the DJ", |state| state.samples as f64 / 88_200.0 >= seconds)
            .await;
    }

    async fn empty(&self) {
        self.wait("the end of the show", |state| state.current.is_none()).await;
    }
}

#[async_trait]
impl Stations for FakeStation {
    async fn connect(&self, _: Uuid, session: LiveSession) -> Result<Box<dyn OnAir>, Refusal> {
        let change = self.state().change_accounts.take();
        if let Some((db, change)) = change {
            sqlx::query(change).execute(&db).await.unwrap();
        }
        let mut state = self.state();
        if state.not_started {
            return Err(Refusal::NotStarted);
        }
        if state.current.is_some() {
            return Err(Refusal::Busy);
        }
        state.current = Some(session.broadcast_id);
        state.samples = 0;
        state.sessions.push(session);
        Ok(Box::new(FakeInput(self.clone())))
    }

    fn set_title(&self, _: Uuid, broadcast_id: Uuid, title: String) {
        let mut state = self.state();
        assert_eq!(state.current, Some(broadcast_id));
        state.titles.push(title);
    }
}

struct FakeInput(FakeStation);

#[async_trait]
impl OnAir for FakeInput {
    fn push(&self, samples: &[i16]) {
        self.0.state().samples += samples.len();
    }

    async fn closed(&self) {
        let _ = self.0.kicked.subscribe().wait_for(|kicked| *kicked).await;
    }
}

impl Drop for FakeInput {
    fn drop(&mut self) {
        self.0.state().current = None;
    }
}

struct Harness {
    db: PgPool,
    station: FakeStation,
    station_id: Uuid,
    dj: Uuid,
    port: u16,
    tls: Arc<TlsService>,
    server: LiveServer,
    events: Arc<EventBus>,
    recordings: tempfile::TempDir,
}

impl Harness {
    async fn new(db: &PgPool) -> Self {
        let user: Uuid = sqlx::query_scalar("INSERT INTO users (username, password_hash, role) VALUES ('admin', '', 'admin') RETURNING id")
            .fetch_one(db)
            .await
            .unwrap();
        let station_id = sqlx::query_scalar("INSERT INTO stations (name, slug, created_by) VALUES ('Radio', 'radio', $1) RETURNING id")
            .bind(user)
            .fetch_one(db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO station_live_settings (station_id, enabled) VALUES ($1, true)")
            .bind(station_id)
            .execute(db)
            .await
            .unwrap();
        let dj = add_dj(db, station_id, "dj").await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let recordings = tempfile::tempdir().unwrap();
        let station = FakeStation::new();
        let tls = TlsService::new();
        let events = EventBus::new();
        let server = LiveServer::start(
            listener,
            db.clone(),
            Arc::new(station.clone()),
            recordings.path().to_owned(),
            tls.clone(),
            events.clone(),
        );
        Self {
            db: db.clone(),
            station,
            station_id,
            dj,
            port,
            tls,
            server,
            events,
            recordings,
        }
    }

    async fn connect(&self) -> TcpStream {
        TcpStream::connect(("127.0.0.1", self.port)).await.unwrap()
    }

    /// Sends a request and reads the answer up to the end of its headers.
    async fn open(&self, request: &str) -> (TcpStream, String) {
        let mut stream = self.connect().await;
        stream.write_all(request.as_bytes()).await.unwrap();
        let answer = read_answer(&mut stream).await;
        (stream, answer)
    }

    /// Sends a request and reads the whole answer.
    async fn ask(&self, request: &str) -> String {
        let (mut stream, mut answer) = self.open(request).await;
        tokio::time::timeout(Duration::from_secs(5), stream.read_to_string(&mut answer))
            .await
            .expect("the connection was not closed")
            .unwrap();
        answer
    }

    /// Goes on air as `dj`.
    async fn go_live(&self) -> TcpStream {
        let (stream, answer) = self.open(&source("/radio", "dj", PASSWORD)).await;
        assert_eq!(answer, "HTTP/1.0 200 OK\r\nServer: Surcast\r\n\r\n");
        stream
    }

    /// Gives the server a certificate for `radio.test` and returns it.
    async fn set_certificate(&self) -> String {
        let pair = self_signed(vec!["radio.test".into()], Utc::now()).unwrap();
        sqlx::query("UPDATE web_settings SET self_signed_certificate = $1, self_signed_key = $2")
            .bind(&pair.certificate)
            .bind(&pair.key)
            .execute(&self.db)
            .await
            .unwrap();
        self.tls.reload(&self.db).await.unwrap();
        pair.certificate
    }

    async fn execute(&self, query: &str) {
        sqlx::query(query).execute(&self.db).await.unwrap();
    }

    async fn broadcasts(&self) -> Vec<super::models::Broadcast> {
        super::repository::find_broadcasts(&self.db, self.station_id, None, 100, 0)
            .await
            .unwrap()
    }

    /// The latest broadcast, once it and its recording are complete.
    async fn finished_broadcast(&self) -> super::models::Broadcast {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let latest = self.broadcasts().await.into_iter().next().unwrap();
            let recorded = latest
                .recording
                .as_ref()
                .is_none_or(|recording| recording.available || recording.error.is_some());
            if latest.ended_at.is_some() && recorded {
                return latest;
            }
            assert!(Instant::now() < deadline, "the broadcast did not end: {latest:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn recording_path(&self) -> PathBuf {
        let path: String = sqlx::query_scalar("SELECT recording_path FROM live_broadcasts ORDER BY started_at DESC LIMIT 1")
            .fetch_one(&self.db)
            .await
            .unwrap();
        self.recordings.path().join(path)
    }
}

async fn add_dj(db: &PgPool, station_id: Uuid, username: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO station_streamers (station_id, username, password_hash) VALUES ($1, $2, $3) RETURNING id")
        .bind(station_id)
        .bind(username)
        .bind(bcrypt::hash(PASSWORD, 4).unwrap())
        .fetch_one(db)
        .await
        .unwrap()
}

async fn read_answer(stream: &mut (impl AsyncRead + Unpin)) -> String {
    let mut answer = Vec::new();
    while !answer.ends_with(b"\r\n\r\n") {
        let byte = tokio::time::timeout(Duration::from_secs(20), stream.read_u8())
            .await
            .expect("no answer")
            .unwrap_or_else(|error| panic!("{error} after {:?}", String::from_utf8_lossy(&answer)));
        answer.push(byte);
    }
    String::from_utf8(answer).unwrap()
}

fn authorization(username: &str, password: &str) -> String {
    format!(
        "Authorization: Basic {}\r\n",
        BASE64_STANDARD.encode(format!("{username}:{password}"))
    )
}

fn source(mount: &str, username: &str, password: &str) -> String {
    format!(
        "SOURCE {mount} ICE/1.0\r\ncontent-type: audio/mpeg\r\n{}\r\n",
        authorization(username, password)
    )
}

fn metadata(query: &str, username: &str) -> String {
    format!(
        "GET /admin/metadata?mode=updinfo&{query} HTTP/1.0\r\nUser-Agent: ShoutLib\r\n{}\r\n",
        authorization(username, PASSWORD)
    )
}

fn mp3(seconds: f64) -> Vec<u8> {
    encode(seconds, &["-c:a", "libmp3lame", "-b:a", "128k", "-f", "mp3"])
}

fn chunked(data: &[u8], size: usize) -> Vec<u8> {
    let mut wire: Vec<u8> = data
        .chunks(size)
        .flat_map(|chunk| [format!("{:x}\r\n", chunk.len()).as_bytes(), chunk, b"\r\n"].concat())
        .collect();
    wire.extend_from_slice(b"0\r\n\r\n");
    wire
}

#[tokio::test]
async fn every_way_of_connecting_puts_the_whole_show_on_air() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        let audio = mp3(3.0);
        let login = authorization("dj", PASSWORD);
        let by_id = format!("/{}", harness.station_id);
        let length = audio.len();
        let ok_old = "HTTP/1.0 200 OK";
        let ok = "HTTP/1.1 200 OK";
        let go_on = "HTTP/1.1 100 Continue";
        for (name, request, body, answer) in [
            ("libshout", source("/radio", "dj", PASSWORD), audio.clone(), ok_old),
            ("extension", source("/RADIO.mp3", "dj", PASSWORD), audio.clone(), ok_old),
            ("station id", source(&by_id, "dj", PASSWORD), audio.clone(), ok_old),
            (
                "software without a username",
                source("/radio", "source", &format!("dj:{PASSWORD}")),
                audio.clone(),
                ok_old,
            ),
            (
                "SOURCE HTTP/1.1",
                format!("SOURCE /radio HTTP/1.1\r\nHost: x\r\n{login}\r\n"),
                audio.clone(),
                ok,
            ),
            ("PUT", format!("PUT /radio HTTP/1.1\r\nHost: x\r\n{login}\r\n"), audio.clone(), ok),
            (
                "PUT, asking first",
                format!("PUT /radio HTTP/1.1\r\nHost: x\r\n{login}Expect: 100-continue\r\n\r\n"),
                audio.clone(),
                go_on,
            ),
            (
                "PUT in chunks",
                format!("PUT /radio HTTP/1.1\r\nHost: x\r\n{login}Transfer-Encoding: chunked\r\nExpect: 100-continue\r\n\r\n"),
                chunked(&audio, 700),
                go_on,
            ),
            (
                "PUT of a file",
                format!("PUT /radio HTTP/1.1\r\nHost: x\r\n{login}Content-Length: {length}\r\nExpect: 100-continue\r\n\r\n"),
                audio.clone(),
                go_on,
            ),
        ] {
            let (mut stream, first) = harness.open(&request).await;
            assert!(first.starts_with(answer), "{name}: {first}");
            stream.write_all(&body).await.unwrap();
            if request.contains("Length") || request.contains("chunked") {
                let last = read_answer(&mut stream).await;
                assert!(last.starts_with("HTTP/1.1 200 OK"), "{name}: {last}");
            } else {
                stream.shutdown().await.unwrap();
            }
            harness.station.empty().await;
            let seconds = harness.station.seconds();
            assert!((2.9..3.2).contains(&seconds), "{name}: heard {seconds} s");
            let broadcast = harness.finished_broadcast().await;
            assert_eq!(broadcast.streamer_id, Some(harness.dj), "{name}");
            assert_eq!(broadcast.streamer_name, "dj");
            assert_eq!(broadcast.recording, None);
        }
        assert_eq!(harness.broadcasts().await.len(), 9);
    })
    .await;
}

#[tokio::test]
async fn audio_sent_together_with_the_request_is_not_lost() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        let mut stream = harness.connect().await;
        let request = [source("/radio", "dj", PASSWORD).into_bytes(), mp3(2.0)].concat();
        stream.write_all(&request).await.unwrap();
        stream.shutdown().await.unwrap();
        harness.station.wait("the DJ", |state| !state.sessions.is_empty()).await;
        harness.station.empty().await;
        assert!(harness.station.seconds() > 1.9);
    })
    .await;
}

#[tokio::test]
async fn software_faster_than_real_time_is_slowed_down_instead_of_cut() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        let mut stream = harness.go_live().await;
        let began = Instant::now();
        stream.write_all(&mp3(7.0)).await.unwrap();
        stream.shutdown().await.unwrap();
        harness.station.empty().await;
        assert!(began.elapsed() > Duration::from_millis(2_500), "{:?}", began.elapsed());
        assert!((6.9..7.2).contains(&harness.station.seconds()));
    })
    .await;
}

#[tokio::test]
async fn refusals_say_why_and_leave_no_trace() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        let mine = source("/radio", "dj", PASSWORD);

        let wrong = harness.ask(&source("/radio", "dj", "wrong")).await;
        assert!(wrong.starts_with("HTTP/1.0 401 Wrong mount, username or password\r\n"), "{wrong}");
        assert!(wrong.contains("\r\nWWW-Authenticate: Basic realm=\"Surcast\"\r\n"));
        // Nothing tells which part was wrong.
        assert_eq!(harness.ask(&source("/elsewhere", "dj", PASSWORD)).await, wrong);
        assert_eq!(harness.ask(&source("/radio", "nobody", PASSWORD)).await, wrong);
        assert_eq!(harness.ask("SOURCE /radio ICE/1.0\r\n\r\n").await, wrong);

        let refused = async |reason: &str| {
            let answer = harness.ask(&mine).await;
            assert!(answer.starts_with(&format!("HTTP/1.0 403 {reason}\r\n")), "{answer}");
            assert!(answer.ends_with(&format!("\r\n\r\n{reason}\n")), "{answer}");
        };
        harness.execute("UPDATE station_live_settings SET enabled = false").await;
        refused("Live broadcasts are disabled on this station").await;
        harness.execute("UPDATE station_live_settings SET enabled = true").await;

        harness.execute("UPDATE station_streamers SET is_active = false").await;
        refused("This DJ account is inactive").await;
        harness
            .execute("UPDATE station_streamers SET is_active = true, enforce_schedule = true")
            .await;
        refused("This DJ account is outside its schedule").await;
        harness.execute("UPDATE station_streamers SET enforce_schedule = false").await;

        harness.station.state().not_started = true;
        refused("The station is not started").await;
        harness.station.state().not_started = false;
        assert!(harness.broadcasts().await.is_empty());

        let _on_air = harness.go_live().await;
        refused("Another DJ is on air").await;
        assert_eq!(harness.broadcasts().await.len(), 1);
    })
    .await;
}

/// The panel looks for the DJ to disconnect right after saving, when this one
/// is not on air yet.
#[tokio::test]
async fn an_account_deactivated_while_connecting_is_refused() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        let deactivate = "UPDATE station_streamers SET is_active = false";
        harness.station.state().change_accounts = Some((harness.db.clone(), deactivate));
        let answer = harness.ask(&source("/radio", "dj", PASSWORD)).await;
        assert!(answer.starts_with("HTTP/1.0 403 This DJ account is inactive"), "{answer}");
        assert_eq!(harness.station.state().current, None);
        assert!(harness.broadcasts().await.is_empty());
        assert_eq!(harness.events.subscribe().0, 0, "nobody was on air");
    })
    .await;
}

#[tokio::test]
async fn a_password_changed_while_connecting_is_refused() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        let change = "UPDATE station_streamers SET password_hash = 'another'";
        harness.station.state().change_accounts = Some((harness.db.clone(), change));
        let answer = harness.ask(&source("/radio", "dj", PASSWORD)).await;
        assert!(answer.starts_with("HTTP/1.0 401 Wrong mount, username or password"), "{answer}");
        assert_eq!(harness.station.state().current, None);
        assert!(harness.broadcasts().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn encrypted_and_plain_software_share_the_port() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        let hello = b"\x16\x03\x01\x02\n\n";
        let mut early = harness.connect().await;
        early.write_all(hello).await.unwrap();
        // Without a certificate TLS is only a malformed request.
        assert!(read_answer(&mut early).await.starts_with("HTTP/1.0 400 "));

        let certificate = harness.set_certificate().await;

        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from_pem_slice(certificate.as_bytes()).unwrap()).unwrap();
        let config = ClientConfig::builder().with_root_certificates(roots).with_no_client_auth();
        let connector = TlsConnector::from(Arc::new(config));
        let connect = async || {
            let stream = harness.connect().await;
            connector.connect("radio.test".try_into().unwrap(), stream).await.unwrap()
        };

        let mut dj = connect().await;
        dj.write_all(source("/radio", "dj", PASSWORD).as_bytes()).await.unwrap();
        assert!(read_answer(&mut dj).await.starts_with("HTTP/1.0 200 OK"));
        dj.write_all(&mp3(3.0)).await.unwrap();
        harness.station.heard(2.9).await;
        let mut title = connect().await;
        title
            .write_all(metadata("mount=/radio&song=Secret", "dj").as_bytes())
            .await
            .unwrap();
        // Ends properly, not like a cut connection.
        let mut answer = String::new();
        title.read_to_string(&mut answer).await.unwrap();
        assert!(answer.contains("Metadata update successful"), "{answer}");
        assert_eq!(harness.station.state().titles, ["Secret"]);
        dj.shutdown().await.unwrap();
        harness.station.empty().await;

        let mut plain = harness.go_live().await;
        plain.write_all(&mp3(1.0)).await.unwrap();
        harness.station.heard(0.9).await;
    })
    .await;
}

/// Connections that never get to a request, encrypted or not, may not keep
/// their place.
#[tokio::test]
async fn an_unfinished_handshake_ends_like_an_unfinished_request() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        harness.set_certificate().await;
        let mut unfinished = harness.connect().await;
        unfinished.write_all(b"\x16\x03\x01\x02\x00\x01").await.unwrap();
        hung_up(&mut unfinished, Duration::from_secs(12)).await;
    })
    .await;
}

#[tokio::test]
async fn guessing_passwords_is_stopped() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        for _ in 0..10 {
            assert!(harness.ask(&source("/radio", "dj", "guess")).await.contains(" 401 "));
        }
        let answer = harness.ask(&source("/radio", "dj", PASSWORD)).await;
        assert!(answer.starts_with("HTTP/1.0 429 Too many failed logins"), "{answer}");
        assert!(harness.ask(&metadata("mount=/radio&song=x", "dj")).await.contains(" 429 "));
    })
    .await;
}

#[tokio::test]
async fn probes_are_answered() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        let options = harness.ask("OPTIONS /radio HTTP/1.1\r\nHost: x\r\n\r\n").await;
        assert!(options.starts_with("HTTP/1.1 200 OK\r\n"), "{options}");
        assert!(options.contains("\r\nAllow: GET, OPTIONS, SOURCE, PUT\r\n"));
        assert!(harness.ask("GET /admin/!POKE HTTP/1.1\r\n\r\n").await.starts_with("HTTP/1.1 401 "));
        assert!(harness.ask("GET / HTTP/1.1\r\n\r\n").await.starts_with("HTTP/1.1 404 "));
        assert!(harness.ask("hello there\r\n\r\n").await.starts_with("HTTP/1.0 400 "));
        // Asking without a password first is normal, not an attack.
        for _ in 0..12 {
            harness.ask("PUT /radio HTTP/1.1\r\n\r\n").await;
        }
        harness.go_live().await;
    })
    .await;
}

#[tokio::test]
async fn titles_come_from_the_dj_on_air_only() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        add_dj(db, harness.station_id, "other").await;
        let refused = harness.ask(&metadata("mount=/radio&song=x", "dj")).await;
        assert!(refused.starts_with("HTTP/1.0 400 You are not on air"), "{refused}");

        let mut stream = harness.go_live().await;
        stream.write_all(&mp3(1.0)).await.unwrap();
        for query in [
            "mount=%2Fradio.mp3&song=Zg%C5%82o%C5%9B+-+A%26B",
            "mount=/radio&artist=Beyonc%E9&title=Halo",
        ] {
            let answer = harness.ask(&metadata(query, "dj")).await;
            assert!(answer.starts_with("HTTP/1.0 200 OK\r\n"), "{answer}");
            assert!(answer.contains("<return>1</return>"));
        }
        assert!(harness.ask(&metadata("mount=/radio&song=mine", "other")).await.contains(" 400 "));
        let wrong = format!(
            "GET /admin/metadata?mount=/radio&song=x HTTP/1.0\r\n{}\r\n",
            authorization("dj", "no")
        );
        assert!(harness.ask(&wrong).await.contains(" 401 "));
        assert_eq!(harness.station.state().titles, ["Zgłoś - A&B", "Beyoncé - Halo"]);
    })
    .await;
}

#[tokio::test]
async fn ogg_tags_become_titles() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        let mut stream = harness.go_live().await;
        let args = ["-metadata", "artist=A", "-metadata", "title=T", "-c:a", "libvorbis", "-f", "ogg"];
        stream.write_all(&encode(1.0, &args)).await.unwrap();
        stream.shutdown().await.unwrap();
        harness.station.empty().await;
        assert_eq!(harness.station.state().titles.first().map(String::as_str), Some("A - T"));
    })
    .await;
}

/// Waits for the server to hang up.
async fn hung_up(stream: &mut TcpStream, within: Duration) {
    let mut byte = [0];
    match tokio::time::timeout(within, stream.read(&mut byte)).await {
        Ok(Ok(0) | Err(_)) => {}
        Ok(Ok(_)) => panic!("unexpected data"),
        Err(_) => panic!("still connected"),
    }
}

#[tokio::test]
async fn the_station_can_disconnect_the_dj() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        let mut stream = harness.go_live().await;
        stream.write_all(&mp3(1.0)).await.unwrap();
        harness.station.heard(0.5).await;
        harness.station.kicked.send_replace(true);
        hung_up(&mut stream, Duration::from_secs(1)).await;
        harness.station.empty().await;
        harness.finished_broadcast().await;
    })
    .await;
}

#[tokio::test]
async fn the_end_of_the_slot_ends_the_show() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        let now = Local::now().naive_local();
        let (start, end) = (now - TimeDelta::minutes(1), now + TimeDelta::seconds(3));
        sqlx::query("INSERT INTO station_streamer_schedules (streamer_id, day_of_week, start_time, end_time) VALUES ($1, $2, $3, $4)")
            .bind(harness.dj)
            .bind(start.weekday().num_days_from_monday() as i16)
            .bind(start.time())
            .bind(end.time())
            .execute(&harness.db)
            .await
            .unwrap();
        harness.execute("UPDATE station_streamers SET enforce_schedule = true").await;
        let mut stream = harness.go_live().await;
        stream.write_all(&mp3(1.0)).await.unwrap();
        harness.station.heard(0.9).await;
        hung_up(&mut stream, Duration::from_secs(5)).await;
        assert!(Local::now().naive_local() >= end);
        harness.station.empty().await;
    })
    .await;
}

#[tokio::test]
async fn a_dead_connection_does_not_hold_the_station() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        let mut stream = harness.go_live().await;
        stream.write_all(&mp3(1.0)).await.unwrap();
        harness.station.heard(0.9).await;
        let silent = Instant::now();
        hung_up(&mut stream, Duration::from_secs(12)).await;
        assert!(silent.elapsed() > Duration::from_secs(8));
        harness.station.empty().await;
    })
    .await;
}

#[tokio::test]
async fn undecodable_data_only_ends_the_connection() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        harness.execute("UPDATE station_live_settings SET record = true").await;
        let mut stream = harness.go_live().await;
        let _ = stream.write_all(&b"this is not audio ".repeat(20_000)).await;
        hung_up(&mut stream, Duration::from_secs(5)).await;
        harness.station.empty().await;
        assert_eq!(harness.station.seconds(), 0.0);
        assert_eq!(harness.finished_broadcast().await.recording, None);
        // The next DJ is welcome.
        harness.go_live().await;
    })
    .await;
}

#[tokio::test]
async fn a_show_is_recorded_without_gaps() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        harness
            .execute("UPDATE station_live_settings SET record = true, record_format = 'opus', record_bitrate_kbps = 96")
            .await;
        let mut stream = harness.go_live().await;
        let audio = mp3(3.0);
        let (first, second) = audio.split_at(audio.len() / 2);
        stream.write_all(first).await.unwrap();
        harness.station.heard(1.0).await;
        let running = harness.broadcasts().await.remove(0).recording.unwrap();
        assert!(!running.available && running.error.is_none());
        assert!(harness.recording_path().await.to_string_lossy().ends_with("_dj.opus.part"));
        // A pause in the network is not part of the recording.
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        stream.write_all(second).await.unwrap();
        stream.shutdown().await.unwrap();

        let recording = harness.finished_broadcast().await.recording.unwrap();
        assert!(recording.available, "{recording:?}");
        let path = harness.recording_path().await;
        assert_eq!(
            path.parent().unwrap(),
            harness.recordings.path().join(harness.station_id.to_string())
        );
        assert_eq!(recording.bytes as u64, std::fs::metadata(&path).unwrap().len());
        let (seconds, _) = duration_of(&path);
        assert!((2.9..3.2).contains(&seconds), "{seconds} s");
    })
    .await;
}

#[tokio::test]
async fn an_impossible_recording_does_not_stop_the_show() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        harness.execute("UPDATE station_live_settings SET record = true").await;
        std::fs::write(harness.recordings.path().join(harness.station_id.to_string()), "").unwrap();
        let mut stream = harness.go_live().await;
        stream.write_all(&mp3(2.0)).await.unwrap();
        stream.shutdown().await.unwrap();
        harness.station.empty().await;
        assert!(harness.station.seconds() > 1.9);
        let recording = harness.finished_broadcast().await.recording.unwrap();
        assert!(!recording.available);
        assert!(recording.error.unwrap().contains("recordings folder"));
    })
    .await;
}

#[tokio::test]
async fn stopping_the_server_completes_the_recording() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        harness.execute("UPDATE station_live_settings SET record = true").await;
        let mut stream = harness.go_live().await;
        stream.write_all(&mp3(2.0)).await.unwrap();
        harness.station.heard(1.0).await;
        let Harness {
            db, server, recordings, ..
        } = harness;
        server.shutdown().await;
        hung_up(&mut stream, Duration::from_secs(1)).await;
        let (path, ended): (String, bool) = sqlx::query_as("SELECT recording_path, ended_at IS NOT NULL FROM live_broadcasts")
            .fetch_one(&db)
            .await
            .unwrap();
        assert!(ended);
        assert!(duration_of(&recordings.path().join(path)).0 > 0.9);
    })
    .await;
}

fn write(root: &Path, relative: &str, data: &[u8]) {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, data).unwrap();
}

#[tokio::test]
async fn a_crash_leaves_playable_recordings() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        let root = harness.recordings.path();
        let insert = async |name: &str, path: Option<&str>, ended: bool| {
            sqlx::query(
                "INSERT INTO live_broadcasts (station_id, streamer_name, started_at, ended_at, recording_path, recording_format) \
                 VALUES ($1, $2, NOW() - interval '3 hours', CASE WHEN $4 THEN NOW() - interval '1 hour' END, $3, \
                         CASE WHEN $3 IS NOT NULL THEN 'mp3' END)",
            )
            .bind(harness.station_id)
            .bind(name)
            .bind(path)
            .bind(ended)
            .execute(&harness.db)
            .await
            .unwrap();
        };
        insert("cut", Some("s/cut.mp3.part"), false).await;
        insert("renamed", Some("s/renamed.mp3.part"), true).await;
        insert("empty", Some("s/empty.mp3.part"), false).await;
        insert("lost", Some("s/lost.mp3.part"), false).await;
        insert("unrecorded", None, false).await;
        insert("regular", Some("s/regular.mp3"), true).await;
        write(root, "s/cut.mp3.part", &mp3(1.0));
        write(root, "s/renamed.mp3", b"x");
        write(root, "s/empty.mp3.part", b"");
        write(root, "s/regular.mp3", b"x");
        let written = Utc::now() - TimeDelta::hours(2);
        let file = std::fs::File::options().write(true).open(root.join("s/cut.mp3.part")).unwrap();
        file.set_modified(written.into()).unwrap();

        recordings::recover(db, root).await.unwrap();

        let all = harness.broadcasts().await;
        let find = |name: &str| all.iter().find(|broadcast| broadcast.streamer_name == name).unwrap();
        assert!(all.iter().all(|broadcast| broadcast.ended_at.is_some()));
        let cut = find("cut");
        assert!((cut.ended_at.unwrap() - written).num_seconds().abs() < 2);
        let recording = cut.recording.as_ref().unwrap();
        assert!(recording.available && recording.error.is_some() && recording.bytes > 10_000);
        assert!(duration_of(&root.join("s/cut.mp3")).0 > 0.9);
        assert!(find("renamed").recording.as_ref().unwrap().available);
        for name in ["empty", "lost"] {
            let recording = find(name).recording.as_ref().unwrap();
            assert!(!recording.available && recording.error.is_some(), "{name}");
        }
        assert!(find("unrecorded").recording.is_none());
        assert_eq!(find("regular").recording.as_ref().unwrap().error, None);
        assert!(!root.join("s/empty.mp3.part").exists());
    })
    .await;
}

#[tokio::test]
async fn only_expired_recordings_are_pruned() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        let root = harness.recordings.path();
        for (name, age) in [("old.mp3", 31), ("recent.mp3", 29), ("running.mp3.part", 40), ("gone.mp3", 50)] {
            sqlx::query(
                "INSERT INTO live_broadcasts (station_id, streamer_name, started_at, ended_at, recording_path, recording_format, recording_bytes) \
                 VALUES ($1, $2, NOW() - make_interval(days => $3), NOW() - make_interval(days => $3), $2, 'mp3', 1)",
            )
            .bind(harness.station_id)
            .bind(name)
            .bind(age)
            .execute(&harness.db)
            .await
            .unwrap();
            if name != "gone.mp3" {
                write(root, name, b"x");
            }
        }
        // A path that points elsewhere is forgotten, never followed.
        let outside = tempfile::NamedTempFile::new().unwrap();
        sqlx::query(
            "INSERT INTO live_broadcasts (station_id, streamer_name, started_at, ended_at, recording_path, recording_format) \
             VALUES ($1, 'outside', NOW() - interval '1 year', NOW() - interval '1 year', $2, 'mp3')",
        )
        .bind(harness.station_id)
        .bind(outside.path().to_str().unwrap())
        .execute(&harness.db)
        .await
        .unwrap();

        recordings::prune_recordings(db, root, 0).await.unwrap();
        assert!(root.join("old.mp3").exists());
        recordings::prune_recordings(db, root, 30).await.unwrap();

        let kept: Vec<String> =
            sqlx::query_scalar("SELECT recording_path FROM live_broadcasts WHERE recording_path IS NOT NULL ORDER BY 1")
                .fetch_all(&harness.db)
                .await
                .unwrap();
        assert_eq!(kept, ["recent.mp3", "running.mp3.part"]);
        assert!(!root.join("old.mp3").exists());
        assert!(root.join("recent.mp3").exists() && root.join("running.mp3.part").exists());
        assert!(outside.path().exists());
        assert_eq!(harness.broadcasts().await.len(), 5);
    })
    .await;
}

async fn run(command: &mut tokio::process::Command) {
    let output = command.kill_on_drop(true).output();
    let output = tokio::time::timeout(Duration::from_secs(30), output)
        .await
        .expect("still running")
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

#[tokio::test]
async fn ffmpeg_can_broadcast() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        let password = crate::util::url_encode(PASSWORD);
        for options in [&[][..], &["-legacy_icecast", "1"]] {
            let url = format!("icecast://dj:{password}@127.0.0.1:{}/radio", harness.port);
            let mut command = tokio::process::Command::new("ffmpeg");
            command
                .args(["-v", "error", "-re", "-f", "lavfi", "-i", "sine=440:d=3", "-c:a", "libmp3lame"])
                .args(["-f", "mp3", "-content_type", "audio/mpeg"])
                .args(options)
                .arg(url);
            run(&mut command).await;
            harness.station.empty().await;
            let seconds = harness.station.seconds();
            assert!((2.9..3.2).contains(&seconds), "{options:?}: {seconds} s");
        }
        assert_eq!(harness.station.state().sessions.len(), 2);
    })
    .await;
}

/// `shout2send` is libshout, as used by Mixxx and many others.
#[tokio::test]
async fn libshout_can_broadcast() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        harness.execute("UPDATE station_streamers SET username = 'libshout'").await;
        let mut command = tokio::process::Command::new("gst-launch-1.0");
        command
            .args(["-q", "audiotestsrc", "num-buffers=130", "!", "audio/x-raw,rate=44100"])
            .args([
                "!",
                "lamemp3enc",
                "!",
                "shout2send",
                "ip=127.0.0.1",
                "mount=radio.mp3",
                "username=libshout",
            ])
            .arg(format!("password={PASSWORD}"))
            .arg(format!("port={}", harness.port));
        run(&mut command).await;
        harness.station.empty().await;
        let seconds = harness.station.seconds();
        assert!((2.8..3.2).contains(&seconds), "{seconds} s");
    })
    .await;
}

#[test]
fn titles_become_one_clean_line() {
    use super::{format_title, MAX_TITLE};
    assert_eq!(format_title("Artist", "Title"), "Artist - Title");
    assert_eq!(format_title(" ", "Artist - Title\r\nX: y"), "Artist - Title  X: y");
    assert_eq!(format_title("Artist", ""), "Artist");
    assert_eq!(format_title("", &"ż".repeat(900)).chars().count(), MAX_TITLE);
}
