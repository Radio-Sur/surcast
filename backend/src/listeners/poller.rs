use std::collections::HashMap;
use std::sync::Arc;

use chrono::{TimeDelta, Utc};
use futures::StreamExt;
use reqwest::{Client, RequestBuilder};
use sqlx::PgPool;
use uuid::Uuid;

use super::models::{insert_samples, Sample};
use super::sessions::SessionTracker;
use super::xml::{self, SourceStats};
use crate::errors::AppError;
use crate::icecast::connection::http_client;
use crate::icecast::models::{get_settings, IcecastMode, IcecastSettings};
use crate::listeners::{ListenerUpdate, ListenersState, MountCount, HISTORY_SAMPLE_INTERVAL, LIVE_POLL_INTERVAL, STATS_REQUEST_TIMEOUT};
use crate::mounts::models::Mount;
use crate::mounts::repository::find_enabled;
use crate::stations::repository::find_all_station_ids;
use crate::util::url_encode;

const STATS_PATH: &str = "/admin/stats.xml";
/// How often the clients of one mount are read. Every listener is part of the
/// answer, so this is far more expensive than the stats.
const CLIENTS_INTERVAL: TimeDelta = TimeDelta::seconds(10);
/// How many mounts are asked for their clients at once.
const CLIENTS_REQUESTS: usize = 4;

/// Address and credentials of the Icecast admin interface.
struct AdminApi {
    client: Client,
    base: String,
    user: String,
    password: String,
}

struct HttpClients {
    /// Insists on publicly trusted certificates.
    strict: Client,
    /// For an external server whose certificate is not to be checked.
    lenient: Client,
}

impl AdminApi {
    fn new(settings: &IcecastSettings, clients: &HttpClients) -> Option<Self> {
        let (base, password, client) = match settings.mode {
            IcecastMode::Managed => (
                format!("http://127.0.0.1:{}", settings.port),
                &settings.admin_password,
                &clients.strict,
            ),
            IcecastMode::External => {
                let url = settings.external_url.as_deref()?.trim_end_matches('/');
                let base = if url.contains("://") {
                    url.to_owned()
                } else {
                    format!("http://{url}")
                };
                let client = if settings.external_accept_any_certificate {
                    &clients.lenient
                } else {
                    &clients.strict
                };
                (
                    base,
                    settings.external_admin_pw.as_ref().unwrap_or(&settings.admin_password),
                    client,
                )
            }
        };
        Some(Self {
            client: client.clone(),
            base,
            user: settings.admin_user.clone(),
            password: password.clone(),
        })
    }

    fn get(&self, path: &str) -> RequestBuilder {
        self.client
            .get(format!("{}{path}", self.base))
            .basic_auth(&self.user, Some(&self.password))
    }
}

/// The source feeding `path`. Icecast lists decoded paths, but one that was
/// connected with a doubly encoded path keeps the escapes.
fn find_source<'a>(sources: &'a [SourceStats], path: &str) -> Option<&'a SourceStats> {
    let path = path.trim_start_matches('/');
    let encoded = url_encode(path);
    sources.iter().find(|source| {
        let mount = source.mount.trim_start_matches('/');
        mount == path || mount == encoded
    })
}

enum StatsError {
    Unreachable(reqwest::Error),
    /// Something answered, but not with stats: wrong password, a proxy.
    Unusable(String),
}

struct Poller {
    db: PgPool,
    state: Arc<ListenersState>,
    clients: HttpClients,
    sessions: SessionTracker,
}

impl Poller {
    fn new(db: PgPool, state: Arc<ListenersState>, secret: &str) -> Self {
        let client = |accept_any_certificate| {
            http_client(accept_any_certificate)
                .build()
                .expect("statistics HTTP client configuration is valid")
        };
        Self {
            sessions: SessionTracker::new(db.clone(), secret),
            db,
            state,
            clients: HttpClients {
                strict: client(false),
                lenient: client(true),
            },
        }
    }

    async fn stats(&self, admin: &AdminApi) -> Result<Vec<SourceStats>, StatsError> {
        let response = admin
            .get(STATS_PATH)
            .timeout(STATS_REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(StatsError::Unreachable)?;
        if !response.status().is_success() {
            return Err(StatsError::Unusable(format!("status {}", response.status())));
        }
        let body = response.text().await.map_err(|error| StatsError::Unusable(error.to_string()))?;
        xml::parse_stats(&body).map_err(StatsError::Unusable)
    }

    /// Publishes the current counts of every station and optionally stores
    /// them as a sample.
    async fn poll(&mut self, persist_sample: bool) -> Result<(), AppError> {
        let settings = get_settings(&self.db).await?;
        let Some(admin) = AdminApi::new(&settings, &self.clients) else {
            return self.sessions.unanswered(Utc::now()).await;
        };
        match self.stats(&admin).await {
            Ok(sources) => self.record(&admin, &sources, persist_sample).await,
            Err(StatsError::Unreachable(error)) => {
                tracing::warn!("Icecast stats fetch failed: {error}; marking stations offline");
                self.mark_offline(persist_sample).await?;
                self.sessions.unanswered(Utc::now()).await
            }
            Err(StatsError::Unusable(reason)) => {
                tracing::warn!("Icecast stats are unusable ({reason}); skipping poll");
                self.sessions.unanswered(Utc::now()).await
            }
        }
    }

    async fn record(&mut self, admin: &AdminApi, sources: &[SourceStats], persist_sample: bool) -> Result<(), AppError> {
        let mounts = find_enabled(&self.db).await?;
        let stations = find_all_station_ids(&self.db).await?;
        let on_air: Vec<(&Mount, &SourceStats)> = mounts
            .iter()
            .filter_map(|mount| Some((mount, find_source(sources, &mount.path)?)))
            .collect();
        self.track(admin, &on_air).await?;

        let now = Utc::now();
        let mut counts = HashMap::with_capacity(on_air.len());
        let mut by_station: HashMap<Uuid, (i32, Vec<Uuid>)> = HashMap::new();
        for (mount, source) in &on_air {
            let unique = self.unique(source.listeners, [&mount.id]);
            counts.insert(
                mount.id,
                MountCount {
                    listeners: source.listeners,
                    unique,
                },
            );
            let (listeners, connected) = by_station.entry(mount.station_id).or_default();
            *listeners += source.listeners;
            if source.listeners > 0 {
                connected.push(mount.id);
            }
        }
        self.state.set_mounts(counts).await;

        let mut samples = Vec::with_capacity(stations.len());
        for (station_id,) in stations {
            let (listeners, connected) = by_station.remove(&station_id).unwrap_or_default();
            let unique = self.unique(listeners, &connected);
            samples.push(Sample {
                station_id,
                listeners,
                unique,
            });
            self.state
                .publish(ListenerUpdate {
                    station_id,
                    listeners,
                    unique,
                    updated_at: now,
                    online: true,
                })
                .await;
        }
        if persist_sample {
            insert_samples(&self.db, &samples, now).await?;
        }
        Ok(())
    }

    /// The clients are read less often than the counts, so somebody who just
    /// left may still be among them.
    fn unique<'a>(&self, listeners: i32, mounts: impl IntoIterator<Item = &'a Uuid>) -> Option<i32> {
        if listeners == 0 {
            return Some(0);
        }
        self.sessions.unique(mounts).map(|unique| unique.min(listeners))
    }

    /// Follows who is connected to the mounts that have listeners.
    async fn track(&mut self, admin: &AdminApi, on_air: &[(&Mount, &SourceStats)]) -> Result<(), AppError> {
        let now = Utc::now();
        let connected: Vec<&(&Mount, &SourceStats)> = on_air.iter().filter(|(_, source)| source.listeners > 0).collect();
        self.sessions
            .answered(&connected.iter().map(|(mount, _)| mount.id).collect(), now)
            .await?;

        let due = connected
            .into_iter()
            .filter(|(mount, _)| self.sessions.is_due(mount.id, CLIENTS_INTERVAL, now))
            .map(|(mount, source)| {
                let request = admin
                    .get(&format!("/admin/listclients?mount={}", url_encode(&source.mount)))
                    .timeout(STATS_REQUEST_TIMEOUT);
                (mount.station_id, mount.id, request)
            })
            .collect::<Vec<_>>();
        let mut answers = futures::stream::iter(due)
            .map(|(station, mount, request)| async move { (station, mount, clients(request).await) })
            .buffer_unordered(CLIENTS_REQUESTS);
        while let Some((station, mount, answer)) = answers.next().await {
            match answer {
                Ok(clients) => self.sessions.update(station, mount, clients, Utc::now()).await?,
                Err(reason) => {
                    tracing::warn!(%mount, "Icecast did not list the clients of a mount: {reason}");
                    self.sessions.listing_failed(mount, Utc::now());
                }
            }
        }
        Ok(())
    }

    /// Icecast is unreachable. Live state flips immediately, but zero samples
    /// are stored only on the history cadence, so outage rows keep the same
    /// 30 s spacing as live rows — denser zeros would overweight the outage in
    /// averages. Zeros (instead of gaps) keep averages honest.
    async fn mark_offline(&self, persist_sample: bool) -> Result<(), AppError> {
        let stations = find_all_station_ids(&self.db).await?;
        let now = Utc::now();
        self.state.set_mounts(HashMap::new()).await;
        let mut samples = Vec::with_capacity(stations.len());
        for (station_id,) in stations {
            samples.push(Sample {
                station_id,
                listeners: 0,
                unique: Some(0),
            });
            self.state
                .publish(ListenerUpdate {
                    station_id,
                    listeners: 0,
                    unique: Some(0),
                    updated_at: now,
                    online: false,
                })
                .await;
        }
        if persist_sample {
            insert_samples(&self.db, &samples, now).await?;
        }
        Ok(())
    }
}

async fn clients(request: RequestBuilder) -> Result<Vec<xml::Client>, String> {
    let response = request.send().await.map_err(|error| error.to_string())?;
    if !response.status().is_success() {
        return Err(format!("status {}", response.status()));
    }
    xml::parse_clients(&response.text().await.map_err(|error| error.to_string())?)
}

pub(super) async fn run(db: PgPool, state: Arc<ListenersState>, secret: String) {
    let mut poller = Poller::new(db, state, &secret);
    // Needs the last sample of the previous run, so it precedes the first one
    // of this run.
    if let Err(error) = poller.sessions.close_abandoned().await {
        tracing::error!("Listener sessions of the previous run stay open: {error}");
    }

    let mut interval = tokio::time::interval(LIVE_POLL_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_sample_at = None;
    loop {
        interval.tick().await;
        let persist_sample = last_sample_at.is_none_or(|last: tokio::time::Instant| last.elapsed() >= HISTORY_SAMPLE_INTERVAL);
        if persist_sample {
            last_sample_at = Some(tokio::time::Instant::now());
        }
        if let Err(e) = poller.poll(persist_sample).await {
            tracing::error!("Listener poll failed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use axum::extract::{Query, State};
    use axum::http::StatusCode;
    use axum::routing::get;

    use crate::icecast::connection::fake::self_signed;
    use crate::test_db::run_with_test_db;

    #[derive(Default)]
    struct Fake {
        /// Listener addresses by mount path, `None` for a refused listing.
        mounts: HashMap<String, (i32, Option<Vec<&'static str>>)>,
        listings: Vec<String>,
    }
    type Shared = Arc<Mutex<Fake>>;

    async fn icecast(fake: Shared) -> i32 {
        let router = axum::Router::new()
            .route(
                STATS_PATH,
                get(async |State(fake): State<Shared>| {
                    let sources: String = fake
                        .lock()
                        .unwrap()
                        .mounts
                        .iter()
                        .map(|(path, (count, _))| format!("<source mount=\"{path}\"><listeners>{count}</listeners></source>"))
                        .collect();
                    format!("<icestats>{sources}</icestats>")
                }),
            )
            .route(
                "/admin/listclients",
                get(async |State(fake): State<Shared>, Query(query): Query<HashMap<String, String>>| {
                    let mut fake = fake.lock().unwrap();
                    let path = query["mount"].clone();
                    fake.listings.push(path.clone());
                    let clients = fake.mounts[&path].1.as_ref().ok_or(StatusCode::FORBIDDEN)?;
                    let listeners: String = clients
                        .iter()
                        .enumerate()
                        .map(|(id, ip)| format!("<listener><ID>{id}</ID><IP>{ip}</IP><Connected>1</Connected></listener>"))
                        .collect();
                    Ok::<_, StatusCode>(format!("<icestats><source mount=\"x\">{listeners}</source></icestats>"))
                }),
            )
            .with_state(fake);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await });
        port.into()
    }

    async fn mount(db: &PgPool, station: Uuid, path: &str, enabled: bool) -> Uuid {
        sqlx::query_scalar("INSERT INTO station_mounts (station_id, path, enabled) VALUES ($1, $2, $3) RETURNING id")
            .bind(station)
            .bind(path)
            .bind(enabled)
            .fetch_one(db)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_station_is_the_sum_of_its_enabled_mounts() {
        run_with_test_db(async |db| {
            let user: Uuid = sqlx::query_scalar("INSERT INTO users (username, password_hash) VALUES ('poller', 'x') RETURNING id")
                .fetch_one(&db.pool)
                .await
                .unwrap();
            let mut stations = Vec::new();
            for name in ["Radio", "Silent"] {
                let id: Uuid = sqlx::query_scalar("INSERT INTO stations (name, created_by) VALUES ($1, $2) RETURNING id")
                    .bind(name)
                    .bind(user)
                    .fetch_one(&db.pool)
                    .await
                    .unwrap();
                stations.push(id);
            }
            let (radio, silent) = (stations[0], stations[1]);
            let high = mount(&db.pool, radio, "/Moja Stacja.mp3", true).await;
            let low = mount(&db.pool, radio, "/low.mp3", true).await;
            mount(&db.pool, radio, "/off.mp3", false).await;
            let absent = mount(&db.pool, silent, "/silent.mp3", true).await;

            let fake = Shared::default();
            fake.lock().unwrap().mounts = HashMap::from([
                ("/Moja Stacja.mp3".into(), (2, Some(vec!["192.0.2.1", "192.0.2.2"]))),
                ("/low.mp3".into(), (1, Some(vec!["192.0.2.1"]))),
                ("/off.mp3".into(), (9, Some(vec!["192.0.2.9"]))),
                ("/stranger.mp3".into(), (9, Some(vec!["192.0.2.9"]))),
            ]);
            let port = icecast(fake.clone()).await;
            sqlx::query("UPDATE icecast_settings SET port = $1")
                .bind(port)
                .execute(&db.pool)
                .await
                .unwrap();
            let state = ListenersState::new();
            let mut poller = Poller::new(db.pool.clone(), state.clone(), "secret");

            poller.poll(true).await.unwrap();
            let live = state.live(radio).await.unwrap();
            assert_eq!((live.listeners, live.unique, live.online), (3, Some(2), true));
            assert_eq!(state.live(silent).await.unwrap().listeners, 0);
            assert_eq!(state.mount_listeners(high).await, Some(2));
            assert_eq!(state.mount_listeners(low).await, Some(1));
            assert_eq!(state.mount_listeners(absent).await, None);
            let sample: (i32, Option<i32>) = sqlx::query_as("SELECT listeners, unique_listeners FROM listener_stats WHERE station_id = $1")
                .bind(radio)
                .fetch_one(&db.pool)
                .await
                .unwrap();
            assert_eq!(sample, (3, Some(2)));

            // The next polls read the counts only.
            fake.lock().unwrap().mounts.get_mut("/Moja Stacja.mp3").unwrap().0 = 0;
            poller.poll(false).await.unwrap();
            let live = state.live(radio).await.unwrap();
            assert_eq!((live.listeners, live.unique), (1, Some(1)));
            let mut listings = fake.lock().unwrap().listings.clone();
            listings.sort();
            assert_eq!(listings, ["/Moja Stacja.mp3", "/low.mp3"]);
            let open: Vec<Option<Uuid>> = sqlx::query_scalar("SELECT mount_id FROM listener_sessions WHERE disconnected_at IS NULL")
                .fetch_all(&db.pool)
                .await
                .unwrap();
            assert_eq!(open, [Some(low)]);
        })
        .await;
    }

    #[tokio::test]
    async fn an_unlisted_mount_leaves_the_number_of_people_open() {
        run_with_test_db(async |db| {
            let user: Uuid = sqlx::query_scalar("INSERT INTO users (username, password_hash) VALUES ('poller', 'x') RETURNING id")
                .fetch_one(&db.pool)
                .await
                .unwrap();
            let station: Uuid = sqlx::query_scalar("INSERT INTO stations (name, created_by) VALUES ('Radio', $1) RETURNING id")
                .bind(user)
                .fetch_one(&db.pool)
                .await
                .unwrap();
            let id = mount(&db.pool, station, "/a.mp3", true).await;
            let fake = Shared::default();
            fake.lock().unwrap().mounts = HashMap::from([("/a.mp3".into(), (4, None))]);
            let port = icecast(fake).await;
            sqlx::query("UPDATE icecast_settings SET port = $1")
                .bind(port)
                .execute(&db.pool)
                .await
                .unwrap();
            let state = ListenersState::new();
            let mut poller = Poller::new(db.pool.clone(), state.clone(), "secret");
            poller.poll(true).await.unwrap();
            let live = state.live(station).await.unwrap();
            assert_eq!((live.listeners, live.unique), (4, None));

            // Nothing listens there any more.
            sqlx::query("UPDATE icecast_settings SET port = 1").execute(&db.pool).await.unwrap();
            poller.poll(true).await.unwrap();
            let live = state.live(station).await.unwrap();
            assert_eq!((live.listeners, live.unique, live.online), (0, Some(0), false));
            assert_eq!(state.mount_listeners(id).await, None);
            let samples: Vec<(i32, Option<i32>)> =
                sqlx::query_as("SELECT listeners, unique_listeners FROM listener_stats ORDER BY recorded_at")
                    .fetch_all(&db.pool)
                    .await
                    .unwrap();
            assert_eq!(samples, [(4, None), (0, Some(0))]);
        })
        .await;
    }

    #[tokio::test]
    async fn an_unknown_certificate_is_read_only_on_request() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        run_with_test_db(async |db| {
            let station: Uuid = sqlx::query_scalar(
                "WITH owner AS (INSERT INTO users (username, password_hash) VALUES ('poller', 'x') RETURNING id) \
                 INSERT INTO stations (name, created_by) SELECT 'Radio', id FROM owner RETURNING id",
            )
            .fetch_one(&db.pool)
            .await
            .unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let tls = self_signed();
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let Ok(mut stream) = tls.accept(stream).await else { continue };
                    let _ = stream.read(&mut [0; 4096]).await;
                    let answer = b"HTTP/1.0 200 OK\r\nContent-Length: 11\r\n\r\n<icestats/>";
                    let _ = stream.write_all(answer).await;
                    let _ = stream.shutdown().await;
                }
            });
            sqlx::query("UPDATE icecast_settings SET mode = 'external', external_url = $1")
                .bind(format!("https://localhost:{port}"))
                .execute(&db.pool)
                .await
                .unwrap();
            let state = ListenersState::new();
            let mut poller = Poller::new(db.pool.clone(), state.clone(), "secret");
            poller.poll(false).await.unwrap();
            assert!(!state.live(station).await.unwrap().online);
            sqlx::query("UPDATE icecast_settings SET external_accept_any_certificate = true")
                .execute(&db.pool)
                .await
                .unwrap();
            poller.poll(false).await.unwrap();
            assert!(state.live(station).await.unwrap().online);
        })
        .await;
    }

    #[test]
    fn finds_a_mount_with_or_without_leading_slash_and_escapes() {
        let source = |mount: &str| SourceStats {
            mount: mount.into(),
            listeners: 5,
        };
        let sources = [source("/main.mp3"), source("/Moja%20Stacja.mp3")];
        for path in ["main.mp3", "/main.mp3", "/Moja Stacja.mp3"] {
            assert!(find_source(&sources, path).is_some(), "{path}");
        }
        assert!(find_source(&sources, "/other.mp3").is_none());
    }
}
