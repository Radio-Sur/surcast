mod api_common;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use rcgen::{CertificateParams, KeyPair};
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};
use sqlx::PgPool;
use surcast_backend::api::{router, Services};
use surcast_backend::icecast::IcecastManager;
use surcast_backend::listeners::ListenersState;
use surcast_backend::web;
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::CertificateDer;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tokio_tungstenite::tungstenite::Message;

/// The panel on both ports, wired like `main.rs`.
struct Panel {
    http: SocketAddr,
    services: Services,
    token: String,
}

struct Answer {
    status: StatusCode,
    location: Option<String>,
    body: Value,
}

impl Panel {
    async fn new(db: PgPool) -> Self {
        let config = api_common::test_config();
        let services = Services::new(&config);
        let app = router::create_router_with(
            db.clone(),
            config.clone(),
            Arc::new(Mutex::new(HashMap::new())),
            Arc::default(),
            IcecastManager::new(std::path::Path::new(&config.music_dir).join(".icecast-test")),
            ListenersState::new(),
            Arc::default(),
            services.clone(),
        );
        services.tls.start(&db, app.clone(), "127.0.0.1", 0).await.unwrap();
        let app = app.layer(axum::middleware::from_fn_with_state(services.tls.clone(), web::redirect_to_https));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await });
        let mut panel = Self {
            http,
            services,
            token: String::new(),
        };
        let account = json!({"username": "admin", "password": "admin123"});
        panel.http(Method::POST, "/api/setup/init", Some(account.clone())).await;
        let answer = panel.http(Method::POST, "/api/auth/login", Some(account)).await;
        panel.token = answer.body["access_token"].as_str().unwrap().to_owned();
        panel
    }

    fn https_port(&self) -> u16 {
        self.services.tls.https_port().expect("HTTPS is served")
    }

    async fn send(&self, url: String, method: Method, headers: &[(&'static str, &str)], body: Option<Value>) -> Answer {
        let client = reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .unwrap();
        let mut request = client.request(method, url).bearer_auth(&self.token);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let answer = request.send().await.unwrap();
        Answer {
            status: answer.status(),
            location: answer
                .headers()
                .get("location")
                .map(|location| location.to_str().unwrap().to_owned()),
            body: answer.json().await.unwrap_or_default(),
        }
    }

    async fn http(&self, method: Method, path: &str, body: Option<Value>) -> Answer {
        self.send(format!("http://{}{path}", self.http), method, &[], body).await
    }

    /// Changes the settings from a browser that shows the panel over HTTPS.
    async fn put_from_https(&self, body: Value) -> Answer {
        let origin = format!("https://127.0.0.1:{}", self.https_port());
        let url = format!("{origin}/api/admin/web");
        self.send(url, Method::PUT, &[("Origin", &origin)], Some(body)).await
    }

    async fn put(&self, body: Value) -> Answer {
        self.http(Method::PUT, "/api/admin/web", Some(body)).await
    }

    async fn settings(&self) -> Value {
        self.http(Method::GET, "/api/admin/web", None).await.body
    }
}

fn pair(name: &str) -> (String, String) {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(vec![name.into()]).unwrap();
    params.not_after = rcgen::date_time_ymd(2100, 1, 1);
    (params.self_signed(&key).unwrap().pem(), key.serialize_pem())
}

fn assert_refused(answer: &Answer, code: &str) {
    assert_eq!(answer.status, 400, "{}", answer.body);
    assert_eq!(answer.body["code"], code);
}

#[sqlx::test(migrations = "./migrations")]
async fn turning_https_on_is_enough_to_use_the_panel_over_it(db: PgPool) {
    let panel = Panel::new(db.clone()).await;
    let fresh = panel.settings().await;
    assert_eq!((&fresh["https_enabled"], &fresh["certificate"]), (&json!(false), &Value::Null));

    let on = panel
        .put(json!({"https_enabled": true, "public_url": "https://radio.example.com/"}))
        .await;
    assert_eq!(on.status, 200, "{}", on.body);
    assert_eq!(on.body["public_url"], "https://radio.example.com");
    assert_eq!(on.body["error"], Value::Null);
    let certificate = &on.body["certificate"];
    assert_eq!(certificate["names"], json!(["radio.example.com", "127.0.0.1", "localhost"]));
    assert_eq!(certificate["self_signed"], true);

    let mut roots = RootCertStore::empty();
    let pem: String = sqlx::query_scalar("SELECT self_signed_certificate FROM web_settings")
        .fetch_one(&db)
        .await
        .unwrap();
    roots.add(CertificateDer::from_pem_slice(pem.as_bytes()).unwrap()).unwrap();
    let config = ClientConfig::builder().with_root_certificates(roots).with_no_client_auth();
    let stream = TcpStream::connect(("127.0.0.1", panel.https_port())).await.unwrap();
    let stream = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect("radio.example.com".try_into().unwrap(), stream)
        .await
        .unwrap();
    let (mut socket, _) = tokio_tungstenite::client_async("wss://radio.example.com/api/ws", stream)
        .await
        .unwrap();
    let hello = json!({"type": "auth", "token": panel.token}).to_string();
    socket.send(Message::text(hello)).await.unwrap();
    let answer = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Message::Text(text) = socket.next().await.unwrap().unwrap() {
                return serde_json::from_str::<Value>(&text).unwrap();
            }
        }
    });
    assert_eq!(answer.await.unwrap()["type"], "auth_ok");
}

#[sqlx::test(migrations = "./migrations")]
async fn only_a_matching_valid_pair_replaces_the_certificate(db: PgPool) {
    let panel = Panel::new(db).await;
    let upload = async |certificate: &str, key: &str| {
        let body = json!({"certificate_pem": certificate, "private_key_pem": key});
        panel.http(Method::PUT, "/api/admin/web/certificate", Some(body)).await
    };
    assert_refused(&panel.put(json!({"certificate_source": "uploaded"})).await, "CERTIFICATE_INVALID");

    let (certificate, key) = pair("one.test");
    let uploaded = upload(&certificate, &key).await;
    assert_eq!(uploaded.status, 200, "{}", uploaded.body);
    assert_eq!(uploaded.body["certificate_source"], "uploaded");
    assert_eq!(uploaded.body["certificate"]["names"], json!(["one.test"]));

    let (other, other_key) = pair("other.test");
    let old_key = KeyPair::generate().unwrap();
    let mut expired = CertificateParams::new(vec!["one.test".into()]).unwrap();
    expired.not_after = rcgen::date_time_ymd(2020, 1, 1);
    let expired = expired.self_signed(&old_key).unwrap().pem();
    for (certificate, key, reason) in [
        (other.as_str(), key.as_str(), "key_mismatch"),
        ("nonsense", &other_key, "certificate_invalid"),
        (&expired, &old_key.serialize_pem(), "expired"),
    ] {
        let refused = upload(certificate, key).await;
        assert_refused(&refused, "CERTIFICATE_INVALID");
        assert_eq!(refused.body["details"], reason);
    }
    let settings = panel.settings().await;
    assert_eq!(settings["certificate"]["names"], json!(["one.test"]));
    for secret in ["PRIVATE", key.lines().nth(1).unwrap()] {
        assert!(!settings.to_string().contains(secret));
    }

    // Each source keeps its certificate.
    let request = json!({"names": ["Radio.Test", "radio.test", "10.0.0.7"]});
    let created = panel
        .http(Method::POST, "/api/admin/web/certificate/self-signed", Some(request))
        .await;
    assert_eq!(created.body["certificate_source"], "self_signed", "{}", created.body);
    assert_eq!(created.body["certificate"]["names"], json!(["radio.test", "10.0.0.7"]));
    let back = panel.put(json!({"certificate_source": "uploaded"})).await;
    assert_eq!(back.body["certificate"]["names"], json!(["one.test"]));

    for names in [json!([]), json!(["https://radio.test"])] {
        let answer = panel
            .http(
                Method::POST,
                "/api/admin/web/certificate/self-signed",
                Some(json!({ "names": names })),
            )
            .await;
        assert_refused(&answer, "CERTIFICATE_NAME_INVALID");
    }
    assert_refused(&panel.put(json!({"public_url": "radio.test"})).await, "PUBLIC_URL_INVALID");
}

#[sqlx::test(migrations = "./migrations")]
async fn the_redirect_never_locks_anyone_out(db: PgPool) {
    let panel = Panel::new(db).await;
    let page = async |headers: &[(&'static str, &str)]| {
        let answer = panel
            .send(format!("http://{}/stations?a=b", panel.http), Method::GET, headers, None)
            .await;
        (answer.status.as_u16(), answer.location)
    };
    let on = json!({"redirect_to_https": true});
    // Neither before HTTPS works nor before it was seen working.
    assert_refused(&panel.put(on.clone()).await, "HTTPS_REDIRECT_UNSAFE");
    let both = json!({"https_enabled": true, "redirect_to_https": true});
    assert_refused(&panel.put(both).await, "HTTPS_REDIRECT_UNSAFE");
    assert_eq!(panel.settings().await["https_enabled"], false, "nothing of it was saved");
    panel.put(json!({"https_enabled": true})).await;
    assert_refused(&panel.put(on.clone()).await, "HTTPS_REDIRECT_UNSAFE");
    assert_eq!(page(&[]).await.1, None);

    let saved = panel.put_from_https(on.clone()).await;
    assert_eq!(saved.body["redirect_to_https"], true, "{}", saved.body);
    let target = format!("https://127.0.0.1:{}/stations?a=b", panel.https_port());
    assert_eq!(page(&[]).await, (308, Some(target)));
    assert_eq!(page(&[("X-Forwarded-Proto", "https")]).await.1, None);
    for path in ["/api/health", "/listen/radio", "/assets/app.js"] {
        assert_eq!(panel.http(Method::GET, path, None).await.location, None, "{path}");
    }

    // A new address was not seen working, so the redirect ends.
    let moved = panel.put_from_https(json!({"public_url": "https://radio.example.com"})).await;
    assert_eq!(moved.status, 200, "{}", moved.body);
    assert_eq!(moved.body["redirect_to_https"], false);
    assert_eq!(page(&[]).await.1, None);

    panel.put_from_https(json!({"public_url": ""})).await;
    panel.put_from_https(on).await;
    assert_eq!(page(&[]).await.0, 308);
    let off = panel.put_from_https(json!({"https_enabled": false})).await;
    assert_eq!((off.status.as_u16(), &off.body["redirect_to_https"]), (200, &json!(false)));
    assert_eq!(page(&[]).await.1, None);
}
