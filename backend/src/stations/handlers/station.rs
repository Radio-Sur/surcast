use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::api::StreamersMap;
use crate::auth::middleware::AuthUser;
use crate::auth::permissions::Access;
use crate::config::Config;
use crate::errors::AppError;
use crate::mounts::models::{default_path, encode_path, validate_path};
use crate::stations::models::*;
use crate::stations::repository;
use crate::streamer::pipeline::TransitionMode;
use std::sync::Arc;

use super::stream::resolve_station_id;
use super::stream::StationLifecycleLocks;

fn normalize_transition_mode(value: Option<String>) -> Result<TransitionMode, AppError> {
    let mode = value.unwrap_or_else(|| TransitionMode::AutoCue.as_str().to_owned());
    TransitionMode::parse(&mode).ok_or_else(|| {
        AppError::bad_request(format!(
            "Invalid transition_mode '{mode}', expected one of: crossfade, autocue, off"
        ))
    })
}

/// The stations the account may see.
pub async fn list_stations(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
) -> Result<Json<Vec<StationResponse>>, AppError> {
    let stations = repository::find_all_stations(&db).await?;
    Ok(Json(
        stations
            .into_iter()
            .filter(|station| access.sees(station.id))
            .map(Into::into)
            .collect(),
    ))
}

pub async fn get_station(State(db): State<PgPool>, Path(id): Path<String>) -> Result<Json<StationResponse>, AppError> {
    let id = resolve_station_id(&db, &id).await?;
    let station = repository::find_station_by_id(&db, id)
        .await?
        .ok_or_else(|| AppError::not_found("Station not found".into()))?;
    Ok(Json(station.into()))
}

pub async fn create_station(
    Extension(auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Json(req): Json<CreateStationRequest>,
) -> Result<(StatusCode, Json<StationResponse>), AppError> {
    if req.name.is_empty() {
        return Err(AppError::bad_request("Station name is required".into()));
    }

    let mount = match &req.mount {
        Some(mount) => validate_path(mount)?,
        None => default_path(&req.name),
    };

    let station_id = Uuid::new_v4();
    let slug = slugify(&req.name);
    let prebuffer_bytes = req.prebuffer_bytes.unwrap_or(16384);
    let played_limit = req.played_limit.unwrap_or(100).clamp(0, 500);
    let default_fade_ms = req.default_fade_ms.unwrap_or(3000).clamp(0, 15000);
    let transition_mode = normalize_transition_mode(req.transition_mode)?;
    let autocue_fade_max_ms = req.autocue_fade_max_ms.unwrap_or(5000).clamp(0, 15000);
    repository::insert_station(
        &db,
        &repository::CreateStationParams {
            id: station_id,
            name: req.name.clone(),
            description: req.description.clone().unwrap_or_default(),
            slug: slug.clone(),
            mount,
            prebuffer_bytes,
            played_limit,
            default_fade_ms,
            transition_mode: transition_mode.as_str().to_owned(),
            autocue_fade_max_ms,
            created_by: auth_user.id,
        },
    )
    .await?;

    let station = repository::find_station_by_id(&db, station_id).await?.ok_or_else(|| {
        tracing::error!("Insert succeeded but fetch returned None");
        AppError::internal("".into())
    })?;

    Ok((StatusCode::CREATED, Json(station.into())))
}

pub async fn update_station(
    Extension(auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Path(id): Path<String>,
    Json(req): Json<UpdateStationRequest>,
) -> Result<Json<StationResponse>, AppError> {
    if auth_user.role == crate::auth::models::Role::Demo && (req.name.is_some() || req.description.is_some()) {
        return Err(AppError::forbidden("Station identity is read-only in demo mode".into()).with_code("DEMO_STATION_READONLY"));
    }
    let id = resolve_station_id(&db, &id).await?;
    let station = repository::find_station_by_id(&db, id)
        .await?
        .ok_or_else(|| AppError::not_found("Station not found".into()))?;

    let name = req.name.as_deref().unwrap_or(&station.name).to_string();
    let description = req.description.unwrap_or_else(|| station.description.clone());
    let identity_changed = name != station.name || description != station.description;
    let slug = if name == station.name {
        station.slug.clone()
    } else {
        slugify(&name)
    };
    let prebuffer_bytes = req.prebuffer_bytes.unwrap_or(station.prebuffer_bytes);
    let played_limit = req.played_limit.unwrap_or(station.played_limit).clamp(0, 500);
    let default_fade_ms = req.default_fade_ms.unwrap_or(station.default_fade_ms).clamp(0, 15000);
    let transition_mode = normalize_transition_mode(req.transition_mode.or(Some(station.transition_mode)))?;
    let autocue_fade_max_ms = req.autocue_fade_max_ms.unwrap_or(station.autocue_fade_max_ms).clamp(0, 15000);
    let loudness_enabled = req.loudness_enabled.unwrap_or(station.loudness_enabled);
    let loudness_target = req.loudness_target.unwrap_or(station.loudness_target).clamp(-30.0, -8.0);

    repository::update_station_fields(
        &db,
        &repository::UpdateStationParams {
            id,
            name,
            description,
            slug,
            prebuffer_bytes,
            played_limit,
            default_fade_ms,
            transition_mode: transition_mode.as_str().to_owned(),
            autocue_fade_max_ms,
            loudness_enabled,
            loudness_target,
        },
    )
    .await?;

    let updated = repository::find_station_by_id(&db, id).await?.ok_or_else(|| {
        tracing::error!("Update succeeded but fetch returned None");
        AppError::internal("".into())
    })?;
    super::stream::sync_streamer_playback_config(&streamers, &updated).await?;
    if (updated.loudness_enabled, updated.loudness_target) != (station.loudness_enabled, station.loudness_target) {
        let _guard = lifecycle.lock(id).await;
        crate::mastering::sync_station(&db, &streamers, id).await?;
    }
    if identity_changed {
        let _guard = lifecycle.lock(id).await;
        crate::mounts::sync_outputs(&db, &streamers, id).await?;
    }

    Ok(Json(updated.into()))
}

pub async fn delete_station(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    State(config): State<Config>,
    Path(id): Path<String>,
) -> Result<StatusCode, AppError> {
    let id = resolve_station_id(&db, &id).await?;
    super::stream::delete_station_lifecycle(&db, &streamers, &lifecycle, &config.music_dir, id).await?;
    crate::live::recordings::delete_station_recordings(std::path::Path::new(&config.recordings_dir), id).await;
    crate::jingles::delete_station_jingles(std::path::Path::new(&config.jingles_dir), id).await;
    crate::stereo_tool::Installation::new(&config.stereo_tool_dir)
        .delete_preset(id)
        .await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn get_station_playlist_m3u(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    State(config): State<Config>,
    Path(station_id): Path<String>,
) -> Result<(StatusCode, [(&'static str, &'static str); 1], String), AppError> {
    let station_id = resolve_station_id(&db, &station_id).await?;
    let station = repository::find_station_by_id(&db, station_id)
        .await?
        .ok_or_else(|| AppError::not_found("Station not found".into()))?;

    let mut playlist = String::from("#EXTM3U\n");
    playlist.push_str(&format!("#EXTINF:-1,{} Stream\n", station.name));
    let mount = encode_path(&station.default_mount.unwrap_or_default());
    let server = crate::icecast::models::public_url(&db, &config).await?;
    playlist.push_str(&format!("{server}{mount}\n"));

    Ok((StatusCode::OK, [("Content-Type", "audio/x-mpegurl")], playlist))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transition_mode_is_validated_before_persistence() {
        assert_eq!(normalize_transition_mode(Some("autocue".to_owned())).unwrap().as_str(), "autocue");
        assert!(matches!(
            normalize_transition_mode(Some("unsupported".to_owned())),
            Err(AppError::BadRequest { message, .. }) if message.contains("transition_mode")
        ));
    }
}
