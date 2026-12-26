use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use sqlx::PgPool;
use uuid::Uuid;

use super::models::{CreateMountRequest, FormatOptions, Mount, MountResponse, UpdateMountRequest};
use super::{repository, running_streamer, sync_outputs};
use crate::api::StreamersMap;
use crate::broadcast::format::AudioFormat;
use crate::errors::AppError;
use crate::listeners::ListenersState;
use crate::stations::handlers::stream::{resolve_station_id, StationLifecycleLocks};
use crate::stations::repository::verify_station_exists;

pub(crate) async fn list_mounts(
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(listeners): State<Arc<ListenersState>>,
    Path(id): Path<String>,
) -> Result<Json<Vec<MountResponse>>, AppError> {
    let station_id = resolve_station_id(&db, &id).await?;
    verify_station_exists(&db, station_id).await?;
    let mounts = repository::find_by_station(&db, station_id).await?;
    Ok(Json(describe(mounts, &streamers, &listeners, station_id).await))
}

pub async fn list_formats() -> Json<[FormatOptions; AudioFormat::ALL.len()]> {
    Json(AudioFormat::ALL.map(Into::into))
}

pub(crate) async fn create_mount(
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    State(listeners): State<Arc<ListenersState>>,
    Path(id): Path<String>,
    Json(request): Json<CreateMountRequest>,
) -> Result<(StatusCode, Json<MountResponse>), AppError> {
    let station_id = resolve_station_id(&db, &id).await?;
    let settings = request.into_settings()?;
    let _guard = lifecycle.lock(station_id).await;
    let mount = repository::insert(&db, station_id, &settings).await?;
    sync_outputs(&db, &streamers, station_id).await?;
    let mount = describe_one(mount, &streamers, &listeners).await;
    Ok((StatusCode::CREATED, Json(mount)))
}

pub(crate) async fn update_mount(
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    State(listeners): State<Arc<ListenersState>>,
    Path((id, mount_id)): Path<(String, Uuid)>,
    Json(request): Json<UpdateMountRequest>,
) -> Result<Json<MountResponse>, AppError> {
    let station_id = resolve_station_id(&db, &id).await?;
    let _guard = lifecycle.lock(station_id).await;
    let mount = repository::update(&db, station_id, mount_id, request).await?;
    sync_outputs(&db, &streamers, station_id).await?;
    Ok(Json(describe_one(mount, &streamers, &listeners).await))
}

pub async fn delete_mount(
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Path((id, mount_id)): Path<(String, Uuid)>,
) -> Result<StatusCode, AppError> {
    let station_id = resolve_station_id(&db, &id).await?;
    let _guard = lifecycle.lock(station_id).await;
    repository::delete(&db, station_id, mount_id).await?;
    sync_outputs(&db, &streamers, station_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn describe_one(mount: Mount, streamers: &StreamersMap, listeners: &ListenersState) -> MountResponse {
    let station_id = mount.station_id;
    describe(vec![mount], streamers, listeners, station_id).await.remove(0)
}

async fn describe(mounts: Vec<Mount>, streamers: &StreamersMap, listeners: &ListenersState, station_id: Uuid) -> Vec<MountResponse> {
    let mut outputs: HashMap<Uuid, _> = running_streamer(streamers, station_id)
        .map(|streamer| streamer.output_status())
        .unwrap_or_default()
        .into_iter()
        .map(|status| (status.mount_id, status))
        .collect();
    let mut described = Vec::with_capacity(mounts.len());
    for mount in mounts {
        described.push(MountResponse {
            status: outputs.remove(&mount.id).filter(|_| mount.enabled).map(Into::into),
            listeners: listeners.mount_listeners(mount.id).await,
            mount,
        });
    }
    described
}
