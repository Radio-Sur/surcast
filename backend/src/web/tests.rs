//! The HTTPS port from the outside: real connections with strict clients.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::ws::{WebSocket, WebSocketUpgrade};
use axum::extract::ConnectInfo;
use axum::http::{Request, Version};
use axum::routing::get;
use axum::Router;
use chrono::Utc;
use futures::{SinkExt, StreamExt};
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::service::TowerToHyperService;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair, KeyUsagePurpose};
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::CertificateDer;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::Message;

use super::certificate::{self_signed, PemPair, Problem};
use super::https::server;
use super::service::TlsService;
use crate::test_db::run_with_test_db;

/// A certificate authority that signs through a second one, as public ones do.
struct Authority {
    root: String,
    intermediate: CertifiedIssuer<'static, KeyPair>,
}

impl Authority {
    fn new() -> Self {
        let authority = |name: &str| {
            let mut params = CertificateParams::new(vec![]).unwrap();
            params.distinguished_name.push(DnType::CommonName, name);
            params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
            params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
            (params, KeyPair::generate().unwrap())
        };
        let (params, key) = authority("Test root");
        let root = CertifiedIssuer::self_signed(params, key).unwrap();
        let (params, key) = authority("Test intermediate");
        Self {
            root: root.pem(),
            intermediate: CertifiedIssuer::signed_by(params, key, &root).unwrap(),
        }
    }

    /// The certificate followed by the intermediate one.
    fn sign(&self, name: &str) -> PemPair {
        self.sign_until(name, 2100)
    }

    fn sign_until(&self, name: &str, year: i32) -> PemPair {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(vec![name.into()]).unwrap();
        params.not_after = rcgen::date_time_ymd(year, 1, 1);
        let certificate = params.signed_by(&key, &self.intermediate).unwrap();
        PemPair {
            certificate: format!("{}{}", certificate.pem(), self.intermediate.pem()),
            key: key.serialize_pem(),
        }
    }
}

async fn echo(mut socket: WebSocket) {
    while let Some(Ok(message)) = socket.recv().await {
        if socket.send(message).await.is_err() {
            break;
        }
    }
}

fn app() -> Router {
    Router::new()
        .route(
            "/peer",
            get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move { peer.to_string() }),
        )
        .route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(500)).await;
                "done"
            }),
        )
        .route("/ws", get(|upgrade: WebSocketUpgrade| async { upgrade.on_upgrade(echo) }))
}

struct Harness<'a> {
    db: &'a PgPool,
    tls: Arc<TlsService>,
    files: tempfile::TempDir,
}

impl<'a> Harness<'a> {
    /// HTTPS is on, but there is no certificate yet.
    async fn new(db: &'a PgPool) -> Self {
        let tls = TlsService::new();
        tls.start(db, app(), "127.0.0.1", 0).await.unwrap();
        let harness = Self {
            db,
            tls,
            files: tempfile::tempdir().unwrap(),
        };
        harness.set("https_enabled = true").await;
        harness
    }

    async fn set(&self, assignments: &str) {
        sqlx::query(&format!("UPDATE web_settings SET {assignments}"))
            .execute(self.db)
            .await
            .unwrap();
        self.tls.reload(self.db).await.unwrap();
    }

    async fn upload(&self, pair: &PemPair) {
        sqlx::query("UPDATE web_settings SET certificate_source = 'uploaded', uploaded_certificate = $1, uploaded_key = $2")
            .bind(&pair.certificate)
            .bind(&pair.key)
            .execute(self.db)
            .await
            .unwrap();
        self.tls.reload(self.db).await.unwrap();
    }

    fn paths(&self) -> [PathBuf; 2] {
        ["fullchain.pem", "privkey.pem"].map(|name| self.files.path().join(name))
    }

    fn write(&self, pair: &PemPair) {
        let [certificate, key] = self.paths();
        std::fs::write(certificate, &pair.certificate).unwrap();
        std::fs::write(key, &pair.key).unwrap();
    }

    fn address(&self) -> SocketAddr {
        ([127, 0, 0, 1], self.tls.https_port().expect("HTTPS is served")).into()
    }

    async fn connect(&self) -> TcpStream {
        TcpStream::connect(self.address()).await.unwrap()
    }

    /// The names in the certificate a new connection gets.
    async fn served_names(&self, client: &Client) -> Vec<String> {
        client.connect(self, "radio.test").await.unwrap().1
    }

    fn error(&self) -> Option<Problem> {
        self.tls.status().1
    }
}

/// Trusts one authority and checks everything.
struct Client(TlsConnector);

impl Client {
    fn new(root: &str) -> Self {
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from_pem_slice(root.as_bytes()).unwrap()).unwrap();
        let config = ClientConfig::builder().with_root_certificates(roots).with_no_client_auth();
        Self(TlsConnector::from(Arc::new(config)))
    }

    async fn connect(&self, harness: &Harness<'_>, name: &str) -> std::io::Result<(TlsStream<TcpStream>, Vec<String>)> {
        let server = name.to_owned().try_into().unwrap();
        let stream = self.0.connect(server, harness.connect().await).await?;
        let own = &stream.get_ref().1.peer_certificates().unwrap()[0];
        let (_, certificate) = x509_parser::parse_x509_certificate(own).unwrap();
        let names = certificate.subject_alternative_name().unwrap().unwrap().value.general_names.iter();
        let names = names.map(|name| name.to_string()).collect();
        Ok((stream, names))
    }
}

/// OpenSSL behind an ordinary HTTP client.
fn browser(harness: &Harness<'_>, root: &str) -> reqwest::Client {
    reqwest::Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_pem(root.as_bytes()).unwrap())
        .resolve("radio.test", harness.address())
        .resolve("wrong.test", harness.address())
        .no_proxy()
        .build()
        .unwrap()
}

/// Sends a request over HTTP/1.1 and reads the body, keeping the connection.
async fn ask_again(stream: &mut TlsStream<TcpStream>) -> String {
    let local = stream.get_ref().0.local_addr().unwrap().to_string();
    stream.write_all(b"GET /peer HTTP/1.1\r\nHost: radio.test\r\n\r\n").await.unwrap();
    let mut answer = Vec::new();
    while !answer.ends_with(local.as_bytes()) {
        answer.push(stream.read_u8().await.unwrap());
    }
    String::from_utf8(answer).unwrap()
}

#[tokio::test]
async fn strict_clients_accept_the_chain_for_the_right_name_only() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        assert_eq!(harness.tls.https_port(), None, "nothing to serve without a certificate");
        let authority = Authority::new();
        harness.upload(&authority.sign("radio.test")).await;

        let client = browser(&harness, &authority.root);
        let answer = client.get("https://radio.test/peer").send().await.unwrap();
        assert!(answer.text().await.unwrap().starts_with("127.0.0.1:"));
        assert!(client.get("https://wrong.test/peer").send().await.is_err());
        let stranger = browser(&harness, &Authority::new().root);
        assert!(stranger.get("https://radio.test/peer").send().await.is_err());

        // Trusting a self-signed certificate itself is enough, too.
        let own = self_signed(vec!["radio.test".into(), "127.0.0.1".into()], Utc::now()).unwrap();
        harness.upload(&own).await;
        let client = browser(&harness, &own.certificate);
        let by_address = format!("https://{}/peer", harness.address());
        for url in ["https://radio.test/peer", &by_address] {
            assert!(client.get(url).send().await.unwrap().status().is_success(), "{url}");
        }
        assert!(client.get("https://wrong.test/peer").send().await.is_err());
    })
    .await;
}

/// Browsers choose HTTP/2 for pages and HTTP/1.1 for WebSockets.
#[tokio::test]
async fn http_2_is_served_to_those_who_ask() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        let authority = Authority::new();
        harness.upload(&authority.sign("radio.test")).await;
        let mut config = (**Client::new(&authority.root).0.config()).clone();
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        let client = Client(TlsConnector::from(Arc::new(config)));
        let (stream, _) = client.connect(&harness, "radio.test").await.unwrap();
        let local = stream.get_ref().0.local_addr().unwrap().to_string();

        let (mut requests, connection) = hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(stream))
            .await
            .unwrap();
        tokio::spawn(connection);
        let request = Request::get("https://radio.test/peer").body(Body::empty()).unwrap();
        let answer = requests.send_request(request).await.unwrap();
        assert_eq!(answer.version(), Version::HTTP_2);
        let body = axum::body::to_bytes(Body::new(answer.into_body()), 100).await.unwrap();
        assert_eq!(body, local);
    })
    .await;
}

#[tokio::test]
async fn open_connections_survive_a_new_certificate_and_the_end_of_https() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        let authority = Authority::new();
        let client = Client::new(&authority.root);
        harness.upload(&authority.sign("radio.test")).await;

        let (mut open, _) = client.connect(&harness, "radio.test").await.unwrap();
        ask_again(&mut open).await;
        let (stream, _) = client.connect(&harness, "radio.test").await.unwrap();
        let (mut socket, _) = tokio_tungstenite::client_async("wss://radio.test/ws", stream).await.unwrap();

        // Matches radio.test, too, so the client accepts both.
        let mut second = CertificateParams::new(vec!["radio.test".into(), "second.test".into()]).unwrap();
        second.not_after = rcgen::date_time_ymd(2100, 1, 1);
        let key = KeyPair::generate().unwrap();
        let second = second.signed_by(&key, &authority.intermediate).unwrap();
        harness
            .upload(&PemPair {
                certificate: format!("{}{}", second.pem(), authority.intermediate.pem()),
                key: key.serialize_pem(),
            })
            .await;
        // The client remembers its session with the first certificate.
        assert_eq!(harness.served_names(&client).await.len(), 2);
        ask_again(&mut open).await;

        let port = harness.address();
        harness.set("https_enabled = false").await;
        assert_eq!(harness.tls.https_port(), None);
        assert!(TcpStream::connect(port).await.is_err());
        socket.send(Message::text("still here")).await.unwrap();
        assert_eq!(socket.next().await.unwrap().unwrap(), Message::text("still here"));

        harness.set("https_enabled = true").await;
        assert_eq!(harness.served_names(&client).await.len(), 2);
    })
    .await;
}

#[tokio::test]
async fn changed_files_are_used_and_broken_ones_are_not() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        let authority = Authority::new();
        let client = Client::new(&authority.root);
        let [certificate, key] = harness.paths();
        let assignments = format!(
            "certificate_source = 'files', certificate_path = '{}', private_key_path = '{}'",
            certificate.display(),
            key.display()
        );
        harness.set(&assignments).await;
        assert_eq!(harness.error(), Some(Problem::CertificateUnreadable));
        assert_eq!(harness.tls.https_port(), None);

        let fingerprint = || harness.tls.status().0.unwrap().fingerprint_sha256;
        harness.write(&authority.sign("radio.test"));
        harness.tls.refresh().await;
        assert_eq!(harness.error(), None);
        harness.served_names(&client).await;

        // certbot writes the certificate before the key.
        let first = fingerprint();
        let renewed = authority.sign("radio.test");
        std::fs::write(&certificate, &renewed.certificate).unwrap();
        harness.tls.refresh().await;
        assert_eq!((harness.error(), fingerprint()), (Some(Problem::KeyMismatch), first.clone()));
        harness.served_names(&client).await;
        std::fs::write(&key, &renewed.key).unwrap();
        harness.tls.refresh().await;
        assert_eq!(harness.error(), None);
        let second = fingerprint();
        assert_ne!(second, first);

        for (broken, problem) in [
            ("root:x:0:0:secret", Problem::CertificateInvalid),
            (&authority.sign_until("radio.test", 2020).certificate, Problem::KeyMismatch),
        ] {
            std::fs::write(&certificate, broken).unwrap();
            harness.tls.refresh().await;
            assert_eq!((harness.error(), fingerprint()), (Some(problem), second.clone()));
        }
        harness.write(&authority.sign_until("radio.test", 2020));
        harness.tls.refresh().await;
        assert_eq!((harness.error(), fingerprint()), (Some(Problem::Expired), second.clone()));
        std::fs::remove_file(&key).unwrap();
        harness.tls.refresh().await;
        assert_eq!((harness.error(), fingerprint()), (Some(Problem::KeyUnreadable), second));
        harness.served_names(&client).await;

        // With nothing better at hand, visitors get to decide themselves.
        harness.write(&authority.sign_until("radio.test", 2020));
        let restarted = TlsService::new();
        restarted.reload(db).await.unwrap();
        let (details, error) = restarted.status();
        assert_eq!((details.is_some(), error), (true, Some(Problem::Expired)));
    })
    .await;
}

#[tokio::test]
async fn stuck_and_broken_handshakes_hold_nobody_up() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        let authority = Authority::new();
        harness.upload(&authority.sign("radio.test")).await;
        let mut stuck = Vec::new();
        for sent in [&b""[..], b"\x16", b"\x16\x03\x01\x02\x00\x01", b"\x16garbage garbage garbage"] {
            for _ in 0..20 {
                let mut stream = harness.connect().await;
                stream.write_all(sent).await.unwrap();
                stuck.push(stream);
            }
        }
        let client = Client::new(&authority.root);
        let (mut greeted, _) = client.connect(&harness, "radio.test").await.unwrap();
        let asked = Instant::now();
        harness.served_names(&client).await;
        assert!(asked.elapsed() < Duration::from_secs(3));

        // The silent ones are let go, with and without a handshake.
        let closed = async {
            let closed = stuck[0].read(&mut [0; 16]).await;
            assert!(matches!(closed, Ok(0) | Err(_)));
            let closed = greeted.read(&mut [0; 16]).await;
            assert!(matches!(closed, Ok(0) | Err(_)));
        };
        tokio::time::timeout(Duration::from_secs(12), closed).await.expect("still open");
    })
    .await;
}

#[tokio::test]
async fn unfinished_headers_end_a_connection_and_slow_answers_do_not() {
    let ask = async |request: &str| {
        let (mut client, stream) = tokio::io::duplex(1024);
        tokio::spawn(async move {
            let service = TowerToHyperService::new(app());
            let server = server(Duration::from_millis(100));
            let _ = server.serve_connection_with_upgrades(TokioIo::new(stream), service).await;
        });
        client.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        let ended = tokio::time::timeout(Duration::from_secs(5), client.read_to_string(&mut answer)).await;
        ended.expect("still open").unwrap();
        answer
    };
    let unfinished = ask("GET /slow HTTP/1.1\r\nHost: radio").await;
    assert!(!unfinished.contains("done"), "{unfinished}");
    let slow = ask("GET /slow HTTP/1.1\r\nHost: radio.test\r\nConnection: close\r\n\r\n").await;
    assert!(slow.ends_with("done"), "{slow}");
}

/// Without it, connections of clients that lost their network stay forever.
#[tokio::test]
async fn quiet_clients_are_asked_whether_they_are_still_there() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        harness.upload(&Authority::new().sign("radio.test")).await;
        let _quiet = harness.connect().await;
        let port = format!(":{:04X}", harness.address().port());
        let is_watched = || {
            let connections = std::fs::read_to_string("/proc/net/tcp").unwrap();
            connections.lines().any(|line| {
                let fields: Vec<_> = line.split_whitespace().collect();
                // The server's end, established, with a timer of the kind for keepalive.
                fields[1].ends_with(&port) && fields[3] == "01" && fields[5].starts_with("02:")
            })
        };
        let watched = async {
            while !is_watched() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), watched).await.expect("no keepalive");
    })
    .await;
}

#[tokio::test]
async fn plain_http_on_the_https_port_is_answered() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        harness.upload(&Authority::new().sign("radio.test")).await;
        let ask = async |request: &str| {
            let mut stream = harness.connect().await;
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).await.unwrap();
            answer.to_ascii_lowercase()
        };
        let page = ask("GET /stations?x=1 HTTP/1.1\r\nHost: radio.test:3443\r\n\r\n").await;
        assert!(page.starts_with("http/1.1 308 "), "{page}");
        assert!(page.contains("\r\nlocation: https://radio.test:3443/stations?x=1\r\n"), "{page}");
        // A password was sent readable for everyone. Repeating it over HTTPS
        // would hide that.
        let api = ask("POST /api/auth/login HTTP/1.1\r\nHost: radio.test:3443\r\nContent-Length: 0\r\n\r\n").await;
        assert!(api.starts_with("http/1.1 400 "), "{api}");
    })
    .await;
}

#[tokio::test]
async fn a_taken_port_is_reported_and_tried_again() {
    run_with_test_db(async |db| {
        let taken = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = taken.local_addr().unwrap().port();
        let tls = TlsService::new();
        tls.start(db, app(), "127.0.0.1", port).await.unwrap();
        let harness = Harness {
            db,
            tls,
            files: tempfile::tempdir().unwrap(),
        };
        harness.set("https_enabled = true").await;
        harness.upload(&Authority::new().sign("radio.test")).await;
        assert_eq!((harness.error(), harness.tls.https_port()), (Some(Problem::PortUnavailable), None));
        drop(taken);
        harness.tls.refresh().await;
        assert_eq!((harness.error(), harness.tls.https_port()), (None, Some(port)));
    })
    .await;
}

#[tokio::test]
async fn stopping_answers_open_requests_first() {
    run_with_test_db(async |db| {
        let harness = Harness::new(db).await;
        let authority = Authority::new();
        harness.upload(&authority.sign("radio.test")).await;
        let address = harness.address();
        let client = browser(&harness, &authority.root);
        let answer = tokio::spawn(client.get("https://radio.test/slow").send());
        tokio::time::sleep(Duration::from_millis(200)).await;
        tokio::time::timeout(Duration::from_secs(5), harness.tls.shutdown()).await.unwrap();
        assert_eq!(answer.await.unwrap().unwrap().text().await.unwrap(), "done");
        assert!(TcpStream::connect(address).await.is_err());
    })
    .await;
}
