use axum::extract::State;
use axum::response::IntoResponse;
use axum::Json;
use serde_json::json;
use sqlx::PgPool;
use std::{sync::Arc, time::Duration};
use uuid::Uuid;

use crate::api::router::StreamersMap;
use crate::errors::AppError;
use crate::icecast::IcecastManager;
use crate::stations::handlers::stream::{for_each_station, StationLifecycleLocks};

use super::connection::{ConnectError, Server};
use super::models::{self, IcecastMode, IcecastSettings, IcecastSettingsUpdate};

/// Points every running station at the current server. Each reads the settings
/// under its lifecycle lock, so the latest ones win however the calls overlap.
async fn sync_stations(db: &PgPool, streamers: &StreamersMap, lifecycle: &Arc<StationLifecycleLocks>) {
    let stations: Vec<Uuid> = {
        let streamers = streamers.lock().unwrap_or_else(|error| error.into_inner());
        streamers.keys().copied().collect()
    };
    let synced = for_each_station(stations, "applying the Icecast settings", |station_id| {
        let (db, streamers, lifecycle) = (db.clone(), streamers.clone(), lifecycle.clone());
        async move {
            let _guard = lifecycle.lock(station_id).await;
            crate::mounts::sync_outputs(&db, &streamers, station_id).await
        }
    });
    // The settings are saved, so a failure is only logged.
    let _ = synced.await;
}

pub async fn get_settings(
    axum::Extension(user): axum::Extension<crate::auth::middleware::AuthUser>,
    State(db): State<PgPool>,
    State(icecast_manager): State<IcecastManager>,
) -> Result<impl IntoResponse, AppError> {
    let mut settings = models::get_settings(&db).await?;
    let running = if settings.mode == IcecastMode::External {
        connect_external(&settings).await.is_ok()
    } else {
        icecast_manager.is_running_on_port(settings.port as u16).await
    };
    if user.role == crate::auth::models::Role::Demo {
        settings.source_password.clear();
        settings.admin_password.clear();
        settings.external_source_pw = None;
        settings.external_admin_pw = None;
        if let Some(url) = &settings.external_url {
            let url = if url.contains("://") {
                url.clone()
            } else {
                format!("http://{url}")
            };
            settings.external_url = reqwest::Url::parse(&url).ok().and_then(|mut url| {
                url.set_username("").ok()?;
                url.set_password(None).ok()?;
                url.set_query(None);
                url.set_fragment(None);
                Some(url.to_string())
            });
        }
    }
    Ok(Json(json!({
        "settings": settings,
        "running": running,
    })))
}

pub async fn patch_settings(
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    State(icecast_manager): State<IcecastManager>,
    Json(update): Json<IcecastSettingsUpdate>,
) -> Result<impl IntoResponse, AppError> {
    // Detached: a closed browser tab must not leave Icecast stopped in the
    // middle of its restart.
    let manager = icecast_manager.clone();
    let settings = tokio::spawn(async move { apply_settings(&db, &streamers, &lifecycle, &manager, &update).await })
        .await
        .map_err(|error| AppError::internal(format!("Icecast settings task failed: {error}")))??;

    let running = if settings.mode == IcecastMode::External {
        connect_external(&settings).await.is_ok()
    } else {
        icecast_manager.is_running_on_port(settings.port as u16).await
    };
    Ok(Json(json!({
        "settings": settings,
        "running": running,
    })))
}

/// Saves the settings and restarts the managed server if they concern it.
/// Stations keep playing: their outputs reconnect on their own.
async fn apply_settings(
    db: &PgPool,
    streamers: &StreamersMap,
    lifecycle: &Arc<StationLifecycleLocks>,
    icecast_manager: &IcecastManager,
    update: &IcecastSettingsUpdate,
) -> Result<IcecastSettings, AppError> {
    let turn = icecast_manager.settings_turn().await;
    let before = models::get_settings(db).await?.managed_server();
    let settings = models::update_settings(db, update).await?;
    match settings.managed_server() {
        Some(server) if before.as_ref() != Some(&server) => {
            if let Err(error) = icecast_manager.restart(&server).await {
                tracing::warn!(%error, "failed to restart Icecast with new settings");
            }
        }
        Some(_) => {}
        None => {
            if icecast_manager.is_running().await {
                if let Err(error) = icecast_manager.stop().await {
                    tracing::warn!(%error, "failed to stop managed Icecast");
                }
            }
        }
    }
    // The server is in place; the stations may take their time.
    drop(turn);
    sync_stations(db, streamers, lifecycle).await;
    Ok(settings)
}

pub async fn start_icecast(State(db): State<PgPool>, State(icecast_manager): State<IcecastManager>) -> Result<impl IntoResponse, AppError> {
    let _turn = icecast_manager.settings_turn().await;
    let settings = models::get_settings(&db).await?;
    if settings.mode == IcecastMode::External {
        return Err(AppError::icecast("Cannot start Icecast in external mode".to_string()).with_code("ICECAST_EXTERNAL_MODE"));
    }
    let _ = models::update_settings(
        &db,
        &IcecastSettingsUpdate {
            enabled: Some(true),
            ..Default::default()
        },
    )
    .await;
    match icecast_manager.start(&settings.server_config()).await {
        Ok(msg) => Ok(Json(json!({ "ok": true, "message": msg }))),
        Err(msg) => Err(AppError::icecast(msg).with_code("ICECAST_ERROR")),
    }
}

pub async fn stop_icecast(State(icecast_manager): State<IcecastManager>) -> Result<impl IntoResponse, AppError> {
    let _turn = icecast_manager.settings_turn().await;
    if !icecast_manager.is_running().await {
        return Err(AppError::bad_request("Icecast is not running".into()).with_code("ICECAST_NOT_RUNNING"));
    }
    match icecast_manager.stop().await {
        Ok(msg) => Ok(Json(json!({ "ok": true, "message": msg }))),
        Err(msg) => Err(AppError::icecast(msg).with_code("ICECAST_ERROR")),
    }
}

pub async fn test_connection(
    State(db): State<PgPool>,
    State(icecast_manager): State<IcecastManager>,
) -> Result<impl IntoResponse, AppError> {
    let settings = models::get_settings(&db).await?;
    if settings.mode == IcecastMode::External {
        match connect_external(&settings).await {
            Ok(()) => Ok(Json(json!({ "ok": true, "message": "External Icecast is reachable" }))),
            Err(ConnectError::Certificate(reason)) => Err(AppError::icecast(format!(
                "The certificate of the external Icecast is not trusted: {reason}"
            ))
            .with_code("ICECAST_CERTIFICATE_UNTRUSTED")),
            Err(ConnectError::Unreachable(_)) => {
                Err(AppError::icecast("External Icecast is not reachable".to_string()).with_code("ICECAST_UNREACHABLE"))
            }
        }
    } else {
        let running = icecast_manager.is_running_on_port(settings.port as u16).await;
        if running {
            Ok(Json(json!({ "ok": true, "message": "Icecast is running" })))
        } else {
            Err(AppError::icecast("Icecast is not running".to_string()).with_code("ICECAST_NOT_RUNNING"))
        }
    }
}

async fn connect_external(settings: &IcecastSettings) -> Result<(), ConnectError> {
    let url = settings.external_url.as_deref().unwrap_or_default();
    let server = Server::new(url, settings.external_accept_any_certificate)
        .ok_or_else(|| ConnectError::Unreachable("the address is invalid".to_owned()))?;
    server.connect(Duration::from_secs(5)).await.map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stations::handlers::stream::tests::recording_streamer;
    use crate::streamer::testsupport::RecordingPipeline;
    use crate::test_db::run_with_test_db;

    #[tokio::test]
    async fn a_station_that_hangs_does_not_hold_up_the_next_change_of_icecast() {
        run_with_test_db(async |db| {
            let dir = tempfile::tempdir().unwrap();
            let manager = IcecastManager::new(dir.path().to_path_buf());
            let streamers = StreamersMap::default();
            let lifecycle = Arc::new(StationLifecycleLocks::default());
            let station_id = Uuid::new_v4();
            let (streamer, _events) = recording_streamer(&db.pool, station_id, Arc::new(RecordingPipeline::new())).await;
            streamers.lock().unwrap().insert(station_id, streamer.clone());

            let held = lifecycle.lock(station_id).await;
            let mut waiting = lifecycle.test_hooks().lock_contended.contend_watcher();
            let change = tokio::spawn({
                let (db, streamers, lifecycle, manager) = (db.pool.clone(), streamers.clone(), lifecycle.clone(), manager.clone());
                async move {
                    let update = IcecastSettingsUpdate {
                        enabled: Some(false),
                        ..Default::default()
                    };
                    apply_settings(&db, &streamers, &lifecycle, &manager, &update).await
                }
            });
            waiting.wait("the change to wait for the station").await.unwrap();
            let next = tokio::time::timeout(Duration::from_secs(5), manager.settings_turn()).await;
            assert!(next.is_ok(), "the next change gets its turn");
            assert!(!change.is_finished());
            drop(held);
            assert!(!change.await.unwrap().unwrap().enabled);
            streamer.shutdown().await;
        })
        .await;
    }
}
