use std::collections::HashMap;
use std::future::IntoFuture;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::serve::ListenerExt;
use futures::FutureExt;
use surcast_backend::api;
use surcast_backend::api::router::StreamersMap;
use surcast_backend::api::Services;
use surcast_backend::backups::{self, BackupService};
use surcast_backend::blocks::worker::{self, Worker, WorkerContext};
use surcast_backend::campaigns;
use surcast_backend::config::Config;
use surcast_backend::db;
use surcast_backend::events;
use surcast_backend::icecast;
use surcast_backend::listeners;
use surcast_backend::live;
use surcast_backend::logs;
use surcast_backend::program_recording;
use surcast_backend::scheduling;
use surcast_backend::songs;
use surcast_backend::stations::handlers::stream as stream_handlers;
use surcast_backend::stations::handlers::stream::StationLifecycleLocks;
use surcast_backend::stats;
use surcast_backend::web;
use surcast_backend::webhooks;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::oneshot;

/// The process ends this long after it was told to stop, whatever hangs.
const SHUTDOWN_LIMIT: Duration = Duration::from_secs(30);

/// The part of [`SHUTDOWN_LIMIT`] that is left for the log and for starting the
/// program again. Must be well above the two seconds for which
/// [`backups::restart_process`] waits for a console that hangs, or the process
/// is gone before it starts again.
const LAST_WORDS: Duration = Duration::from_secs(5);

/// How long all stations together may take to stop.
const STOP_PATIENCE: Duration = Duration::from_secs(15);

/// How long files that are being read or written may hold up the end of the
/// process. Importing an archive takes hours; the next start tidies up.
const FILES_PATIENCE: Duration = Duration::from_secs(5);

fn main() {
    let runtime = tokio::runtime::Runtime::new().expect("Failed to start the async runtime");
    runtime.block_on(run());
    // Dropping it instead would wait until `SHUTDOWN_LIMIT`.
    runtime.shutdown_timeout(FILES_PATIENCE);
}

/// Resolves when the server shall stop, and ends the process after
/// [`SHUTDOWN_LIMIT`] if it is still there. Has a thread and a runtime of its
/// own, because the threads of the server may be what hangs.
fn watch_shutdown(backups: Arc<BackupService>) -> oneshot::Receiver<()> {
    let (stop, stopping) = oneshot::channel();
    let watch = move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("Failed to start the runtime for signals")
            .block_on(stop_requested(&backups));
        let _ = stop.send(());
        std::thread::sleep(SHUTDOWN_LIMIT - LAST_WORDS);
        // On yet another thread: writing the log may hang as well.
        let _ = std::thread::Builder::new().spawn(move || {
            tracing::error!("The server did not stop in time and is ended");
            if backups.is_restarting() {
                backups::restart_process();
            }
        });
        std::thread::sleep(LAST_WORDS);
        // SAFETY: always sound. Unlike `exit` it runs no handlers of
        // libraries, which could wait for a thread that hangs.
        unsafe { libc::_exit(1) }
    };
    std::thread::Builder::new()
        .name("shutdown".into())
        .spawn(watch)
        .expect("a thread can be started");
    stopping
}

async fn stop_requested(backups: &BackupService) {
    let mut terminate = signal(SignalKind::terminate()).expect("SIGTERM handler can be installed");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
        () = backups.restart_requested() => {}
    }
}

async fn run() {
    // .env is the local source of truth; without the override, a stale
    // exported JWT_SECRET silently wins and fails validation.
    let _ = dotenvy::dotenv_override();

    let config = Config::from_env();
    if let Some(code) = backups::run_command(&config).await {
        std::process::exit(code);
    }
    let logs = logs::init(&config);
    backups::restore_pending(&config).await;
    let pool = db::create_pool(&config.database_url).await;
    db::run_migrations(&pool).await;

    let icecast_dir = std::env::var("ICECAST_DIR").unwrap_or_else(|_| "../.icecast".into());
    let icecast_dir = std::path::Path::new(&icecast_dir);
    let icecast_dir = std::env::current_dir()
        .ok()
        .map(|cwd| cwd.join(icecast_dir))
        .and_then(|p| p.canonicalize().ok())
        .unwrap_or_else(|| icecast_dir.to_path_buf());
    let icecast_manager = icecast::IcecastManager::new(icecast_dir).with_logs(logs.clone());
    // Reads the last listener samples of the previous run, so it precedes the
    // poller.
    if let Err(error) = stats::history::close_abandoned(&pool).await {
        tracing::error!("History entries of the previous run stay open: {error}");
    }
    if let Err(error) = campaigns::plays::close_abandoned(&pool).await {
        tracing::error!("Ad plays of the previous run stay open: {error}");
    }
    stats::retention::spawn(pool.clone(), logs.clone());
    let listeners_state = listeners::ListenersState::new();
    listeners::spawn_poller(pool.clone(), listeners_state.clone(), config.jwt_secret.clone());
    let streamers: StreamersMap = Arc::new(Mutex::new(HashMap::new()));
    let demos = Arc::new(surcast_backend::demo::Registry::default());
    let services = Services::with_logs(&config, logs.clone());
    let lifecycle = Arc::new(StationLifecycleLocks::new(services.events.clone()));
    let app = api::router::create_router_with(
        pool.clone(),
        config.clone(),
        streamers.clone(),
        lifecycle.clone(),
        icecast_manager.clone(),
        listeners_state.clone(),
        demos.clone(),
        services.clone(),
    );

    let settings = icecast::models::get_settings(&pool).await;
    if let Ok(settings) = settings {
        if let Some(server) = settings.managed_server() {
            match icecast_manager.start(&server).await {
                Ok(msg) => tracing::info!("{msg}"),
                Err(e) => tracing::warn!("Icecast auto-start failed: {e}"),
            }
        }
    }

    // Before any station starts, so that no event is missed.
    webhooks::spawn(pool.clone(), services.events.clone());
    events::spawn_publishers(listeners_state.clone(), services.events.clone());

    live::recover(&pool, &config).await;
    services.azuracast.recover(&pool).await;
    program_recording::start(pool.clone(), &config).await;

    // From here on stations may be on air, which have to be stopped properly.
    let stopping = watch_shutdown(services.backups.clone());

    // Startup restore: every station persisted as started is started again,
    // after the managed Icecast had its chance to come up. In the background,
    // so that no station keeps the panel or the port for DJs away.
    tokio::spawn({
        let (pool, streamers, lifecycle, music_dir) = (pool.clone(), streamers.clone(), lifecycle.clone(), config.music_dir.clone());
        async move { stream_handlers::restore_started_stations(&pool, &streamers, &lifecycle, &music_dir).await }
    });

    if let Err(error) = services.tls.start(&pool, app.clone(), &config.server_host, config.https_port).await {
        tracing::error!("HTTPS is not available: {error}");
    }
    let app = app.layer(axum::middleware::from_fn_with_state(services.tls.clone(), web::redirect_to_https));

    let live_server = live::start(
        pool.clone(),
        streamers.clone(),
        services.tls.clone(),
        services.events.clone(),
        &config,
    )
    .await;

    tokio::spawn(songs::tagging::remove_leftovers(pool.clone(), config.music_dir.clone()));
    songs::artist_lists::spawn(pool.clone(), config.music_dir.clone());
    songs::analysis::spawn(pool.clone(), streamers.clone(), lifecycle.clone(), config.music_dir.clone());
    backups::spawn_schedule(pool.clone(), services.backups.clone(), services.events.clone());

    let blocks = Worker::new(WorkerContext {
        db: pool.clone(),
        streamers: streamers.clone(),
        lifecycle: lifecycle.clone(),
        listeners: listeners_state,
        music_dir: config.music_dir.clone(),
        tts: services.tts.clone(),
    });
    scheduling::boundary::spawn(blocks.clone());
    worker::spawn(blocks);

    let addr = SocketAddr::new(config.server_host.parse().expect("Invalid server host"), config.server_port);

    tracing::info!("Surcast backend listening on {addr}");

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("Failed to bind TCP listener — is port already in use?")
        .tap_io(|stream| web::set_keepalive(stream));

    let azuracast = services.azuracast.clone();
    let im = icecast_manager.clone();
    let (cleaning, cleaned) = oneshot::channel::<()>();
    let cleaned = cleaned.map(|_| ()).shared();
    let shutdown = async move {
        let _ = stopping.await;
        tracing::info!("Shutting down...");
        azuracast.stop_reading();
        let stations = async {
            if let Some(live_server) = live_server {
                live_server.shutdown().await;
            }
            stream_handlers::stop_stations(&streamers, &lifecycle, STOP_PATIENCE).await;
        };
        tokio::join!(stations, demos.shutdown());
        let _ = im.stop().await;
        drop(cleaning);
    };

    let server = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).with_graceful_shutdown(shutdown);
    let https = cleaned.clone().then(|()| services.tls.shutdown());
    tokio::select! {
        (result, ()) = async { tokio::join!(server.into_future(), https) } => result.expect("Server exited with error"),
        // Open WebSocket and event streams would hold the process up.
        () = async {
            cleaned.await;
            tokio::time::sleep(Duration::from_secs(1)).await;
        } => {}
    }
    let restarting = services.backups.is_restarting();
    if restarting {
        services.backups.wait_for_log_entry(&pool).await;
    }
    logs.flush();
    if restarting {
        backups::restart_process();
    }
}
