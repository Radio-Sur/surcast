//! Demo libraries are private copies; the assigned station and its runtime are shared.
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes, HttpBody};
use axum::extract::{Path, State};
use axum::http::{Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures::future::{join_all, BoxFuture};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{postgres::PgPoolOptions, Executor, PgConnection, PgPool};
use tokio::sync::{watch, Mutex, RwLock, RwLockReadGuard};
use tokio::time::{error::Elapsed, timeout};
use tower::Service;
use uuid::Uuid;

use crate::api::router::{router_for_state, AppState};
use crate::auth::{middleware::authenticate, models::Role, repository};
use crate::db::{schema_version, MIGRATIONS};
use crate::errors::{generic_code, AppError, DbResult};
use crate::songs::artist_lists;
use crate::songs::artists::ArtistNames;
use crate::stations::repository::lock_all_queues;
use crate::util::transfer_time;

/// The largest body of a request, and the time a client has to send it besides
/// the time its length needs.
const BODY_LIMIT: usize = 2 * 1024 * 1024;
const BODY_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a request may take once it has arrived.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the database connections of a sandbox may take to end.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// The body of a request. A client that does not tell its length gets the time
/// for the largest one.
async fn read_body(body: Body, limit: Duration) -> Result<Result<Bytes, axum::Error>, Elapsed> {
    let length = body.size_hint().upper().and_then(|length| usize::try_from(length).ok());
    let length = length.map_or(BODY_LIMIT, |length| length.min(BODY_LIMIT));
    timeout(limit + transfer_time(length), axum::body::to_bytes(body, BODY_LIMIT)).await
}

type Slot = Arc<RwLock<Option<Arc<Workspace>>>>;

#[derive(Default)]
pub struct Registry {
    slots: Mutex<HashMap<Uuid, Slot>>,
}

impl Registry {
    async fn slot(&self, id: Uuid) -> Slot {
        self.slots.lock().await.entry(id).or_default().clone()
    }

    /// Closes all sandboxes. One that cannot be closed in time is left to the
    /// end of the process.
    pub async fn shutdown(&self) {
        let slots: Vec<_> = self.slots.lock().await.values().cloned().collect();
        let closing = slots.iter().map(|slot| async move {
            if let Some(workspace) = slot.write().await.take() {
                workspace.close().await;
            }
        });
        if timeout(CLOSE_TIMEOUT, join_all(closing)).await.is_err() {
            tracing::warn!("some demo sandboxes are still in use");
        }
    }
}

pub struct Workspace {
    /// Held for reading by everything that uses the sandbox, and only by what
    /// ends as soon as it is `cancelled`.
    gate: RwLock<()>,
    pub generation: Uuid,
    pub station_id: Uuid,
    pub db: PgPool,
    pub music_dir: String,
    cancelled: watch::Sender<bool>,
}

impl Workspace {
    /// Keeps the sandbox in place until the guard is dropped. `None` when it is
    /// closed. Whoever holds the guard has to stop once it has `ended`.
    pub async fn enter(&self) -> Option<RwLockReadGuard<'_, ()>> {
        let operation = self.gate.read().await;
        let is_closed = *self.cancelled.borrow();
        (!is_closed).then_some(operation)
    }

    /// Waits until the sandbox is being closed.
    pub async fn ended(&self) {
        let mut cancelled = self.cancelled.subscribe();
        let _ = cancelled.wait_for(|cancelled| *cancelled).await;
    }

    /// Carries out a request, unless it takes too long or the sandbox is
    /// closed meanwhile.
    async fn run(&self, request: impl Future<Output = Response>, limit: Duration) -> Response {
        let Some(_operation) = self.enter().await else {
            return being_reset();
        };
        tokio::select! {
            () = self.ended() => being_reset(),
            answer = timeout(limit, request) => answer.unwrap_or_else(|_| timed_out(StatusCode::GATEWAY_TIMEOUT)),
        }
    }

    /// Ends the sockets and requests that use the sandbox and waits until they
    /// are gone.
    async fn close(&self) {
        self.cancelled.send_replace(true);
        let _operations = self.gate.write().await;
        if timeout(CLOSE_TIMEOUT, self.db.close()).await.is_err() {
            tracing::warn!(generation = %self.generation, "a demo sandbox still has open database connections");
        }
    }
}

fn being_reset() -> Response {
    AppError::forbidden("Sandbox is being reset; refresh the page".into())
        .with_code("DEMO_RESET")
        .into_response()
}

fn timed_out(status: StatusCode) -> Response {
    let (code, category) = generic_code(status);
    (
        status,
        Json(json!({"error": "The request took too long", "code": code, "category": category})),
    )
        .into_response()
}

fn schema(generation: Uuid) -> String {
    format!("demo_{}", generation.simple())
}

fn music_dir(state: &AppState, user: Uuid) -> String {
    // Sibling, NOT a child of MUSIC_DIR: production's recursive scanner must
    // never discover sandbox copies.
    format!("{}.sandboxes/{user}", state.config.music_dir.trim_end_matches('/'))
}

pub fn unavailable() -> AppError {
    AppError::forbidden("This feature is unavailable in demo mode".into()).with_code("DEMO_RESTRICTED")
}

pub async fn ready(db: &PgPool, user: Uuid) -> Result<bool, AppError> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM demo_sandboxes d JOIN stations s ON s.id=(d.seed->>'station_id')::uuid WHERE user_id=$1 AND ready)",
    )
    .bind(user)
    .fetch_one(db)
    .await
    .db_error("check demo readiness")
}

async fn open_pool(state: &AppState, generation: Uuid) -> Result<PgPool, AppError> {
    let options = state
        .auth_db
        .connect_options()
        .as_ref()
        .clone()
        .options([("search_path", format!("{},pg_catalog", schema(generation)))]);
    PgPoolOptions::new()
        .max_connections(3)
        .connect_with(options)
        .await
        .db_error("open sandbox database")
}

#[derive(sqlx::FromRow)]
struct StoredSandbox {
    generation: Uuid,
    library_id: Option<String>,
    station_id: Uuid,
    outdated: bool,
}

async fn stored_sandbox(db: &PgPool, user: Uuid) -> Result<StoredSandbox, AppError> {
    sqlx::query_as(
        "SELECT generation, seed->>'library_id' AS library_id, (seed->>'station_id')::uuid AS station_id,
                COALESCE((seed->>'schema_version')::bigint, 0) < $2 AS outdated
         FROM demo_sandboxes WHERE user_id=$1 AND ready AND seed ? 'station_id'",
    )
    .bind(user)
    .bind(schema_version())
    .fetch_optional(db)
    .await
    .db_error("load sandbox")?
    .ok_or_else(|| AppError::forbidden("Demo sandbox is not yet configured".into()).with_code("DEMO_NOT_READY"))
}

/// Sandbox schemas are never migrated. One made for an older version is built
/// again from its seed.
async fn rebuild_outdated(state: &AppState, user: Uuid) -> Result<(), AppError> {
    let slot = state.demos.slot(user).await;
    let mut guard = slot.write().await;
    // Another request may have done it while this one waited.
    if !stored_sandbox(&state.auth_db, user).await?.outdated {
        return Ok(());
    }
    let seed: Value = sqlx::query_scalar("SELECT seed FROM demo_sandboxes WHERE user_id=$1")
        .bind(user)
        .fetch_one(&state.auth_db)
        .await
        .db_error("load sandbox seed")?;
    copy_missing_audio(state, user, &seed).await;
    install_locked(state, user, seed, &mut guard).await
}

/// Backups contain the seed but not the copied files. What the library still
/// has under the same name is copied again.
async fn copy_missing_audio(state: &AppState, user: Uuid, seed: &Value) {
    let (Some(library), Some(songs)) = (seed["library_id"].as_str(), seed["songs"].as_array()) else {
        return;
    };
    let directory = format!("{}/{library}", music_dir(state, user));
    for relative in songs.iter().filter_map(|song| song["file_path"].as_str()) {
        let (Ok(source), Ok(target)) = (
            crate::songs::files::resolve_library_path(&state.config.music_dir, relative),
            crate::songs::files::resolve_library_path(&directory, relative),
        ) else {
            continue;
        };
        if target.exists() || !source.exists() {
            continue;
        }
        let copied = async {
            if let Some(parent) = target.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::copy(&source, &target).await
        };
        if let Err(error) = copied.await {
            tracing::warn!(%user, relative, %error, "could not copy demo audio again");
        }
    }
}

pub async fn workspace(state: &AppState, user: Uuid) -> Result<Arc<Workspace>, AppError> {
    let slot = state.demos.slot(user).await;
    let mut guard = slot.write().await;
    let mut stored = stored_sandbox(&state.auth_db, user).await?;
    if stored.outdated {
        drop(guard);
        // Detached, so that a closed connection cannot interrupt it.
        let owned = state.clone();
        tokio::spawn(async move { rebuild_outdated(&owned, user).await })
            .await
            .map_err(|_| AppError::internal("Sandbox rebuild task failed".into()))??;
        guard = slot.write().await;
        stored = stored_sandbox(&state.auth_db, user).await?;
    }
    let StoredSandbox {
        generation,
        library_id,
        station_id,
        ..
    } = stored;
    if let Some(current) = guard.as_ref().filter(|w| w.generation == generation) {
        return Ok(current.clone());
    }
    let db = open_pool(state, generation).await?;
    let mut library_dir = std::path::PathBuf::from(music_dir(state, user));
    if let Some(library_id) = library_id {
        let library_id: Uuid = library_id
            .parse()
            .map_err(|_| AppError::internal("Invalid sandbox library identifier".into()))?;
        library_dir.push(library_id.to_string());
    }
    let (cancelled, _) = watch::channel(false);
    let result = Arc::new(Workspace {
        gate: RwLock::new(()),
        generation,
        station_id,
        db,
        music_dir: library_dir.to_string_lossy().into_owned(),
        cancelled,
    });
    *guard = Some(result.clone());
    Ok(result)
}

pub fn scoped(state: &AppState, user: Uuid, workspace: &Workspace) -> AppState {
    let mut state = state.clone();
    state.db = workspace.db.clone();
    state.config.music_dir = workspace.music_dir.clone();
    state.sandbox = Some(user);
    state
}

fn allowed(method: &str, path: &str) -> bool {
    let parts: Vec<_> = path.trim_start_matches('/').split('/').collect();
    match parts.as_slice() {
        ["api", "auth", "me"] => method == "GET",
        ["api", "songs"] | ["api", "songs", "search" | "artists"] => method == "GET",
        ["api", "songs", "count"] => method == "POST",
        ["api", "songs", _, "file" | "cover" | "details"] | ["api", "songs", _] => method == "GET",
        ["api", "files"] | ["api", "files", "folders"] => method == "GET",
        ["api", "listeners", "overview"] => method == "GET",
        ["api", "admin", "icecast"] => method == "GET",
        ["api", "stations"] => method == "GET",
        ["api", "stations", _] => matches!(method, "GET" | "PUT"),
        ["api", "stations", _, "songs" | "playlist" | "mounts"] => method == "GET",
        ["api", "stations", _, "stream", "status"] => method == "GET",
        ["api", "stations", _, "stream", "play" | "pause" | "stop" | "skip" | "restart"] => method == "POST",
        ["api", "stations", _, "listeners", "live" | "history"] => method == "GET",
        ["api", "stations", _, "auto-fill", ..]
        | ["api", "stations", _, "schedules", ..]
        | ["api", "stations", _, "schedule-events", ..] => true,
        ["api", "stations", _, "queue", ..] => true,
        ["api", "playlists", ..] => true,
        _ => false,
    }
}

pub async fn dispatch(State(state): State<AppState>, mut req: Request<Body>, next: Next) -> Response {
    let path = req.uri().path().to_owned();
    // WebSockets authenticate their first frame and select their own scope.
    if !path.starts_with("/api/")
        || matches!(
            path.as_str(),
            "/api/ws"
                | "/api/config"
                | "/api/health"
                | "/api/auth/login"
                | "/api/auth/login/two-factor"
                | "/api/auth/refresh"
                | "/api/auth/sign-out"
        )
    {
        return next.run(req).await;
    }
    let token = req
        .headers()
        .get("Authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "));
    let Some(token) = token else {
        return next.run(req).await;
    };
    // Whatever is wrong with the token, `auth_middleware` refuses it on every
    // route that needs one.
    let user = match authenticate(&state.auth_db, token, &state.config.jwt_secret).await {
        Ok(user) if user.role == Role::Demo => user,
        _ => return next.run(req).await,
    };
    if !allowed(req.method().as_str(), &path) {
        return unavailable().into_response();
    }
    // Many visitors share the account, so one who sends slowly must not hold
    // the sandbox yet.
    let body = std::mem::replace(req.body_mut(), Body::empty());
    let body = match read_body(body, BODY_TIMEOUT).await {
        Ok(Ok(body)) => body,
        Ok(Err(_)) => return AppError::bad_request("Request body is too large".into()).into_response(),
        Err(_) => return timed_out(StatusCode::REQUEST_TIMEOUT),
    };
    *req.body_mut() = Body::from(body.clone());
    let workspace = match workspace(&state, user.id).await {
        Ok(workspace) => workspace,
        Err(error) => return error.into_response(),
    };
    let request = async {
        // /me is always read from the authoritative user table, not the seed.
        if path == "/api/auth/me" {
            return next.run(req).await;
        }
        if let Err(error) = check_shared_access(&state, user.id, &workspace, &mut req, &body).await {
            return error.into_response();
        }
        let shared = path.starts_with("/api/stations/") || path.starts_with("/api/playlists");
        let mut target = if shared {
            state.clone()
        } else {
            scoped(&state, user.id, &workspace)
        };
        target.sandbox = Some(user.id);
        let mut router = router_for_state(target);
        // The root router already extracted URL parameters. Do not accumulate
        // them a second time when routing the request into the sandbox.
        req.extensions_mut().clear();
        req.extensions_mut().insert(workspace.clone());
        match Box::pin(router.call(req)).await {
            Ok(response) => response,
            Err(never) => match never {},
        }
    };
    workspace.run(request, REQUEST_TIMEOUT).await
}

// Station handlers use the real database/runtime, but a demo may reach only
// its assigned station and its own playlist copies, including nested IDs.
async fn check_shared_access(
    state: &AppState,
    user: Uuid,
    workspace: &Workspace,
    req: &mut Request<Body>,
    bytes: &[u8],
) -> Result<(), AppError> {
    let path = req.uri().path().to_owned();
    let parts: Vec<_> = path.trim_start_matches('/').split('/').collect();
    match parts.as_slice() {
        ["api", "stations", station, rest @ ..] => {
            let id = crate::stations::handlers::resolve_station_id(&state.auth_db, station).await?;
            if id != workspace.station_id {
                return Err(AppError::not_found("Station not found".into()));
            }
            let child = match rest {
                ["schedules", id] => Some(("station_schedules", id)),
                ["schedule-events", id] => Some(("station_schedule_events", id)),
                ["auto-fill", "playlists", id] => Some(("station_auto_fill_playlists", id)),
                _ => None,
            };
            if let Some((table, id)) = child {
                let id: Uuid = id.parse().map_err(|_| AppError::not_found("Station item not found".into()))?;
                let exists: bool = sqlx::query_scalar(&format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE id=$1 AND station_id=$2)"))
                    .bind(id)
                    .bind(workspace.station_id)
                    .fetch_one(&state.auth_db)
                    .await
                    .db_error("check station item access")?;
                if !exists {
                    return Err(AppError::not_found("Station item not found".into()));
                }
            }
        }
        ["api", "playlists", playlist, rest @ ..] => {
            let id = crate::playlists::repository::resolve_playlist_id(&workspace.db, playlist).await?;
            let owned: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM playlists WHERE id=$1 AND created_by=$2)")
                .bind(id)
                .bind(user)
                .fetch_one(&state.auth_db)
                .await
                .db_error("check demo playlist access")?;
            if !owned {
                return Err(AppError::not_found("Playlist not found".into()));
            }
            if let ["add-to-queue", station] = rest {
                let station = crate::stations::handlers::resolve_station_id(&state.auth_db, station).await?;
                if station != workspace.station_id {
                    return Err(AppError::not_found("Station not found".into()));
                }
            }
            // Slugs can be identical on private copies; route by the checked ID.
            *req.uri_mut() = req
                .uri()
                .to_string()
                .replacen(&format!("/api/playlists/{playlist}"), &format!("/api/playlists/{id}"), 1)
                .parse()
                .map_err(|_| AppError::bad_request("Invalid playlist URL".into()))?;
        }
        _ => return Ok(()),
    }
    if matches!(req.method().as_str(), "GET" | "HEAD" | "DELETE") {
        return Ok(());
    }
    if !bytes.is_empty() {
        let body: Value = serde_json::from_slice(bytes).map_err(|_| AppError::bad_request("Invalid JSON request".into()))?;
        for field in ["playlist_id", "source_playlist_id"] {
            if let Some(value) = body.get(field).filter(|v| !v.is_null()) {
                let id: Uuid = serde_json::from_value(value.clone()).map_err(|_| AppError::bad_request("Invalid playlist ID".into()))?;
                let owned: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM playlists WHERE id=$1 AND created_by=$2)")
                    .bind(id)
                    .bind(user)
                    .fetch_one(&state.auth_db)
                    .await
                    .db_error("check demo playlist reference")?;
                if !owned {
                    return Err(AppError::not_found("Playlist not found".into()));
                }
            }
        }
        if let Some(ids) = body.get("queue_item_ids") {
            let ids: Vec<Uuid> = serde_json::from_value(ids.clone()).map_err(|_| AppError::bad_request("Invalid queue IDs".into()))?;
            let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM station_queue WHERE station_id=$1 AND id=ANY($2)")
                .bind(workspace.station_id)
                .bind(&ids)
                .fetch_one(&state.auth_db)
                .await
                .db_error("check demo queue access")?;
            if count as usize != ids.iter().collect::<HashSet<_>>().len() {
                return Err(AppError::not_found("Queue item not found".into()));
            }
        }
        if let Some(ids) = body.get("song_ids") {
            let ids: Vec<Uuid> = serde_json::from_value(ids.clone()).map_err(|_| AppError::bad_request("Invalid song IDs".into()))?;
            check_songs(workspace, &ids).await?;
        }
        if let Some(id) = body.get("song_id") {
            let id: Uuid = serde_json::from_value(id.clone()).map_err(|_| AppError::bad_request("Invalid song ID".into()))?;
            check_songs(workspace, &[id]).await?;
        }
    }
    Ok(())
}

async fn check_songs(workspace: &Workspace, ids: &[Uuid]) -> Result<(), AppError> {
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM songs WHERE id=ANY($1)")
        .bind(ids)
        .fetch_one(&workspace.db)
        .await
        .db_error("check demo song access")?;
    if count as usize != ids.iter().collect::<HashSet<_>>().len() {
        return Err(AppError::bad_request("Song is not in the demo library".into()));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Configure {
    pub station_id: Uuid,
    #[serde(default)]
    pub playlist_ids: Vec<Uuid>,
}

pub async fn status(State(state): State<AppState>, Path(user): Path<Uuid>) -> Result<Json<Value>, AppError> {
    ensure_demo(&state.auth_db, user).await?;
    let row: Option<(bool, Value)> = sqlx::query_as("SELECT ready, seed FROM demo_sandboxes WHERE user_id=$1")
        .bind(user)
        .fetch_optional(&state.auth_db)
        .await
        .db_error("sandbox status")?;
    Ok(Json(match row {
        Some((is_ready, seed)) => {
            json!({"ready":is_ready && ready(&state.auth_db, user).await?, "songs":seed["songs"].as_array().map(Vec::len).unwrap_or(0), "station":seed["station_name"], "playlists":seed["playlists"].as_array().map(Vec::len).unwrap_or(0)})
        }
        None => json!({"ready":false}),
    }))
}

async fn ensure_demo(db: &PgPool, user: Uuid) -> Result<(), AppError> {
    let user = repository::find_user_by_id(db, user)
        .await?
        .ok_or_else(|| AppError::not_found("User not found".into()))?;
    if user.role != Role::Demo {
        return Err(AppError::bad_request("Sandbox requires a demo account".into()));
    }
    Ok(())
}

async fn rows(db: &PgPool, query: &str, ids: &[Uuid]) -> Result<Vec<Value>, AppError> {
    sqlx::query_scalar(query)
        .bind(ids)
        .fetch_all(db)
        .await
        .db_error("read sandbox seed")
}

fn remap(value: &mut Value, field: &str, map: &HashMap<Uuid, Uuid>) {
    if let Some(id) = value[field].as_str().and_then(|v| v.parse::<Uuid>().ok()) {
        value[field] = map.get(&id).map(|id| json!(id)).unwrap_or(Value::Null);
    }
}

#[axum::debug_handler]
pub async fn configure(
    State(state): State<AppState>,
    Path(user): Path<Uuid>,
    Json(config): Json<Configure>,
) -> Result<Json<Value>, AppError> {
    tokio::spawn(async move { configure_inner(state, user, config).await })
        .await
        .map_err(|_| AppError::internal("Sandbox preparation task failed".into()))?
}

async fn configure_inner(state: AppState, user: Uuid, config: Configure) -> Result<Json<Value>, AppError> {
    ensure_demo(&state.auth_db, user).await?;
    if config.playlist_ids.len() > 100 {
        return Err(AppError::bad_request("Select at most 100 playlists".into()));
    }
    let db = &state.auth_db;
    let stations = rows(db, "SELECT to_jsonb(t) FROM stations t WHERE id=ANY($1)", &[config.station_id]).await?;
    if stations.is_empty() {
        return Err(AppError::not_found("Source station not found".into()));
    }
    let mut playlists = rows(db, "SELECT to_jsonb(t) FROM playlists t WHERE id=ANY($1)", &config.playlist_ids).await?;
    if playlists.len() != config.playlist_ids.iter().collect::<HashSet<_>>().len() {
        return Err(AppError::not_found("Source playlist not found".into()));
    }
    let library = rows(
        db,
        "SELECT to_jsonb(t) FROM station_songs t WHERE station_id=ANY($1) ORDER BY position",
        &[config.station_id],
    )
    .await?;
    let queue = rows(
        db,
        "SELECT to_jsonb(t) FROM station_queue t WHERE station_id=ANY($1) ORDER BY position",
        &[config.station_id],
    )
    .await?;
    let mut playlist_songs = rows(
        db,
        "SELECT to_jsonb(t) FROM playlist_songs t WHERE playlist_id=ANY($1) ORDER BY position",
        &config.playlist_ids,
    )
    .await?;
    let ids: HashSet<Uuid> = library
        .iter()
        .chain(queue.iter())
        .chain(playlist_songs.iter())
        .filter_map(|r| r["song_id"].as_str()?.parse().ok())
        .collect();
    let mut songs = rows(
        db,
        "SELECT to_jsonb(t) FROM songs t WHERE id=ANY($1) AND missing_since IS NULL",
        &ids.iter().copied().collect::<Vec<_>>(),
    )
    .await?;
    if songs.len() != ids.len() {
        return Err(AppError::bad_request("Some source songs are missing".into()));
    }
    let playlist_map: HashMap<Uuid, Uuid> = config.playlist_ids.iter().map(|id| (*id, Uuid::new_v4())).collect();
    // Each prepared seed gets immutable audio storage. Normal relative paths
    // are preserved without overwriting the active sandbox during provisioning.
    let library_id = Uuid::new_v4();
    let directory = std::path::PathBuf::from(music_dir(&state, user)).join(library_id.to_string());
    tokio::fs::create_dir_all(&directory)
        .await
        .map_err(|e| AppError::internal(format!("Create sandbox library: {e}")))?;
    let copied: Result<(), AppError> = async {
        let source_root = tokio::fs::canonicalize(&state.config.music_dir)
            .await
            .map_err(|e| AppError::bad_request(format!("Music directory unavailable: {e}")))?;
        for song in &mut songs {
            let original_path = song["file_path"].as_str().unwrap_or_default();
            let source = crate::songs::handlers::resolve_audio_path(&state.config.music_dir, original_path);
            let source = tokio::fs::canonicalize(source)
                .await
                .map_err(|e| AppError::bad_request(format!("Source file unavailable: {e}")))?;
            if !source.starts_with(&source_root) {
                return Err(AppError::bad_request("Source file is outside the music library".into()));
            }
            let relative = if std::path::Path::new(original_path).is_absolute() {
                source
                    .strip_prefix(&source_root)
                    .map_err(|_| AppError::bad_request("Source file is outside the music library".into()))?
                    .to_string_lossy()
                    .into_owned()
            } else {
                crate::songs::files::validate_relative_path(original_path)?
            };
            let destination = crate::songs::files::resolve_library_path(&directory.to_string_lossy(), &relative)?;
            if let Some(parent) = destination.parent() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|e| AppError::internal(format!("Create sandbox audio folder: {e}")))?;
            }
            tokio::fs::copy(&source, &destination)
                .await
                .map_err(|e| AppError::internal(format!("Copy sandbox audio: {e}")))?;
            song["file_path"] = json!(relative);
            song["uploaded_by"] = json!(user);
        }
        Ok(())
    }
    .await;
    if let Err(error) = copied {
        if let Err(cleanup) = tokio::fs::remove_dir_all(&directory).await {
            tracing::warn!(%cleanup, ?directory, "could not remove failed demo audio copy");
        }
        return Err(error);
    }
    for playlist in &mut playlists {
        remap(playlist, "id", &playlist_map);
        playlist["created_by"] = json!(user);
    }
    for row in &mut playlist_songs {
        row["id"] = json!(Uuid::new_v4());
        remap(row, "playlist_id", &playlist_map);
    }
    if playlists.is_empty() {
        let playlist = Uuid::new_v4();
        let now = chrono::Utc::now();
        playlists.push(json!({"id":playlist,"name":"Demo","description":"Demo sandbox library","slug":"demo","created_by":user,"created_at":now,"updated_at":now}));
        playlist_songs = songs.iter().enumerate().map(|(position, row)| json!({"id":Uuid::new_v4(),"playlist_id":playlist,"song_id":row["id"],"position":position,"created_at":now})).collect();
    }
    let mut owner: Value = sqlx::query_scalar("SELECT to_jsonb(t) FROM users t WHERE id=$1")
        .bind(user)
        .fetch_one(db)
        .await
        .db_error("read demo owner")?;
    // The local user row exists only for foreign keys. Authentication always
    // uses auth_db, so neither the seed nor the sandbox needs a password hash.
    owner["password_hash"] = json!("!sandbox-no-login");
    let seed = json!({"station_id":config.station_id,"station_name":stations[0]["name"],"library_id":library_id,"users":[owner],"songs":songs,"playlists":playlists,"playlist_songs":playlist_songs});
    if let Err(error) = install(&state, user, seed).await {
        // A post-commit retirement error must not remove the newly published audio.
        let active: Result<Option<String>, _> = sqlx::query_scalar("SELECT seed->>'library_id' FROM demo_sandboxes WHERE user_id=$1")
            .bind(user)
            .fetch_optional(&state.auth_db)
            .await;
        if matches!(active, Ok(ref id) if id.as_deref() != Some(&library_id.to_string())) {
            if let Err(cleanup) = tokio::fs::remove_dir_all(&directory).await {
                tracing::warn!(%cleanup, ?directory, "could not remove unpublished demo audio");
            }
        }
        return Err(error);
    }
    status(State(state), Path(user)).await
}

#[axum::debug_handler]
pub async fn reset(State(state): State<AppState>, Path(user): Path<Uuid>) -> Result<Json<Value>, AppError> {
    ensure_demo(&state.auth_db, user).await?;
    let seed: Value = sqlx::query_scalar("SELECT seed FROM demo_sandboxes WHERE user_id=$1 AND ready")
        .bind(user)
        .fetch_optional(&state.auth_db)
        .await
        .db_error("load sandbox seed")?
        .ok_or_else(|| AppError::bad_request("Configure the sandbox first".into()))?;
    if seed.get("station_id").is_none() {
        return Err(AppError::bad_request("Prepare the sandbox again to assign a shared station".into()));
    }
    let owned = state.clone();
    tokio::spawn(async move { install(&owned, user, seed).await })
        .await
        .map_err(|_| AppError::internal("Sandbox reset task failed".into()))??;
    status(State(state), Path(user)).await
}

/// Lets `keep` take the place of the songs in `remove` in every sandbox and its
/// seed: a reset puts the playlists of the seed back, which name songs of the
/// real library.
pub(crate) async fn merge_songs(conn: &mut PgConnection, keep: Uuid, remove: &[Uuid]) -> Result<(), AppError> {
    let sandboxes: Vec<(Uuid, Uuid, Value)> = sqlx::query_as(
        "SELECT user_id, generation, seed FROM demo_sandboxes
         WHERE EXISTS (SELECT 1 FROM unnest($1::uuid[]) AS song(id) WHERE strpos(seed::text, song.id::text) > 0)
         FOR UPDATE",
    )
    .bind(remove)
    .fetch_all(&mut *conn)
    .await
    .db_error("find sandboxes with merged songs")?;
    for (user, generation, mut seed) in sandboxes {
        merge_in_seed(&mut seed, keep, remove);
        sqlx::query("UPDATE demo_sandboxes SET seed = $2 WHERE user_id = $1")
            .bind(user)
            .bind(seed)
            .execute(&mut *conn)
            .await
            .db_error("merge songs of a sandbox seed")?;
        let songs = format!("{}.songs", schema(generation));
        let exists: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(&songs)
            .fetch_one(&mut *conn)
            .await
            .db_error("find the songs of a sandbox")?;
        if !exists {
            continue;
        }
        // The sandbox goes on with the copy of the file it has.
        sqlx::query(&format!(
            "UPDATE {songs} SET id = $1 WHERE id = (SELECT id FROM {songs} WHERE id = ANY($2) ORDER BY id LIMIT 1)
             AND NOT EXISTS (SELECT 1 FROM {songs} WHERE id = $1)"
        ))
        .bind(keep)
        .bind(remove)
        .execute(&mut *conn)
        .await
        .db_error("merge songs of a sandbox")?;
        sqlx::query(&format!("DELETE FROM {songs} WHERE id = ANY($1)"))
            .bind(remove)
            .execute(&mut *conn)
            .await
            .db_error("remove merged songs of a sandbox")?;
    }
    Ok(())
}

/// Splits the credits in the sandboxes again after the names that are never
/// split have changed. Must be the last thing a transaction does in the real
/// library: it leaves another search path.
pub(crate) async fn split_artists_again(conn: &mut PgConnection, names: &ArtistNames) -> Result<(), AppError> {
    // Others are built again before they are used.
    let current: Vec<Uuid> = sqlx::query_scalar(
        "SELECT generation FROM demo_sandboxes WHERE ready AND (seed->>'schema_version')::bigint = $1 ORDER BY user_id FOR SHARE",
    )
    .bind(schema_version())
    .fetch_all(&mut *conn)
    .await
    .db_error("find sandboxes to split artists in")?;
    for generation in current {
        let schema = schema(generation);
        let exists: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(format!("{schema}.songs"))
            .fetch_one(&mut *conn)
            .await
            .db_error("find the songs of a sandbox")?;
        if !exists {
            continue;
        }
        sqlx::query(&format!("SET LOCAL search_path TO {schema}, public"))
            .execute(&mut *conn)
            .await
            .db_error("enter a sandbox")?;
        artist_lists::split_again(conn, names).await?;
    }
    Ok(())
}

fn merge_in_seed(seed: &mut Value, keep: Uuid, remove: &[Uuid]) {
    let keep = json!(keep);
    let remove: Vec<Value> = remove.iter().map(|id| json!(id)).collect();
    if let Some(songs) = seed.get_mut("songs").and_then(Value::as_array_mut) {
        let mut is_there = songs.iter().any(|song| song["id"] == keep);
        songs.retain_mut(|song| {
            if !remove.contains(&song["id"]) {
                return true;
            }
            song["id"] = keep.clone();
            !std::mem::replace(&mut is_there, true)
        });
    }
    // They are in the order of their positions, so the first place wins.
    if let Some(rows) = seed.get_mut("playlist_songs").and_then(Value::as_array_mut) {
        let mut playlists = HashSet::new();
        rows.retain_mut(|row| {
            if remove.contains(&row["song_id"]) {
                row["song_id"] = keep.clone();
            }
            row["song_id"] != keep || playlists.insert(row["playlist_id"].to_string())
        });
    }
}

/// What becomes of an account whose sandbox is retired.
pub enum Fate {
    Changed(repository::UserChanges),
    Deleted,
}

/// Changes or deletes the account together with its sandbox, if it has one:
/// when either is refused, both stay. Revokes demo sockets and files, without
/// stopping the shared station.
pub async fn retire(state: &AppState, user: Uuid, fate: Fate) -> Result<(), AppError> {
    let state = state.clone();
    // Detached, so that a closed connection cannot leave a part of the sandbox.
    tokio::spawn(async move { retire_with_account(&state, user, fate).await })
        .await
        .map_err(|_| AppError::internal("Sandbox retirement task failed".into()))?
}

async fn retire_with_account(state: &AppState, user: Uuid, fate: Fate) -> Result<(), AppError> {
    let slot = state.demos.slot(user).await;
    let mut guard = slot.write().await;
    // Should the rest fail, the sandbox is opened again on its next use.
    if let Some(workspace) = guard.take() {
        workspace.close().await;
    }
    let mut tx = state.auth_db.begin().await.db_error("begin retiring sandbox")?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM demo_sandboxes WHERE user_id=$1)")
        .bind(user)
        .fetch_one(&mut *tx)
        .await
        .db_error("find sandbox to retire")?;
    let mut retired: Option<Uuid> = None;
    if exists {
        lock_all_queues(&mut tx).await?;
        retired = sqlx::query_scalar("DELETE FROM demo_sandboxes WHERE user_id=$1 RETURNING generation")
            .bind(user)
            .fetch_optional(&mut *tx)
            .await
            .db_error("retire sandbox")?;
        sqlx::query("DELETE FROM public.playlists WHERE created_by=$1")
            .bind(user)
            .execute(&mut *tx)
            .await
            .db_error("remove demo playlists")?;
    }
    match fate {
        Fate::Changed(changes) => repository::update_user_in(&mut tx, user, &changes).await?,
        Fate::Deleted => {
            if repository::delete_user_in(&mut tx, user).await? == 0 {
                return Err(repository::user_not_found());
            }
        }
    }
    tx.commit().await.db_error("commit retiring sandbox")?;
    if let Some(generation) = retired {
        // The account is settled, so this is no failure of the request.
        let dropped = sqlx::query(&format!("DROP SCHEMA IF EXISTS {} CASCADE", schema(generation)))
            .execute(&state.auth_db)
            .await;
        if let Err(error) = dropped {
            tracing::error!(%user, %generation, %error, "the schema of a retired sandbox stays");
        }
        let directory = std::path::PathBuf::from(music_dir(state, user));
        // This path is derived solely from the configured sandbox root and a
        // typed UUID, never from a request-supplied path or a source filename.
        match tokio::fs::remove_dir_all(directory).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => tracing::warn!(%user, %error, "could not remove retired sandbox audio"),
        }
    }
    Ok(())
}

/// Inserts rows of a seed. Columns the seed does not know, because an older
/// version made it, get their defaults; columns that no longer exist are
/// skipped. All rows of one table have the same keys.
async fn insert_seed_rows(conn: &mut PgConnection, table: &str, rows: &Value, conflict: &str) -> Result<(), AppError> {
    let columns: Option<String> = sqlx::query_scalar(
        "SELECT string_agg(quote_ident(attname), ',' ORDER BY attnum) FROM pg_attribute
         WHERE attrelid = $1::text::regclass AND attnum > 0 AND NOT attisdropped AND $2::jsonb->0 ? attname::text",
    )
    .bind(table)
    .bind(rows)
    .fetch_one(&mut *conn)
    .await
    .db_error("read sandbox columns")?;
    let Some(columns) = columns else {
        return Ok(());
    };
    sqlx::query(&format!(
        "INSERT INTO {table} ({columns}) SELECT {columns} FROM jsonb_populate_recordset(NULL::{table}, $1) {conflict}"
    ))
    .bind(rows)
    .execute(conn)
    .await
    .db_error("populate sandbox")?;
    Ok(())
}

async fn install(state: &AppState, user: Uuid, seed: Value) -> Result<(), AppError> {
    let slot = state.demos.slot(user).await;
    let mut guard = slot.write().await;
    install_locked(state, user, seed, &mut guard).await
}

fn install_locked<'a>(
    state: &'a AppState,
    user: Uuid,
    mut seed: Value,
    guard: &'a mut Option<Arc<Workspace>>,
) -> BoxFuture<'a, Result<(), AppError>> {
    Box::pin(async move {
        seed["schema_version"] = json!(schema_version());
        let library = format!("{}/{}", music_dir(state, user), seed["library_id"].as_str().unwrap_or_default());
        artist_lists::read_copies(&library, &mut seed["songs"]).await?;
        let generation = Uuid::new_v4();
        let schema = schema(generation);
        // Before the transaction, which would wait for the rows of requests
        // that are still running. Should it fail, the sandbox is opened again
        // on its next use.
        if let Some(previous) = guard.take() {
            previous.close().await;
        }
        let mut tx = state.auth_db.begin().await.db_error("begin sandbox provisioning")?;
        // The per-user DB lock also serializes provisioning across server processes.
        let role: Option<Role> = sqlx::query_scalar("SELECT role FROM users WHERE id=$1 FOR UPDATE")
            .bind(user)
            .fetch_optional(&mut *tx)
            .await
            .db_error("lock sandbox owner")?;
        if role != Some(Role::Demo) {
            return Err(AppError::bad_request("Sandbox requires a demo account".into()));
        }
        let station: Uuid = serde_json::from_value(seed["station_id"].clone())
            .map_err(|_| AppError::bad_request("Prepare the sandbox again to assign a shared station".into()))?;
        let retired: Option<(Uuid, Value)> = sqlx::query_as("SELECT generation, seed FROM public.demo_sandboxes WHERE user_id=$1")
            .bind(user)
            .fetch_optional(&mut *tx)
            .await
            .db_error("read previous sandbox generation")?;
        (&mut *tx)
            .execute(format!("CREATE SCHEMA {schema}; SET LOCAL search_path TO {schema}, public").as_str())
            .await
            .db_error("create sandbox schema")?;
        for migration in MIGRATIONS.iter() {
            (&mut *tx).execute(&*migration.sql).await.db_error("initialize sandbox schema")?;
        }
        for table in ["users", "songs"] {
            insert_seed_rows(&mut tx, &format!("{schema}.{table}"), &seed[table], "").await?;
        }
        // Read-only catalog requests see only the assigned real station.
        (&mut *tx).execute(format!(
            "DROP TABLE {schema}.station_songs, {schema}.station_mounts, {schema}.listener_stats, {schema}.playlist_songs, {schema}.artist_names, {schema}.station_master_me CASCADE;
             DROP TABLE {schema}.stations, {schema}.playlists CASCADE;
             CREATE VIEW {schema}.stations AS SELECT * FROM public.stations WHERE id='{station}';
             CREATE VIEW {schema}.station_songs AS SELECT * FROM public.station_songs WHERE station_id='{station}';
             CREATE VIEW {schema}.station_mounts AS SELECT * FROM public.station_mounts WHERE station_id='{station}';
             CREATE VIEW {schema}.station_master_me AS SELECT * FROM public.station_master_me WHERE station_id='{station}';
             CREATE VIEW {schema}.listener_stats AS SELECT * FROM public.listener_stats WHERE station_id='{station}';
             CREATE VIEW {schema}.artist_names AS SELECT * FROM public.artist_names;
             CREATE VIEW {schema}.playlists AS SELECT * FROM public.playlists WHERE created_by='{user}';
             CREATE VIEW {schema}.playlist_songs AS SELECT ps.* FROM public.playlist_songs ps JOIN {schema}.playlists p ON p.id=ps.playlist_id;"
        ).as_str()).await.db_error("scope demo catalog")?;
        // Lists in old seeds may be missing or made with other names.
        artist_lists::split_copies(&mut tx).await?;
        sqlx::query(&format!("DELETE FROM {schema}.icecast_settings"))
            .execute(&mut *tx)
            .await
            .db_error("prepare sandbox output")?;
        sqlx::query(&format!(
            "INSERT INTO {schema}.icecast_settings SELECT * FROM public.icecast_settings"
        ))
        .execute(&mut *tx)
        .await
        .db_error("configure sandbox output")?;
        // Last, because running stations wait for these locks.
        lock_all_queues(&mut tx).await?;
        let exists: Option<Uuid> = sqlx::query_scalar("SELECT id FROM public.stations WHERE id=$1 FOR KEY SHARE")
            .bind(station)
            .fetch_optional(&mut *tx)
            .await
            .db_error("lock shared demo station")?;
        if exists.is_none() {
            return Err(AppError::not_found("Source station not found".into()));
        }
        // Real playlist rows keep station queue/schedule foreign keys valid;
        // request scoping keeps each demo's copies private from other accounts.
        let playlist_ids: Vec<Uuid> = seed["playlists"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| serde_json::from_value(p["id"].clone()))
            .collect::<Result<_, _>>()
            .map_err(|_| AppError::internal("Invalid demo playlist seed".into()))?;
        sqlx::query("DELETE FROM public.playlists WHERE created_by=$1 AND NOT(id=ANY($2))")
            .bind(user)
            .bind(&playlist_ids)
            .execute(&mut *tx)
            .await
            .db_error("replace demo playlists")?;
        sqlx::query("DELETE FROM public.playlist_songs WHERE playlist_id IN (SELECT id FROM public.playlists WHERE created_by=$1)")
            .bind(user)
            .execute(&mut *tx)
            .await
            .db_error("restore demo playlist songs")?;
        for table in ["playlists", "playlist_songs"] {
            let conflict = if table == "playlists" {
                "ON CONFLICT(id) DO UPDATE SET name=EXCLUDED.name, description=EXCLUDED.description, slug=EXCLUDED.slug, mode=EXCLUDED.mode, updated_at=EXCLUDED.updated_at"
            } else {
                ""
            };
            insert_seed_rows(&mut tx, &format!("public.{table}"), &seed[table], conflict).await?;
        }
        sqlx::query("INSERT INTO public.demo_sandboxes(user_id,generation,seed,ready) VALUES($1,$2,$3,true) ON CONFLICT(user_id) DO UPDATE SET generation=$2,seed=$3,ready=true,updated_at=NOW()")
        .bind(user).bind(generation).bind(&seed).execute(&mut *tx).await.db_error("publish sandbox")?;
        tx.commit().await.db_error("commit sandbox")?;
        if let Some((retired, old_seed)) = retired {
            // The requests and sockets that used it have ended. Commands to
            // the shared station that go on without them only use the real
            // library.
            sqlx::query(&format!("DROP SCHEMA IF EXISTS demo_{} CASCADE", retired.simple()))
                .execute(&state.auth_db)
                .await
                .db_error("retire sandbox schema")?;
            if old_seed["library_id"] != seed["library_id"] {
                if let Some(library) = old_seed["library_id"].as_str().and_then(|id| Uuid::parse_str(id).ok()) {
                    let directory = std::path::PathBuf::from(music_dir(state, user)).join(library.to_string());
                    if let Err(error) = tokio::fs::remove_dir_all(&directory).await {
                        if error.kind() != std::io::ErrorKind::NotFound {
                            tracing::warn!(%error, ?directory, "could not remove old demo audio");
                        }
                    }
                }
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_long_body_may_take_longer() {
        let parts = futures::stream::unfold(0, |sent| async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            (sent < 3).then(|| (Ok::<_, std::convert::Infallible>(vec![b' '; 16 * 1024]), sent + 1))
        });
        let body = read_body(Body::from_stream(parts), Duration::from_millis(20)).await;
        assert_eq!(body.expect("enough time").unwrap().len(), 48 * 1024);
    }

    #[tokio::test]
    async fn an_endless_request_holds_up_neither_the_shutdown_nor_the_sandbox() {
        let workspace = Arc::new(Workspace {
            gate: RwLock::default(),
            generation: Uuid::new_v4(),
            station_id: Uuid::new_v4(),
            db: PgPoolOptions::new().connect_lazy("postgres://127.0.0.1:1/none").unwrap(),
            music_dir: String::new(),
            cancelled: watch::Sender::new(false),
        });
        let registry = Registry::default();
        let slot = registry.slot(Uuid::new_v4()).await;
        *slot.write().await = Some(workspace.clone());
        let scenario = async {
            let answer = workspace.run(std::future::pending(), Duration::from_millis(50)).await;
            assert_eq!(answer.status(), StatusCode::GATEWAY_TIMEOUT);

            let request = workspace.run(std::future::pending(), REQUEST_TIMEOUT);
            let (answer, ()) = tokio::join!(request, registry.shutdown());
            assert_eq!(answer.status(), StatusCode::FORBIDDEN);
            assert!(slot.read().await.is_none());
            assert!(workspace.db.is_closed());
        };
        // Less than the shutdown waits for a sandbox that does not close.
        timeout(CLOSE_TIMEOUT / 2, scenario).await.expect("still waiting for a request");
    }

    #[test]
    fn a_seed_follows_merged_songs() {
        let id = |number: u128| Uuid::from_u128(number);
        let song = |number: u128, path: &str| json!({"id": id(number), "file_path": path});
        let row = |playlist: u128, number: u128| json!({"playlist_id": id(playlist), "song_id": id(number)});
        let mut seed = json!({
            "songs": [song(1, "a.mp3"), song(2, "b.mp3"), song(3, "c.mp3")],
            "playlist_songs": [row(10, 2), row(10, 3), row(10, 1), row(11, 1), row(12, 3)],
        });
        merge_in_seed(&mut seed, id(9), &[id(1), id(2)]);
        assert_eq!(seed["songs"], json!([song(9, "a.mp3"), song(3, "c.mp3")]));
        assert_eq!(seed["playlist_songs"], json!([row(10, 9), row(10, 3), row(11, 9), row(12, 3)]));

        merge_in_seed(&mut seed, id(3), &[id(9)]);
        assert_eq!(seed["songs"], json!([song(3, "c.mp3")]));
        assert_eq!(seed["playlist_songs"], json!([row(10, 3), row(11, 3), row(12, 3)]));

        let mut empty = json!({"station_id": id(1)});
        merge_in_seed(&mut empty, id(9), &[id(1)]);
        assert_eq!(empty, json!({"station_id": id(1)}));
    }

    #[test]
    fn demo_permissions_are_an_allowlist() {
        assert!(allowed("POST", "/api/stations/id/schedule-events"));
        assert!(allowed("PUT", "/api/stations/id/schedule-events/event"));
        assert!(allowed("DELETE", "/api/stations/id/schedules/schedule"));
        assert!(allowed("PUT", "/api/stations/id/auto-fill"));
        assert!(allowed("POST", "/api/stations/id/auto-fill/playlists"));
        assert!(allowed("POST", "/api/stations/id/stream/play"));
        assert!(allowed("PUT", "/api/stations/id/queue/reorder"));
        assert!(allowed("POST", "/api/playlists"));
        assert!(!allowed("POST", "/api/stations"));
        assert!(!allowed("DELETE", "/api/songs/id"));
        assert!(!allowed("POST", "/api/uploads"));
        assert!(allowed("GET", "/api/admin/icecast"));
        assert!(allowed("PUT", "/api/stations/id"));
        assert!(allowed("GET", "/api/stations/id/mounts"));
        assert!(!allowed("POST", "/api/stations/id/mounts"));
        assert!(!allowed("PUT", "/api/stations/id/mounts/mount"));
        assert!(!allowed("DELETE", "/api/stations/id/mounts/mount"));
        assert!(!allowed("PATCH", "/api/admin/icecast"));
        assert!(!allowed("POST", "/api/admin/icecast/start"));
        assert!(!allowed("GET", "/api/users"));
        assert!(!allowed("GET", "/api/stations/id/tts/rules"));
        assert!(!allowed("POST", "/api/stations/id/tts/blocks"));
        assert!(!allowed("GET", "/api/admin/tts/settings"));
        assert!(!allowed("POST", "/api/admin/tts/preview"));
    }
}
