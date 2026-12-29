//! The server DJ software connects to: an Icecast look-alike that takes one
//! source per station.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Local;
use sqlx::PgPool;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;

use super::credentials;
use super::gate::{Gate, Waiting};
use super::models::slot_end;
use super::protocol::{read_head, Head, HeadError};
use super::repository::{self, Dj};
use super::session::Session;
use crate::api::StreamersMap;
use crate::auth::passwords;
use crate::broadcast::engine::{LiveInput, LiveRefused, LiveSession};
use crate::errors::AppError;
use crate::events::EventBus;
use crate::web::{starts_with_tls, TlsService};

/// How long a client may take to send its request, with the TLS handshake.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// How long shows may take to end when the server stops.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);
/// Password checks at a time. Each keeps a core busy for a moment, which must
/// not be noticed by the stations.
const PASSWORD_CHECKS: usize = 2;

/// Either plain or encrypted.
pub(super) type Connection = Box<dyn Transport>;

pub(super) trait Transport: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Transport for T {}

/// The stations as seen from here.
#[async_trait]
pub(super) trait Stations: Send + Sync + 'static {
    /// Puts a DJ on air.
    async fn connect(&self, station_id: Uuid, session: LiveSession) -> Result<Box<dyn OnAir>, Refusal>;
    fn set_title(&self, station_id: Uuid, broadcast_id: Uuid, title: String);
}

/// A DJ's place in the program, given up when dropped.
#[async_trait]
pub(super) trait OnAir: Send + Sync {
    fn push(&self, samples: &[i16]);
    /// Resolves when the DJ has to go.
    async fn closed(&self);
}

#[async_trait]
impl OnAir for LiveInput {
    fn push(&self, samples: &[i16]) {
        LiveInput::push(self, samples);
    }

    async fn closed(&self) {
        LiveInput::closed(self).await;
    }
}

#[async_trait]
impl Stations for StreamersMap {
    async fn connect(&self, station_id: Uuid, session: LiveSession) -> Result<Box<dyn OnAir>, Refusal> {
        let streamer = self.lock().unwrap_or_else(|error| error.into_inner()).get(&station_id).cloned();
        match streamer.ok_or(Refusal::NotStarted)?.connect_live(session).await {
            Ok(input) => Ok(Box::new(input)),
            Err(LiveRefused::Busy) => Err(Refusal::Busy),
            Err(LiveRefused::Stopped) => Err(Refusal::NotStarted),
            Err(LiveRefused::Dismissed) => Err(Refusal::Dismissed),
        }
    }

    fn set_title(&self, station_id: Uuid, broadcast_id: Uuid, title: String) {
        let streamer = self.lock().unwrap_or_else(|error| error.into_inner()).get(&station_id).cloned();
        if let Some(streamer) = streamer {
            streamer.set_live_title(broadcast_id, title);
        }
    }
}

/// Why a DJ is not let in. Shown by the DJ software.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    Malformed,
    Unauthorized,
    Throttled,
    LiveDisabled,
    AccountInactive,
    OutsideSchedule,
    Busy,
    Dismissed,
    NotStarted,
    NotOnAir,
    UnknownPath,
    Failed,
}

impl Refusal {
    fn status(self) -> u16 {
        match self {
            Self::Malformed | Self::NotOnAir => 400,
            Self::Unauthorized => 401,
            Self::LiveDisabled | Self::AccountInactive | Self::OutsideSchedule | Self::Busy | Self::Dismissed | Self::NotStarted => 403,
            Self::UnknownPath => 404,
            Self::Throttled => 429,
            Self::Failed => 500,
        }
    }

    pub fn reason(self) -> &'static str {
        match self {
            Self::Malformed => "Bad request",
            Self::Unauthorized => "Wrong mount, username or password",
            Self::Throttled => "Too many failed logins, try again in a few minutes",
            Self::LiveDisabled => "Live broadcasts are disabled on this station",
            Self::AccountInactive => "This DJ account is inactive",
            Self::OutsideSchedule => "This DJ account is outside its schedule",
            Self::Busy => "Another DJ is on air",
            Self::Dismissed => "The station disconnected you, try again in a minute",
            Self::NotStarted => "The station is not started",
            Self::NotOnAir => "You are not on air",
            Self::UnknownPath => "This port is for DJ software only",
            Self::Failed => "Server error",
        }
    }
}

impl From<AppError> for Refusal {
    /// The cause is logged where the error is made.
    fn from(_: AppError) -> Self {
        Self::Failed
    }
}

/// Whether the settings let this DJ on air right now.
pub(super) fn admit(dj: &Dj) -> Result<(), Refusal> {
    if !dj.settings.enabled {
        Err(Refusal::LiveDisabled)
    } else if !dj.is_active {
        Err(Refusal::AccountInactive)
    } else if dj.enforce_schedule && slot_end(&dj.schedule, Local::now().naive_local()).is_none() {
        Err(Refusal::OutsideSchedule)
    } else {
        Ok(())
    }
}

/// The accepting task with the connections it started.
pub struct LiveServer {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl LiveServer {
    pub(super) fn start(
        listener: TcpListener,
        db: PgPool,
        stations: Arc<dyn Stations>,
        tls: Arc<TlsService>,
        events: Arc<EventBus>,
    ) -> Self {
        let (stop, stopped) = watch::channel(false);
        let harbor = Arc::new(Harbor {
            db,
            stations,
            tls,
            events,
            gate: Arc::default(),
            password_checks: Semaphore::new(PASSWORD_CHECKS),
            on_air: Mutex::default(),
            stopped,
        });
        Self {
            stop,
            task: tokio::spawn(accept(listener, harbor)),
        }
    }

    /// Disconnects every DJ and waits until they are gone.
    pub async fn shutdown(self) {
        let _ = self.stop.send(true);
        if tokio::time::timeout(SHUTDOWN_TIMEOUT, self.task).await.is_err() {
            tracing::warn!("live broadcasts did not end in time; they are closed on the next start");
        }
    }
}

async fn accept(listener: TcpListener, harbor: Arc<Harbor>) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            () = harbor.stopped() => break,
            Some(_) = connections.join_next() => {}
            accepted = listener.accept() => match accepted {
                Ok((stream, address)) => match harbor.gate.enter(address.ip()) {
                    Some(waiting) => {
                        connections.spawn(harbor.clone().serve(stream, address, waiting));
                    }
                    None => tracing::debug!(%address, "too many waiting connections"),
                },
                Err(error) => {
                    // Out of file descriptors, most likely; retrying at once
                    // would only burn a core.
                    tracing::warn!(%error, "failed to accept a live connection");
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            },
        }
    }
    drop(listener);
    while connections.join_next().await.is_some() {}
}

/// Who is connected to a station, to tell whose titles to take.
#[derive(Clone, Copy)]
struct Current {
    streamer_id: Uuid,
    broadcast_id: Uuid,
}

pub(super) struct Harbor {
    pub db: PgPool,
    pub stations: Arc<dyn Stations>,
    tls: Arc<TlsService>,
    pub events: Arc<EventBus>,
    gate: Arc<Gate>,
    password_checks: Semaphore,
    on_air: Mutex<HashMap<Uuid, Current>>,
    stopped: watch::Receiver<bool>,
}

impl Harbor {
    fn on_air(&self) -> MutexGuard<'_, HashMap<Uuid, Current>> {
        self.on_air.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Resolves when the server stops.
    pub async fn stopped(&self) {
        let _ = self.stopped.clone().wait_for(|stopped| *stopped).await;
    }

    /// Takes plain and encrypted connections alike, once there is a
    /// certificate.
    async fn negotiate(&self, stream: TcpStream) -> std::io::Result<Connection> {
        match self.tls.live_config() {
            Some(config) if starts_with_tls(&stream).await? => Ok(Box::new(TlsAcceptor::from(config).accept(stream).await?)),
            _ => Ok(Box::new(stream)),
        }
    }

    async fn serve(self: Arc<Self>, stream: TcpStream, address: SocketAddr, waiting: Waiting) {
        let request = async {
            let mut stream = self.negotiate(stream).await.inspect_err(|error| {
                tracing::debug!(%address, %error, "no TLS connection to DJ software");
            })?;
            let read = read_head(&mut stream).await;
            std::io::Result::Ok((stream, read))
        };
        let request = tokio::select! {
            request = tokio::time::timeout(REQUEST_TIMEOUT, request) => request,
            () = self.stopped() => return,
        };
        let Ok(Ok((stream, read))) = request else { return };
        let (head, rest) = match read {
            Ok(request) => request,
            Err(HeadError::Closed) => return,
            Err(error @ (HeadError::TooLarge | HeadError::Malformed)) => {
                tracing::debug!(%address, ?error, "refused a live connection");
                let answer = "HTTP/1.0 400 Bad Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";
                return finish(stream, answer).await;
            }
        };
        let path = head.path();
        let answer = match (head.method.as_str(), path.as_str()) {
            ("SOURCE" | "PUT", _) => match self.open(&head, &path, address.ip()).await {
                Ok(session) => {
                    drop(waiting);
                    return self.broadcast(session, stream, head, rest).await;
                }
                Err(refusal) => Err(refusal),
            },
            ("GET", "/admin/metadata") => self.update_title(&head, address.ip()).await.map(|()| {
                let body =
                    "<?xml version=\"1.0\"?>\n<iceresponse><message>Metadata update successful</message><return>1</return></iceresponse>\n";
                head.response(200, "OK", "Content-Type: text/xml\r\n", body)
            }),
            // libshout asks what the server can do before it connects.
            ("OPTIONS", _) => Ok(head.response(200, "OK", ALLOW, "")),
            ("GET", path) if path.starts_with("/admin/") => Err(Refusal::Unauthorized),
            _ => Err(Refusal::UnknownPath),
        };
        let answer = answer.unwrap_or_else(|refusal| {
            tracing::info!(%address, ?path, reason = refusal.reason(), "refused a live connection");
            refuse(&head, refusal)
        });
        finish(stream, &answer).await;
    }

    /// The account of the credentials in `head`, on the station of `mount`.
    async fn authenticate(&self, head: &Head, mount: &str, address: IpAddr) -> Result<Dj, Refusal> {
        if self.gate.is_throttled(address, Instant::now()) {
            return Err(Refusal::Throttled);
        }
        // Clients may try without a password first, to learn how to log in.
        let (username, password) = head.credentials().ok_or(Refusal::Unauthorized)?;
        passwords::hold_refusal(self.check_login(&username, &password, mount, address)).await
    }

    async fn check_login(&self, username: &str, password: &str, mount: &str, address: IpAddr) -> Result<Dj, Refusal> {
        let login = {
            let _permit = self.password_checks.acquire().await.expect("never closed");
            credentials::verify(&self.db, &station_of(mount), username, password).await?
        };
        match login {
            // Deleted or given a new password in the meantime, if there is no
            // such DJ any more.
            Some(login) => repository::find_dj(&self.db, login.streamer_id)
                .await?
                .filter(|dj| dj.password_hash == login.password_hash)
                .ok_or(Refusal::Unauthorized),
            None => {
                self.gate.record_failure(address, Instant::now());
                Err(Refusal::Unauthorized)
            }
        }
    }

    /// Puts the DJ on air.
    async fn open(self: &Arc<Self>, head: &Head, mount: &str, address: IpAddr) -> Result<Session, Refusal> {
        let dj = self.authenticate(head, mount, address).await?;
        admit(&dj)?;
        let decoder = super::decoder::start().map_err(|error| {
            tracing::error!(%error, "cannot take a DJ on air");
            Refusal::Failed
        })?;
        // The engine refers to the broadcast, so it has to exist first.
        let (broadcast_id, started_at) = repository::start_broadcast(&self.db, &dj).await?;
        let connected = async {
            let session = LiveSession {
                broadcast_id,
                streamer_id: dj.id,
                streamer_name: dj.name.clone(),
                transition: dj.settings.transition(),
            };
            let on_air = self.stations.connect(dj.station_id, session).await?;
            // The panel disconnects whoever is on air after a change. A change
            // made before that point is noticed here.
            let saved = repository::find_dj(&self.db, dj.id).await?.ok_or(Refusal::Unauthorized)?;
            if saved.password_hash != dj.password_hash {
                return Err(Refusal::Unauthorized);
            }
            admit(&saved)?;
            Ok((saved, on_air))
        };
        match connected.await {
            Ok((dj, on_air)) => {
                let current = Current {
                    streamer_id: dj.id,
                    broadcast_id,
                };
                self.on_air().insert(dj.station_id, current);
                Ok(Session {
                    harbor: self.clone(),
                    broadcast_id,
                    started_at,
                    dj,
                    on_air,
                    decoder,
                })
            }
            Err(refusal) => {
                repository::cancel_broadcast(&self.db, broadcast_id).await?;
                Err(refusal)
            }
        }
    }

    async fn broadcast(&self, session: Session, mut stream: Connection, head: Head, rest: Vec<u8>) {
        // A client that is gone already is noticed when reading.
        let _ = send(&mut stream, &head.go_ahead()).await;
        session.run(stream, &head, rest).await;
    }

    /// Forgets a DJ who left, unless the next one is connected already.
    pub fn leave(&self, station_id: Uuid, broadcast_id: Uuid) {
        let mut on_air = self.on_air();
        if on_air.get(&station_id).is_some_and(|current| current.broadcast_id == broadcast_id) {
            on_air.remove(&station_id);
        }
    }

    /// `/admin/metadata`: the title of what the DJ plays.
    async fn update_title(&self, head: &Head, address: IpAddr) -> Result<(), Refusal> {
        let mount = head.query("mount").ok_or(Refusal::Malformed)?;
        let dj = self.authenticate(head, &mount, address).await?;
        if head.query("mode").is_some_and(|mode| mode != "updinfo") {
            return Err(Refusal::Malformed);
        }
        let current = self.on_air().get(&dj.station_id).copied();
        let current = current.filter(|current| current.streamer_id == dj.id).ok_or(Refusal::NotOnAir)?;
        let title = match head.query("song") {
            Some(song) => super::format_title("", &song),
            None => super::format_title(
                &head.query("artist").unwrap_or_default(),
                &head.query("title").ok_or(Refusal::Malformed)?,
            ),
        };
        self.stations.set_title(dj.station_id, current.broadcast_id, title);
        Ok(())
    }
}

const ALLOW: &str = "Allow: GET, OPTIONS, SOURCE, PUT\r\n";

fn refuse(head: &Head, refusal: Refusal) -> String {
    let reason = refusal.reason();
    let headers = match refusal {
        Refusal::Unauthorized => format!("WWW-Authenticate: Basic realm=\"Surcast\"\r\n{ALLOW}"),
        Refusal::Throttled => "Retry-After: 300\r\n".to_owned(),
        _ => ALLOW.to_owned(),
    };
    head.response(
        refusal.status(),
        reason,
        &format!("{headers}Content-Type: text/plain\r\n"),
        &format!("{reason}\n"),
    )
}

/// The slug or id in a mount such as `/my-station.mp3`. Neither contains dots.
fn station_of(mount: &str) -> String {
    let name = mount.trim_matches('/');
    name.split_once('.').map_or(name, |(name, _)| name).to_ascii_lowercase()
}

/// Encrypted data may stay in a buffer until it is flushed.
pub(super) async fn send(stream: &mut Connection, answer: &str) -> std::io::Result<()> {
    stream.write_all(answer.as_bytes()).await?;
    stream.flush().await
}

/// Sends the last answer. Closing with unread data would discard it on the
/// client's side, so whatever is still coming is read for a moment.
async fn finish(mut stream: Connection, answer: &str) {
    let sent = async {
        stream.write_all(answer.as_bytes()).await?;
        stream.shutdown().await?;
        let mut ignored = [0; 4096];
        while stream.read(&mut ignored).await? > 0 {}
        std::io::Result::Ok(())
    };
    let _ = tokio::time::timeout(Duration::from_secs(2), sent).await;
}
