use axum::extract::{DefaultBodyLimit, State};
use axum::http::header;
use axum::http::{StatusCode, Uri};
use axum::middleware;
use axum::response::{Html, IntoResponse};
use axum::routing::{delete, get, post, put};
use axum::{Extension, Router};
use sqlx::PgPool;
use std::path::Path;
use tower::Layer;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::cors::{AllowHeaders, Any, CorsLayer};
use tower_http::trace::TraceLayer;

use uuid::Uuid;

use super::public::{self, Gate};
use super::Services;
use super::{openapi, rate_limit};
use crate::api_keys;
use crate::auth;
use crate::auth::throttle::LoginThrottle;
use crate::config::Config;
use crate::errors::AppError;
use crate::icecast;
use crate::icecast::IcecastManager;
use crate::listeners;
use crate::listeners::ListenersState;
use crate::live;
use crate::mounts;
use crate::playlists;
use crate::scheduling;
use crate::settings;
use crate::songs;
use crate::stations;
use crate::stations::handlers::stream::StationLifecycleLocks;
use crate::stats;
use crate::streamer::StationStreamer;
use crate::tts;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub type StreamersMap = Arc<Mutex<HashMap<Uuid, Arc<StationStreamer>>>>;

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub auth_db: PgPool,
    pub demos: Arc<crate::demo::Registry>,
    pub sandbox: Option<Uuid>,
    pub config: Config,
    pub streamers: StreamersMap,
    pub lifecycle: Arc<StationLifecycleLocks>,
    pub icecast_manager: IcecastManager,
    pub listeners: Arc<ListenersState>,
    pub services: Services,
}

use axum::extract::FromRef;

impl FromRef<AppState> for PgPool {
    fn from_ref(state: &AppState) -> Self {
        state.db.clone()
    }
}

impl FromRef<AppState> for Config {
    fn from_ref(state: &AppState) -> Self {
        state.config.clone()
    }
}

impl FromRef<AppState> for StreamersMap {
    fn from_ref(state: &AppState) -> Self {
        state.streamers.clone()
    }
}

impl FromRef<AppState> for Arc<StationLifecycleLocks> {
    fn from_ref(state: &AppState) -> Self {
        state.lifecycle.clone()
    }
}

impl FromRef<AppState> for IcecastManager {
    fn from_ref(state: &AppState) -> Self {
        state.icecast_manager.clone()
    }
}

impl FromRef<AppState> for Arc<ListenersState> {
    fn from_ref(state: &AppState) -> Self {
        state.listeners.clone()
    }
}

pub fn create_router(
    db: PgPool,
    config: Config,
    streamers: StreamersMap,
    lifecycle: Arc<StationLifecycleLocks>,
    icecast_manager: IcecastManager,
    listeners: Arc<ListenersState>,
) -> Router {
    let services = Services::new(&config);
    create_router_with(
        db,
        config,
        streamers,
        lifecycle,
        icecast_manager,
        listeners,
        Arc::new(crate::demo::Registry::default()),
        services,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn create_router_with(
    db: PgPool,
    config: Config,
    streamers: StreamersMap,
    lifecycle: Arc<StationLifecycleLocks>,
    icecast_manager: IcecastManager,
    listeners: Arc<ListenersState>,
    demos: Arc<crate::demo::Registry>,
    services: Services,
) -> Router {
    let _ = lifecycle
        .stereo_tool
        .set(crate::stereo_tool::Installation::new(&config.stereo_tool_dir));
    let _ = lifecycle.recordings_dir.set((&config.recordings_dir).into());
    let state = AppState {
        auth_db: db.clone(),
        demos,
        sandbox: None,
        db,
        config,
        streamers,
        lifecycle,
        icecast_manager,
        listeners,
        services,
    };

    let gate = Gate::new(state.auth_db.clone(), state.config.jwt_secret.clone());
    let routes = router_for_state(state.clone())
        .layer(middleware::from_fn_with_state(state, crate::demo::dispatch))
        .layer(Extension(Arc::new(LoginThrottle::default())));
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        // `*` does not include `Authorization`.
        .allow_headers(AllowHeaders::mirror_request())
        .expose_headers([
            rate_limit::LIMIT_HEADER,
            rate_limit::REMAINING_HEADER,
            rate_limit::RESET_HEADER,
            header::RETRY_AFTER,
            header::CONTENT_DISPOSITION,
        ]);
    // A layer of the router itself would run after a route was chosen.
    Router::new()
        .fallback_service(middleware::from_fn_with_state(gate, public::enter).layer(routes))
        .layer(cors)
}

pub(crate) fn router_for_state(state: AppState) -> Router {
    let protected_routes = Router::new()
        .route("/api/admin/icecast", get(icecast::handlers::get_settings))
        .route("/api/songs/{id}/file", get(songs::handlers::serve_song_file))
        .route("/api/auth/me", get(auth::handlers::me))
        .route(
            "/api/stations",
            get(stations::handlers::list_stations).post(stations::handlers::create_station),
        )
        .route(
            "/api/stations/{id}",
            get(stations::handlers::get_station)
                .put(stations::handlers::update_station)
                .delete(stations::handlers::delete_station),
        )
        .route(
            "/api/api-keys",
            get(api_keys::handlers::list_api_keys).post(api_keys::handlers::create_api_key),
        )
        .route("/api/api-keys/scopes", get(api_keys::handlers::list_scopes))
        .route(
            "/api/api-keys/{id}",
            put(api_keys::handlers::update_api_key).delete(api_keys::handlers::delete_api_key),
        )
        .route(
            "/api/songs",
            get(songs::handlers::list_songs)
                .post(songs::handlers::upload_song)
                .layer(DefaultBodyLimit::max(500 * 1024 * 1024)),
        )
        .route(
            "/api/songs/zip",
            post(songs::handlers::upload_zip).layer(DefaultBodyLimit::max(500 * 1024 * 1024)),
        )
        .route(
            "/api/uploads",
            post(songs::handlers::upload_jobs::start_upload).layer(DefaultBodyLimit::max(500 * 1024 * 1024)),
        )
        .route("/api/uploads/{id}", get(songs::handlers::upload_jobs::get_upload_job))
        .route("/api/songs/search", get(songs::handlers::search_songs))
        .route("/api/songs/scan", post(songs::handlers::scan_library_endpoint))
        .route("/api/songs/artists", get(songs::handlers::list_artists))
        .route("/api/songs/count", post(songs::handlers::count_songs))
        .route("/api/songs/batch", delete(songs::handlers::delete_songs_batch))
        .route("/api/songs/missing", delete(songs::handlers::purge_missing))
        .route("/api/files", get(songs::handlers::list_files).delete(songs::handlers::delete_file))
        .route(
            "/api/files/folders",
            get(songs::handlers::list_folders)
                .post(songs::handlers::create_folder)
                .delete(songs::handlers::delete_folder),
        )
        .route("/api/files/move", post(songs::handlers::move_entry))
        .route(
            "/api/songs/{id}",
            get(songs::handlers::get_song)
                .put(songs::handlers::update_song)
                .delete(songs::handlers::delete_song),
        )
        .route("/api/songs/{id}/details", get(songs::handlers::get_song_details))
        .route("/api/songs/{id}/stations", post(songs::handlers::add_song_stations))
        .route(
            "/api/songs/{id}/stations/{station_id}",
            delete(songs::handlers::remove_song_station),
        )
        .route(
            "/api/stations/{id}/songs",
            get(stations::handlers::list_station_songs).post(stations::handlers::add_station_songs),
        )
        .route(
            "/api/stations/{id}/songs/{song_id}",
            delete(stations::handlers::remove_station_song),
        )
        .route(
            "/api/stations/{id}/queue",
            get(stations::handlers::list_queue).post(stations::handlers::add_songs_to_queue),
        )
        .route("/api/stations/{id}/queue/reorder", put(stations::handlers::reorder_queue))
        .route(
            "/api/stations/{id}/queue/insert",
            post(stations::handlers::insert_song_at_queue_position),
        )
        .route(
            "/api/stations/{id}/queue/playlist/{playlist_id}",
            delete(stations::handlers::remove_playlist_songs_from_queue),
        )
        .route(
            "/api/stations/{id}/queue/{item_id}",
            delete(stations::handlers::remove_song_from_queue),
        )
        .route("/api/stations/{id}/playlist", get(stations::handlers::get_station_playlist_m3u))
        .route(
            "/api/stations/{id}/mounts",
            get(mounts::handlers::list_mounts).post(mounts::handlers::create_mount),
        )
        .route("/api/stations/{id}/mounts/formats", get(mounts::handlers::list_formats))
        .route(
            "/api/stations/{id}/mounts/{mount_id}",
            put(mounts::handlers::update_mount).delete(mounts::handlers::delete_mount),
        )
        .route("/api/stations/{id}/stream/status", get(stations::handlers::stream_status))
        .route("/api/stations/{id}/stream/skip", post(stations::handlers::stream_skip))
        .route("/api/stations/{id}/stream/play", post(stations::handlers::stream_play))
        .route("/api/stations/{id}/stream/pause", post(stations::handlers::stream_pause))
        .route("/api/stations/{id}/stream/stop", post(stations::handlers::stream_stop))
        .route("/api/stations/{id}/stream/restart", post(stations::handlers::stream_restart))
        .route(
            "/api/stations/{id}/listeners/live",
            get(listeners::handlers::station_listeners_live),
        )
        .route(
            "/api/stations/{id}/listeners/history",
            get(listeners::handlers::station_listeners_history),
        )
        .route("/api/stations/{id}/history", get(stats::handlers::list_history))
        .route("/api/stations/{id}/history/export", get(stats::handlers::export_history))
        .route("/api/stations/{id}/reports/top", get(stats::handlers::top_report))
        .route("/api/stations/{id}/reports/listeners", get(stats::handlers::listeners_report))
        .route(
            "/api/stations/{id}/live/settings",
            get(live::handlers::get_settings).put(live::handlers::update_settings),
        )
        .route("/api/stations/{id}/live/status", get(live::handlers::status))
        .route("/api/stations/{id}/live/disconnect", post(live::handlers::disconnect))
        .route(
            "/api/stations/{id}/streamers",
            get(live::handlers::list_streamers).post(live::handlers::create_streamer),
        )
        .route(
            "/api/stations/{id}/streamers/{streamer_id}",
            put(live::handlers::update_streamer).delete(live::handlers::delete_streamer),
        )
        .route("/api/stations/{id}/broadcasts", get(live::handlers::list_broadcasts))
        .route(
            "/api/stations/{id}/broadcasts/{broadcast_id}/recording",
            get(live::handlers::serve_recording).delete(live::handlers::delete_recording),
        )
        .route("/api/listeners/overview", get(listeners::handlers::listeners_overview))
        .route(
            "/api/playlists",
            get(playlists::handlers::list_playlists).post(playlists::handlers::create_playlist),
        )
        .route(
            "/api/playlists/{id}",
            get(playlists::handlers::get_playlist)
                .put(playlists::handlers::update_playlist)
                .delete(playlists::handlers::delete_playlist),
        )
        .route("/api/playlists/{id}/usage", get(playlists::handlers::get_playlist_usage))
        .route(
            "/api/playlists/{id}/songs",
            get(playlists::handlers::list_playlist_songs).post(playlists::handlers::add_playlist_songs),
        )
        .route(
            "/api/playlists/{id}/songs/reorder",
            put(playlists::handlers::reorder_playlist_songs),
        )
        .route("/api/playlists/{id}/songs/sort", put(playlists::handlers::sort_playlist_songs))
        .route(
            "/api/playlists/{id}/songs/batch",
            delete(playlists::handlers::remove_playlist_songs_batch),
        )
        .route(
            "/api/playlists/{id}/songs/{song_id}",
            delete(playlists::handlers::remove_playlist_song),
        )
        .route(
            "/api/playlists/{id}/add-to-queue/{station_id}",
            post(playlists::handlers::add_playlist_to_queue),
        )
        .route(
            "/api/stations/{id}/schedule-events",
            get(scheduling::handlers::list_schedule_events).post(scheduling::handlers::create_schedule_event),
        )
        .route(
            "/api/stations/{id}/schedule-events/{event_id}",
            put(scheduling::handlers::update_schedule_event).delete(scheduling::handlers::delete_schedule_event),
        )
        .route(
            "/api/stations/{id}/schedules",
            get(scheduling::handlers::list_schedules).post(scheduling::handlers::create_schedule),
        )
        .route(
            "/api/stations/{id}/schedules/{schedule_id}",
            put(scheduling::handlers::update_schedule).delete(scheduling::handlers::delete_schedule),
        )
        .route(
            "/api/stations/{id}/auto-fill",
            get(scheduling::handlers::get_auto_fill).put(scheduling::handlers::update_auto_fill),
        )
        .route(
            "/api/stations/{id}/auto-fill/playlists",
            post(scheduling::handlers::add_auto_fill_playlist),
        )
        .route(
            "/api/stations/{id}/auto-fill/playlists/{entry_id}",
            put(scheduling::handlers::update_auto_fill_playlist).delete(scheduling::handlers::delete_auto_fill_playlist),
        )
        .route(
            "/api/stations/{id}/auto-fill/trigger",
            post(scheduling::handlers::trigger_auto_fill),
        )
        .route(
            "/api/stations/{id}/tts/rules",
            get(tts::handlers::list_rules).post(tts::handlers::create_rule),
        )
        .route(
            "/api/stations/{id}/tts/rules/{rule_id}",
            put(tts::handlers::update_rule).delete(tts::handlers::delete_rule),
        )
        .route("/api/stations/{id}/tts/templates", get(tts::handlers::list_template_options))
        .route("/api/stations/{id}/tts/blocks", post(tts::handlers::insert_block))
        .route(
            "/api/stations/{id}/tts/blocks/{item_id}/regenerate",
            post(tts::handlers::regenerate_block),
        )
        .route("/api/account", put(auth::handlers::update_account))
        .route("/api/account/password", put(auth::handlers::change_password))
        .route("/api/account/sign-out-everywhere", post(auth::handlers::sign_out_everywhere))
        .route(
            "/api/roles",
            get(auth::roles::handlers::list_roles).post(auth::roles::handlers::create_role),
        )
        .route(
            "/api/roles/{id}",
            put(auth::roles::handlers::update_role).delete(auth::roles::handlers::delete_role),
        )
        .route("/api/users/{id}/sandbox", get(crate::demo::status).post(crate::demo::configure))
        .route("/api/users/{id}/sandbox/reset", post(crate::demo::reset))
        .route("/api/users", get(auth::handlers::list_users).post(auth::handlers::create_user))
        .route(
            "/api/users/{id}",
            put(auth::handlers::update_user).delete(auth::handlers::delete_user),
        )
        .route("/api/admin/icecast", axum::routing::patch(icecast::handlers::patch_settings))
        .route("/api/admin/icecast/start", post(icecast::handlers::start_icecast))
        .route("/api/admin/icecast/stop", post(icecast::handlers::stop_icecast))
        .route("/api/admin/icecast/test", post(icecast::handlers::test_connection))
        .route(
            "/api/admin/settings",
            get(settings::handlers::get_settings).put(settings::handlers::put_settings),
        )
        .route("/api/admin/settings/usage", get(settings::handlers::get_usage))
        .route(
            "/api/admin/tts/settings",
            get(tts::handlers::get_settings).put(tts::handlers::save_settings),
        )
        .route("/api/admin/tts/voices/{provider}", get(tts::handlers::list_voices))
        .route(
            "/api/admin/tts/templates",
            get(tts::handlers::list_templates).post(tts::handlers::create_template),
        )
        .route(
            "/api/admin/tts/templates/{id}",
            put(tts::handlers::update_template).delete(tts::handlers::delete_template),
        )
        .route("/api/admin/tts/preview", post(tts::handlers::preview))
        .route("/api/admin/tts/conflicts", post(tts::handlers::check_conflicts))
        .route("/api/admin/tts/python", get(tts::handlers::python_status))
        .route("/api/admin/tts/python/assist", post(tts::assist::assist))
        .route("/api/admin/tts/python/setup", post(tts::handlers::setup_python))
        .route("/api/admin/tts/python/packages", post(tts::handlers::install_package))
        .route("/api/admin/tts/python/packages/{name}", delete(tts::handlers::uninstall_package))
        .merge(auth::sessions::routes())
        .merge(auth::two_factor::routes())
        .merge(crate::azuracast::routes())
        .merge(crate::backups::routes())
        .merge(crate::campaigns::routes())
        .merge(crate::emergency::routes())
        .merge(crate::jingles::routes())
        .merge(crate::logs::routes())
        .merge(crate::program_recording::routes())
        .merge(scheduling::routes())
        .merge(songs::handlers::artists::routes())
        .merge(songs::handlers::duplicates::routes())
        .merge(songs::handlers::tags::routes())
        .merge(crate::shows::tracklist::routes())
        .merge(crate::stereo_tool::routes())
        .merge(crate::mastering::routes())
        .merge(crate::web::routes())
        .merge(crate::webhooks::routes())
        .route_layer(middleware::from_fn_with_state(state.clone(), auth::permissions::enforce))
        .route_layer(middleware::from_fn_with_state(state.clone(), crate::logs::audit::record))
        .route_layer(middleware::from_fn_with_state(state.clone(), auth::middleware::auth_middleware));

    Router::new()
        .route("/api/nowplaying", get(stations::handlers::nowplaying::nowplaying))
        .route("/api/sse/nowplaying", get(stations::handlers::nowplaying::sse_nowplaying))
        .route("/api/songs/{id}/cover", get(songs::handlers::serve_song_cover))
        .route("/api/health", get(health_check))
        .route("/api/config", get(config_info))
        .route("/api/setup/status", get(auth::handlers::setup_status))
        .route("/api/setup/init", axum::routing::post(auth::handlers::setup_init))
        .route("/api/auth/login", axum::routing::post(auth::handlers::login))
        .route("/api/auth/refresh", axum::routing::post(auth::handlers::refresh))
        .route("/api/ws", get(stations::handlers::global_ws))
        .merge(auth::sessions::sign_out_routes())
        .merge(auth::two_factor::login_routes())
        .merge(crate::events::gateway::routes())
        .merge(icecast::proxy::routes())
        .merge(live::portal::routes())
        .merge(protected_routes)
        .route("/api/v1/openapi.json", get(openapi_json))
        .route("/api/docs", get(docs_page))
        .fallback(fallback_handler)
        .layer(middleware::from_fn_with_state(state.clone(), crate::logs::audit::record_sign_in))
        .layer(CatchPanicLayer::new())
        .layer(middleware::from_fn(crate::errors::normalize_errors))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn health_check() -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({ "status": "ok" }))
}

async fn config_info(State(db): State<PgPool>, State(config): State<Config>) -> Result<axum::Json<serde_json::Value>, AppError> {
    let icecast_public_url = icecast::models::public_url(&db, &config).await?;
    Ok(axum::Json(serde_json::json!({ "icecast_public_url": icecast_public_url })))
}

async fn docs_page() -> Html<&'static str> {
    Html(include_str!("../../static/docs.html"))
}

async fn openapi_json() -> axum::Json<&'static serde_json::Value> {
    axum::Json(openapi::public_document())
}

async fn fallback_handler(uri: Uri) -> impl axum::response::IntoResponse {
    let path = uri.path();
    if path.starts_with("/api/") {
        (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": format!("Route not found: {path}"), "code": "NOT_FOUND", "category": "not_found" })),
        )
            .into_response()
    } else if path.contains("..") {
        (StatusCode::NOT_FOUND, "Not found").into_response()
    } else {
        let root = Path::new("../frontend/dist");
        let file_path = root.join(path.trim_start_matches('/'));
        match tokio::fs::read(&file_path).await {
            Ok(bytes) => {
                let content_type = mime_guess::from_path(&file_path).first_or_octet_stream();
                (StatusCode::OK, [(header::CONTENT_TYPE, content_type.as_ref())], bytes).into_response()
            }
            Err(_) => match tokio::fs::read(root.join("index.html")).await {
                Ok(index) => (StatusCode::OK, [(header::CONTENT_TYPE, "text/html")], index).into_response(),
                Err(_) => (StatusCode::NOT_FOUND, "Not found").into_response(),
            },
        }
    }
}
