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
use crate::stations::handlers::stream::StationLifecycleLocks;

use super::connection::{ConnectError, Server};
use super::models::{self, IcecastMode, IcecastSettings, IcecastSettingsUpdate};

/// Points every running station at the current server.
async fn sync_stations(db: &PgPool, streamers: &StreamersMap, lifecycle: &StationLifecycleLocks) {
    let stations: Vec<Uuid> = {
        let streamers = streamers.lock().unwrap_or_else(|error| error.into_inner());
        streamers.keys().copied().collect()
    };
    futures::future::join_all(stations.into_iter().map(|station_id| async move {
        let _guard = lifecycle.lock(station_id).await;
        if let Err(error) = crate::mounts::sync_outputs(db, streamers, station_id).await {
            tracing::warn!(%station_id, %error, "failed to apply Icecast settings to a running station");
        }
    }))
    .await;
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
    lifecycle: &StationLifecycleLocks,
    icecast_manager: &IcecastManager,
    update: &IcecastSettingsUpdate,
) -> Result<IcecastSettings, AppError> {
    let _turn = icecast_manager.settings_turn().await;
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
