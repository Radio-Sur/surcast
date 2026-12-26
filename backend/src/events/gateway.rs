//! The WebSocket gateway for programs: `GET /api/v1/gateway`. The protocol is
//! described in `static/openapi/gateway.json`.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::net::IpAddr;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use futures::{stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::{mpsc, watch};
use tokio::time::{sleep, sleep_until, timeout, timeout_at, Instant};
use uuid::Uuid;

use super::{Event, EventData};
use crate::api::AppState;
use crate::auth::middleware::{authenticate, authenticate_api_token, AuthUser, TokenGrant};
use crate::auth::models::Role;
use crate::auth::permissions::Access;
use crate::auth::repository::find_user_by_id;
use crate::auth::scopes::Scope;
use crate::auth::throttle::ClientAddress;
use crate::errors::AppError;
use crate::logs::audit::Actor;
use crate::stations::handlers::stream::StationCommand;
use crate::stations::repository::find_all_stations;

#[cfg(test)]
mod tests;

const TOKEN_INVALID: u16 = 4001;
const MESSAGE_INVALID: u16 = 4002;
const NOT_IDENTIFIED: u16 = 4003;
const NO_HEARTBEAT: u16 = 4004;
const OVERLOADED: u16 = 4008;
const GOING_AWAY: u16 = axum::extract::ws::close_code::AWAY;

/// Commands of one connection that may wait for the one being executed.
const WAITING_COMMANDS: usize = 16;
/// How long a client may take to answer the end of the connection.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
struct Limits {
    /// A client that is silent for two of these is gone.
    heartbeat: Duration,
    /// Time to identify.
    identify: Duration,
    /// How often accounts and tokens are looked at again.
    refresh: Duration,
    /// Time to take one message.
    send: Duration,
    message_bytes: usize,
    /// Messages a client may send at once, and the time that gives it another.
    burst: u32,
    pace: Duration,
    /// Per account.
    connections: usize,
}

const LIMITS: Limits = Limits {
    heartbeat: Duration::from_secs(30),
    identify: Duration::from_secs(10),
    refresh: Duration::from_secs(1),
    send: Duration::from_secs(10),
    message_bytes: 16 * 1024,
    burst: 60,
    pace: Duration::from_millis(500),
    connections: 20,
};

/// Needs no session: the client identifies itself with a token.
pub fn routes() -> Router<AppState> {
    routes_with(LIMITS)
}

fn routes_with(limits: Limits) -> Router<AppState> {
    Router::new()
        .route("/api/v1/gateway", get(connect))
        .layer(Extension(Arc::new(Gateway {
            limits,
            accounts: Mutex::default(),
            connections: Mutex::default(),
        })))
}

async fn connect(
    ws: WebSocketUpgrade,
    ClientAddress(address): ClientAddress,
    State(state): State<AppState>,
    Extension(gateway): Extension<Arc<Gateway>>,
) -> Response {
    // Beyond its own limit a message still gets an answer up to this one.
    let largest = gateway.limits.message_bytes * 4;
    ws.max_message_size(largest)
        .max_frame_size(largest)
        .on_upgrade(move |socket| async move {
            let connection = Connection {
                socket,
                state,
                address,
                limits: gateway.limits,
                last_seen: Instant::now(),
                allowance: Allowance::new(gateway.limits),
            };
            connection.run(&gateway).await;
        })
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// What the connections share.
struct Gateway {
    limits: Limits,
    /// By token.
    accounts: Mutex<HashMap<String, Weak<Account>>>,
    /// Open connections by account.
    connections: Mutex<HashMap<Uuid, usize>>,
}

impl Gateway {
    async fn sign_in(&self, state: &AppState, token: String) -> Result<Arc<Account>, AppError> {
        let (db, jwt_secret) = (state.auth_db.clone(), state.config.jwt_secret.clone());
        let identity = Arc::new(Identity::load(&db, &jwt_secret, &token).await?);
        let mut accounts = lock(&self.accounts);
        if let Some(account) = accounts.get(&token).and_then(Weak::upgrade) {
            account.identity.send_replace(Some(identity));
            return Ok(account);
        }
        accounts.retain(|_, account| account.strong_count() > 0);
        let account = Arc::new(Account {
            db,
            jwt_secret,
            token: token.clone(),
            identity: watch::Sender::new(Some(identity)),
        });
        accounts.insert(token, Arc::downgrade(&account));
        tokio::spawn(keep_current(Arc::downgrade(&account), self.limits.refresh));
        Ok(account)
    }

    async fn admit(self: &Arc<Self>, state: &AppState, token: String) -> Result<(Arc<Account>, Place), End> {
        let account = self.sign_in(state, token).await.map_err(|error| match error {
            AppError::Unauthorized { .. } => close(TOKEN_INVALID, "invalid token"),
            AppError::Forbidden { .. } => close(TOKEN_INVALID, "not available for this account"),
            _ => internal_error(),
        })?;
        let user = account.identity.borrow().as_ref().map(|identity| identity.user.id);
        let user = user.ok_or_else(|| close(TOKEN_INVALID, "invalid token"))?;
        let place = self.enter(user).ok_or_else(|| close(OVERLOADED, "too many connections"))?;
        Ok((account, place))
    }

    /// `None` when the account has too many connections.
    fn enter(self: &Arc<Self>, user: Uuid) -> Option<Place> {
        let mut connections = lock(&self.connections);
        let count = connections.entry(user).or_default();
        if *count >= self.limits.connections {
            return None;
        }
        *count += 1;
        Some(Place {
            gateway: self.clone(),
            user,
        })
    }
}

/// Counts as a connection of the account until dropped.
struct Place {
    gateway: Arc<Gateway>,
    user: Uuid,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut connections = lock(&self.gateway.connections);
        if let Some(count) = connections.get_mut(&self.user) {
            *count -= 1;
            if *count == 0 {
                connections.remove(&self.user);
            }
        }
    }
}

/// Who is behind a token, and what they may do.
struct Identity {
    user: AuthUser,
    access: Access,
}

impl Identity {
    async fn load(db: &PgPool, jwt_secret: &str, token: &str) -> Result<Self, AppError> {
        let user = if token.starts_with("sur_") {
            authenticate_api_token(db, token).await?
        } else {
            let user = authenticate(db, token, jwt_secret).await?;
            if user.role == Role::Demo {
                return Err(crate::demo::unavailable());
            }
            AuthUser {
                id: user.id,
                role: user.role,
                token: None,
            }
        };
        let access = Access::load(db, &user).await?;
        Ok(Self { user, access })
    }

    fn grant(&self) -> Option<&TokenGrant> {
        self.user.token.as_deref()
    }

    fn has_scope(&self, scope: Scope) -> bool {
        self.grant().is_none_or(|grant| grant.allows(scope))
    }

    /// Whether the token is not limited to other stations.
    fn reaches(&self, station: Uuid) -> bool {
        let stations = self.grant().and_then(|grant| grant.station_ids.as_ref());
        stations.is_none_or(|stations| stations.contains(&station))
    }

    fn sees(&self, station: Uuid) -> bool {
        self.reaches(station) && self.access.sees(station)
    }

    fn receives_type(&self, event_type: &str) -> bool {
        self.has_scope(EventData::scope(event_type)) && (!EventData::is_system(event_type) || self.user.role == Role::Admin)
    }

    fn receives(&self, event: &Event) -> bool {
        let event_type = event.data.event_type();
        let permission = EventData::permission(event_type);
        self.receives_type(event_type)
            && event
                .station_id
                .is_none_or(|station| self.reaches(station) && self.access.allows_station(station, permission))
    }

    fn require_command(&self, command: StationCommand, station: Uuid) -> Result<(), AppError> {
        if !self.has_scope(Scope::PlaybackWrite) {
            return Err(
                AppError::forbidden(format!("This token lacks the scope {}", Scope::PlaybackWrite.as_str()))
                    .with_code("TOKEN_SCOPE_MISSING"),
            );
        }
        if !self.reaches(station) {
            return Err(AppError::not_found("Station not found".into()));
        }
        self.access.require_station(station, command.permission())
    }

    fn may_the_same_as(&self, other: &Self) -> bool {
        let limits = |identity: &Self| {
            let grant = identity.grant();
            grant.map(|grant| (grant.scopes.clone(), grant.station_ids.clone()))
        };
        self.user.role == other.user.role && self.access == other.access && limits(self) == limits(other)
    }
}

/// The identity of a token, kept up to date for all of its connections.
struct Account {
    db: PgPool,
    jwt_secret: String,
    token: String,
    /// `None` once the token is not valid any more.
    identity: watch::Sender<Option<Arc<Identity>>>,
}

impl Account {
    async fn refresh(&self) {
        let identity = match Identity::load(&self.db, &self.jwt_secret, &self.token).await {
            Ok(identity) => Some(Arc::new(identity)),
            Err(AppError::Unauthorized { .. } | AppError::Forbidden { .. }) => None,
            // Nobody can have changed anything while the database is away.
            Err(_) => return,
        };
        self.identity.send_if_modified(|current| {
            let same = match (&*current, &identity) {
                (Some(current), Some(identity)) => current.may_the_same_as(identity),
                (None, None) => true,
                _ => false,
            };
            if !same {
                *current = identity;
            }
            !same
        });
    }
}

/// Ends with the last connection of the token.
async fn keep_current(account: Weak<Account>, interval: Duration) {
    loop {
        sleep(interval).await;
        match account.upgrade() {
            Some(account) => account.refresh().await,
            None => return,
        }
    }
}

/// Counts the messages of a client.
struct Allowance {
    left: u32,
    burst: u32,
    pace: Duration,
    renewed: Instant,
}

impl Allowance {
    fn new(limits: Limits) -> Self {
        Self {
            left: limits.burst,
            burst: limits.burst,
            pace: limits.pace,
            renewed: Instant::now(),
        }
    }

    /// `false` when the client sends too much.
    fn take(&mut self) -> bool {
        let earned = self.renewed.elapsed().div_duration_f64(self.pace) as u32;
        if self.left.saturating_add(earned) >= self.burst {
            self.left = self.burst;
            self.renewed = Instant::now();
        } else {
            self.left += earned;
            self.renewed += self.pace * earned;
        }
        match self.left.checked_sub(1) {
            Some(left) => {
                self.left = left;
                true
            }
            None => false,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Inbound {
    Identify { d: Identify },
    Resume { d: Resume },
    Subscribe { d: Selection },
    Command { id: Value, d: CommandRequest },
    Heartbeat,
}

#[derive(Deserialize)]
struct Identify {
    token: String,
    #[serde(flatten)]
    selection: Selection,
}

#[derive(Deserialize)]
struct Resume {
    token: String,
    session_id: Uuid,
    seq: u64,
    #[serde(flatten)]
    selection: Selection,
}

/// Which events a client wants. `None` stands for all it may receive.
#[derive(Deserialize)]
struct Selection {
    events: Option<Vec<String>>,
    station_ids: Option<HashSet<Uuid>>,
}

#[derive(Deserialize)]
struct CommandRequest {
    command: StationCommand,
    station_id: Uuid,
}

#[derive(Serialize)]
#[serde(tag = "op", content = "d", rename_all = "snake_case")]
enum Outbound<'a> {
    Hello {
        heartbeat_interval_ms: u64,
    },
    Ready {
        session_id: Uuid,
        seq: u64,
        user: UserSummary,
        stations: Vec<StationSummary>,
    },
    Resumed {
        replayed: usize,
    },
    InvalidSession,
    Event(&'a Event),
    HeartbeatAck,
    Subscribed {
        events: Vec<&'static str>,
        station_ids: Option<&'a HashSet<Uuid>>,
    },
}

#[derive(Serialize)]
struct UserSummary {
    id: Uuid,
    username: String,
}

#[derive(Serialize)]
struct StationSummary {
    id: Uuid,
    name: String,
    slug: String,
    is_started: bool,
    /// The payload of `song.changed`.
    now_playing: Option<Value>,
}

/// The answer to a command.
#[derive(Serialize)]
struct CommandResult {
    op: &'static str,
    id: Value,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<CommandError>,
}

#[derive(Serialize)]
struct CommandError {
    code: &'static str,
    message: String,
}

/// A checked [`Selection`].
struct Filter {
    events: Option<Vec<&'static str>>,
    stations: Option<HashSet<Uuid>>,
}

impl Filter {
    fn new(selection: Selection) -> Result<Self, End> {
        let known = |name: String| {
            let found = EventData::TYPES.iter().copied().find(|known| *known == name);
            found.ok_or_else(|| {
                // The reason of a close frame has room for 123 bytes.
                let name: String = name.chars().filter(char::is_ascii).take(60).collect();
                End::Close(MESSAGE_INVALID, format!("unknown event {name}"))
            })
        };
        Ok(Self {
            events: selection.events.map(|events| events.into_iter().map(known).collect()).transpose()?,
            stations: selection.station_ids,
        })
    }

    fn wants_type(&self, event_type: &str) -> bool {
        self.events.as_ref().is_none_or(|events| events.contains(&event_type))
    }

    fn wants_station(&self, station: Uuid) -> bool {
        self.stations.as_ref().is_none_or(|stations| stations.contains(&station))
    }

    fn wants(&self, event: &Event) -> bool {
        self.wants_type(event.data.event_type()) && event.station_id.is_none_or(|station| self.wants_station(station))
    }
}

/// Why a connection is over.
enum End {
    /// Already closed by the client, or broken.
    Gone,
    Close(u16, String),
}

fn close(code: u16, reason: &str) -> End {
    End::Close(code, reason.to_owned())
}

/// A client that identified itself.
struct Session {
    account: Arc<Account>,
    identity: watch::Receiver<Option<Arc<Identity>>>,
    filter: Filter,
    events: broadcast::Receiver<Arc<Event>>,
    _place: Place,
}

impl Session {
    /// Refuses a client whose token has been revoked.
    fn identity(&self) -> Result<Arc<Identity>, End> {
        self.identity.borrow().clone().ok_or_else(|| close(TOKEN_INVALID, "invalid token"))
    }

    /// The account and the stations whose events it receives.
    async fn describe(&self, state: &AppState) -> Result<(UserSummary, Vec<StationSummary>), End> {
        let identity = self.identity()?;
        let db = &state.auth_db;
        let user = find_user_by_id(db, identity.user.id).await.map_err(|_| internal_error())?;
        let user = user.ok_or_else(|| close(TOKEN_INVALID, "invalid token"))?;
        let stations = find_all_stations(db).await.map_err(|_| internal_error())?;
        let streamers = lock(&state.streamers);
        let stations = stations
            .into_iter()
            .filter(|station| self.filter.wants_station(station.id) && identity.sees(station.id))
            .map(|station| StationSummary {
                now_playing: streamers.get(&station.id).and_then(|streamer| streamer.now_playing()).map(|event| {
                    let mut event = serde_json::to_value(&*event).expect("events are valid JSON");
                    event["data"].take()
                }),
                id: station.id,
                name: station.name,
                slug: station.slug,
                is_started: station.is_started,
            })
            .collect();
        let user = UserSummary {
            id: user.id,
            username: user.username,
        };
        Ok((user, stations))
    }
}

/// One task does everything for a client, so a slow one only delays itself.
/// The events it has not taken yet wait in the bounded channel of the bus.
struct Connection {
    socket: WebSocket,
    state: AppState,
    address: Option<IpAddr>,
    limits: Limits,
    last_seen: Instant,
    allowance: Allowance,
}

impl Connection {
    async fn run(mut self, gateway: &Arc<Gateway>) {
        let Err(end) = self.serve(gateway).await;
        let End::Close(code, reason) = end else { return };
        let closing = async {
            let frame = CloseFrame {
                code,
                reason: reason.into(),
            };
            if self.socket.send(Message::Close(Some(frame))).await.is_ok() {
                // Closing with unread data would discard the frame.
                while let Some(Ok(_)) = self.socket.recv().await {}
            }
        };
        let _ = timeout(CLOSE_TIMEOUT, closing).await;
    }

    async fn serve(&mut self, gateway: &Arc<Gateway>) -> Result<Infallible, End> {
        self.send(&Outbound::Hello {
            heartbeat_interval_ms: self.limits.heartbeat.as_millis() as u64,
        })
        .await?;
        let mut session = self.identify(gateway).await?;

        let (commands, waiting) = mpsc::channel(WAITING_COMMANDS);
        let mut results = pin!(stream::unfold(
            (waiting, session.account.clone(), self.state.clone(), self.address),
            |(mut waiting, account, state, address)| async move {
                let (id, request) = waiting.recv().await?;
                let result = execute(&state, &account, address, id, request).await;
                Some((result, (waiting, account, state, address)))
            }
        ));
        loop {
            let silent = sleep_until(self.last_seen + self.limits.heartbeat * 2);
            tokio::select! {
                biased;
                Ok(()) = session.identity.changed() => {
                    session.identity()?;
                }
                message = self.receive() => match message? {
                    Inbound::Heartbeat => self.send(&Outbound::HeartbeatAck).await?,
                    Inbound::Subscribe { d } => {
                        session.filter = Filter::new(d)?;
                        let identity = session.identity()?;
                        let events = EventData::TYPES.iter().copied();
                        self.send(&Outbound::Subscribed {
                            events: events
                                .filter(|event_type| session.filter.wants_type(event_type) && identity.receives_type(event_type))
                                .collect(),
                            station_ids: session.filter.stations.as_ref(),
                        })
                        .await?;
                    }
                    Inbound::Command { id, d } => {
                        if commands.try_send((id, d)).is_err() {
                            return Err(close(OVERLOADED, "too many commands at once"));
                        }
                    }
                    Inbound::Identify { .. } | Inbound::Resume { .. } => return Err(close(MESSAGE_INVALID, "already identified")),
                },
                Some(result) = results.next() => self.send(&result).await?,
                () = silent => return Err(close(NO_HEARTBEAT, "no heartbeat")),
                event = session.events.recv() => match event {
                    Ok(event) => {
                        if session.filter.wants(&event) && session.identity()?.receives(&event) {
                            self.send(&Outbound::Event(&event)).await?;
                        }
                    }
                    Err(RecvError::Lagged(_)) => return Err(close(OVERLOADED, "too slow")),
                    Err(RecvError::Closed) => return Err(close(GOING_AWAY, "the server is stopping")),
                },
            }
        }
    }

    /// Waits until the client has identified itself or resumed.
    async fn identify(&mut self, gateway: &Arc<Gateway>) -> Result<Session, End> {
        let bus = self.state.services.events.clone();
        let mut stopping = pin!(bus.closed());
        let mut deadline = Instant::now() + self.limits.identify;
        loop {
            let message = tokio::select! {
                message = timeout_at(deadline, self.receive()) => message.map_err(|_| close(NOT_IDENTIFIED, "not identified in time"))??,
                () = &mut stopping => return Err(close(GOING_AWAY, "the server is stopping")),
            };
            match message {
                Inbound::Heartbeat => self.send(&Outbound::HeartbeatAck).await?,
                Inbound::Identify { d } => {
                    let filter = Filter::new(d.selection)?;
                    let (account, place) = gateway.admit(&self.state, d.token).await?;
                    // Events from now on may repeat what the answer says, but
                    // none is missing.
                    let (seq, events) = bus.subscribe();
                    let session = Session {
                        identity: account.identity.subscribe(),
                        account,
                        filter,
                        events,
                        _place: place,
                    };
                    let (user, stations) = session.describe(&self.state).await?;
                    self.send(&Outbound::Ready {
                        session_id: bus.epoch(),
                        seq,
                        user,
                        stations,
                    })
                    .await?;
                    return Ok(session);
                }
                Inbound::Resume { d } => {
                    let filter = Filter::new(d.selection)?;
                    let (account, place) = gateway.admit(&self.state, d.token).await?;
                    let Some((mut missed, events)) = bus.resume(d.session_id, d.seq) else {
                        self.send(&Outbound::InvalidSession).await?;
                        deadline = Instant::now() + self.limits.identify;
                        continue;
                    };
                    let session = Session {
                        identity: account.identity.subscribe(),
                        account,
                        filter,
                        events,
                        _place: place,
                    };
                    let identity = session.identity()?;
                    missed.retain(|event| session.filter.wants(event) && identity.receives(event));
                    self.send(&Outbound::Resumed { replayed: missed.len() }).await?;
                    for event in missed {
                        self.send(&Outbound::Event(&event)).await?;
                    }
                    return Ok(session);
                }
                Inbound::Subscribe { .. } | Inbound::Command { .. } => return Err(close(NOT_IDENTIFIED, "identify first")),
            }
        }
    }

    async fn send(&mut self, message: &impl Serialize) -> Result<(), End> {
        let text = serde_json::to_string(message).expect("every message is valid JSON");
        match timeout(self.limits.send, self.socket.send(Message::Text(text.into()))).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(End::Gone),
            Err(_) => Err(close(OVERLOADED, "too slow")),
        }
    }

    /// The next message. Nothing is lost when it is cancelled.
    async fn receive(&mut self) -> Result<Inbound, End> {
        loop {
            let frame = match self.socket.recv().await {
                Some(Ok(Message::Close(_))) | None => return Err(End::Gone),
                Some(Ok(frame)) => frame,
                Some(Err(_)) => return Err(close(MESSAGE_INVALID, "unreadable message")),
            };
            self.last_seen = Instant::now();
            if !self.allowance.take() {
                return Err(close(OVERLOADED, "too many messages"));
            }
            match frame {
                Message::Text(text) if text.len() > self.limits.message_bytes => {
                    return Err(close(MESSAGE_INVALID, "message too large"));
                }
                Message::Text(text) => return serde_json::from_str(&text).map_err(|_| close(MESSAGE_INVALID, "invalid message")),
                Message::Binary(_) => return Err(close(MESSAGE_INVALID, "text frames only")),
                Message::Ping(_) | Message::Pong(_) | Message::Close(_) => {}
            }
        }
    }
}

fn internal_error() -> End {
    close(axum::extract::ws::close_code::ERROR, "server error")
}

async fn execute(state: &AppState, account: &Account, address: Option<IpAddr>, id: Value, request: CommandRequest) -> CommandResult {
    let CommandRequest { command, station_id } = request;
    // A command judges by the permissions of this moment, not by those of up
    // to a second ago: the station may just have been created.
    account.refresh().await;
    let identity = account.identity.borrow().clone();
    let outcome = async {
        let identity = identity.as_ref().ok_or_else(|| AppError::unauthorized("Invalid token".into()))?;
        identity.require_command(command, station_id)?;
        let AppState {
            db,
            streamers,
            lifecycle,
            config,
            ..
        } = state;
        command.run(db, streamers, lifecycle, &config.music_dir, station_id).await
    }
    .await;
    if let Some(identity) = &identity {
        let actor = Actor {
            user_id: identity.user.id,
            token: identity.user.token.clone(),
            address,
        };
        let audit = state.services.logs.audit();
        audit.command(&state.db, &actor, command.name(), station_id, outcome.as_ref().copied());
    }
    CommandResult {
        op: "result",
        id,
        ok: outcome.is_ok(),
        error: outcome.err().map(|error| CommandError {
            code: error.code(),
            message: error.public_message().to_owned(),
        }),
    }
}
