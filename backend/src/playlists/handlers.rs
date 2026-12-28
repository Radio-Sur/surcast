use std::collections::HashSet;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::api::StreamersMap;
use crate::auth::middleware::AuthUser;
use crate::auth::permissions::{forbidden, Access, Requirement, StationPermission};
use crate::config::Config;
use crate::errors::{AppError, DbResult};
use crate::playlists::models::*;
use crate::playlists::repository;
use crate::playlists::sort::file_name;
use crate::scheduling::validity::Validity;
use crate::songs::artists::by_artist_sql;
use crate::stations::handlers::stream::StationLifecycleLocks;
use crate::stations::queue_repo;

fn build_response(p: &Playlist, count: i64, total_dur: i64) -> PlaylistResponse {
    PlaylistResponse {
        id: p.id,
        mode: p.mode,
        name: p.name.clone(),
        description: p.description.clone(),
        slug: p.slug.clone().unwrap_or_default(),
        song_count: count,
        total_duration_seconds: total_dur,
        created_by: p.created_by,
        created_at: p.created_at,
        updated_at: p.updated_at,
        show: p.show.clone(),
    }
}

/// Any station may play it. Those of demo accounts are never recorded.
fn refresh_shows(streamers: &StreamersMap) {
    let streamers = streamers.lock().unwrap_or_else(|error| error.into_inner());
    streamers.values().for_each(|streamer| streamer.refresh_shows());
}

/// Recordings are files on every station that plays the playlist, so all of them
/// must be within reach. One that nobody plays yet needs a single station.
async fn require_recordings(db: &PgPool, access: &Access, playlist: Option<Uuid>) -> Result<(), AppError> {
    if access.unrestricted {
        return Ok(());
    }
    let stations = match playlist {
        Some(id) => repository::find_stations_playing(db, id).await?,
        None => HashSet::new(),
    };
    let allowed = if stations.is_empty() {
        access.meets_somewhere(Requirement::Station(StationPermission::Recordings))
    } else {
        stations
            .iter()
            .all(|station| access.allows_station(*station, StationPermission::Recordings))
    };
    // The same answer for stations the account must not know about.
    if allowed {
        Ok(())
    } else {
        Err(forbidden())
    }
}

pub async fn list_playlists(
    Extension(auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
) -> Result<Json<Vec<PlaylistResponse>>, AppError> {
    let playlists = repository::find_all_playlists(&db).await?;
    let demo_owners: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM users WHERE role='demo'")
        .fetch_all(&db)
        .await
        .map_err(|e| AppError::internal(e.to_string()))?;

    let mut results = Vec::new();
    for p in playlists {
        let visible = if auth_user.role == crate::auth::models::Role::Demo {
            p.created_by == auth_user.id
        } else {
            !demo_owners.contains(&p.created_by)
        };
        if !visible {
            continue;
        }
        let (count, total_dur) = repository::playlist_song_stats(&db, p.id).await?;
        results.push(build_response(&p, count, total_dur));
    }

    Ok(Json(results))
}

pub async fn create_playlist(
    Extension(user): Extension<AuthUser>,
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    Json(req): Json<CreatePlaylistRequest>,
) -> Result<(StatusCode, Json<PlaylistResponse>), AppError> {
    let id = Uuid::new_v4();
    let description = req.description.unwrap_or_default();
    let slug = slugify(&req.name);
    let show = req.show.apply(&ShowSettings::default());
    show.validate()?;
    if show.record || show.tracklist {
        require_recordings(&db, &access, None).await?;
    }

    repository::insert_playlist(&db, id, &req.name, &description, &slug, user.id, req.mode).await?;
    repository::update_show_settings(&db, id, &show).await?;
    refresh_shows(&streamers);

    let playlist = repository::find_playlist_by_id(&db, id).await?.ok_or_else(|| {
        tracing::error!("Insert succeeded but fetch returned None");
        AppError::internal("".into())
    })?;

    Ok((StatusCode::CREATED, Json(build_response(&playlist, 0, 0))))
}

pub async fn get_playlist(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path(id_or_slug): Path<String>,
) -> Result<Json<PlaylistResponse>, AppError> {
    let id = repository::resolve_playlist_id(&db, &id_or_slug).await?;

    let playlist = repository::find_playlist_by_id(&db, id)
        .await?
        .ok_or_else(|| AppError::not_found("Playlist not found".into()))?;

    let (count, total_dur) = repository::playlist_song_stats(&db, playlist.id).await?;

    Ok(Json(build_response(&playlist, count, total_dur)))
}

pub async fn update_playlist(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    Path(id_or_slug): Path<String>,
    Json(req): Json<UpdatePlaylistRequest>,
) -> Result<Json<PlaylistResponse>, AppError> {
    let id = repository::resolve_playlist_id(&db, &id_or_slug).await?;

    let playlist = repository::find_playlist_by_id(&db, id)
        .await?
        .ok_or_else(|| AppError::not_found("Playlist not found".into()))?;

    let name = req.name.unwrap_or(playlist.name);
    let description = req.description.unwrap_or(playlist.description);
    let slug = slugify(&name);
    let show = req.show.apply(&playlist.show);
    show.validate()?;
    let show_changed = show != playlist.show;
    if show_changed {
        require_recordings(&db, &access, Some(id)).await?;
    }

    repository::update_playlist_fields(&db, id, &name, &description, &slug, req.mode.unwrap_or(playlist.mode)).await?;
    // Otherwise a change somebody else made meanwhile would be taken back.
    if show_changed {
        repository::update_show_settings(&db, id, &show).await?;
    }
    refresh_shows(&streamers);

    let updated = repository::find_playlist_by_id(&db, id).await?.ok_or_else(|| {
        tracing::error!("Update succeeded but fetch returned None");
        AppError::internal("".into())
    })?;

    let (count, total_dur) = repository::playlist_song_stats(&db, updated.id).await?;

    Ok(Json(build_response(&updated, count, total_dur)))
}

/// What would miss the playlist if it were deleted.
pub async fn get_playlist_usage(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    Path(id_or_slug): Path<String>,
) -> Result<Json<PlaylistUsage>, AppError> {
    let id = repository::resolve_playlist_id(&db, &id_or_slug).await?;
    if !repository::playlist_exists(&db, id).await? {
        return Err(AppError::not_found("Playlist not found".into()));
    }
    let (uses, hidden): (Vec<_>, Vec<_>) = repository::find_playlist_uses(&db, id)
        .await?
        .into_iter()
        .partition(|used| access.sees(used.station_id));
    let hidden_stations = hidden.iter().map(|used| used.station_id).collect::<HashSet<_>>().len();
    Ok(Json(PlaylistUsage { uses, hidden_stations }))
}

pub async fn delete_playlist(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    Path(id_or_slug): Path<String>,
) -> Result<StatusCode, AppError> {
    let id = repository::resolve_playlist_id(&db, &id_or_slug).await?;

    let affected = repository::delete_playlist(&db, id).await?;

    if affected == 0 {
        return Err(AppError::not_found("Playlist not found".into()));
    }
    refresh_shows(&streamers);

    Ok(StatusCode::NO_CONTENT)
}

fn build_playlist_song(r: repository::PlaylistSongRow) -> PlaylistSongResponse {
    PlaylistSongResponse {
        id: r.0,
        playlist_id: r.1,
        song_id: r.2,
        position: r.3,
        title: r.4,
        artist: r.5,
        artists: r.12,
        album: r.6,
        duration: r.7,
        has_cover: r.8,
        mime_type: "audio/mpeg".to_string(),
        file_name: file_name(&r.9).to_owned(),
        validity: Validity {
            valid_from: r.10,
            valid_until: r.11,
        },
    }
}

pub async fn list_playlist_songs(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path(id_or_slug): Path<String>,
    Query(params): Query<PaginationParams>,
) -> Result<Json<PaginatedPlaylistSongs>, AppError> {
    let id = repository::resolve_playlist_id(&db, &id_or_slug).await?;

    let exists = repository::playlist_exists(&db, id).await?;
    if !exists {
        return Err(AppError::not_found("Playlist not found".into()));
    }

    let page = params.page.unwrap_or(1).max(1);
    let per_page = params.per_page.unwrap_or(10000).clamp(1, 100000);
    let offset = (page - 1) * per_page;

    let mut conn = db.acquire().await.map_err(|e| AppError::internal(e.to_string()))?;
    let songs = repository::find_playlist_songs_with_details_paginated(&mut conn, id, per_page, offset).await?;
    let total = repository::count_playlist_songs(&mut conn, id).await?;
    let songs = songs.into_iter().map(build_playlist_song).collect();

    Ok(Json(PaginatedPlaylistSongs {
        songs,
        total,
        page,
        per_page,
    }))
}

pub async fn add_playlist_songs(
    Extension(_auth_user): Extension<AuthUser>,
    workspace: Option<Extension<Arc<crate::demo::Workspace>>>,
    State(db): State<PgPool>,
    Path(id_or_slug): Path<String>,
    Json(mut req): Json<AddPlaylistSongsRequest>,
) -> Result<(StatusCode, Json<Vec<PlaylistSongResponse>>), AppError> {
    let id = repository::resolve_playlist_id(&db, &id_or_slug).await?;

    let exists = repository::playlist_exists(&db, id).await?;
    if !exists {
        return Err(AppError::not_found("Playlist not found".into()));
    }

    if let Some(Extension(workspace)) = workspace {
        // Artist/album shortcuts must expand only within the demo's copied library.
        let by_artist = by_artist_sql("songs", "$1");
        for artist in req.artist_names.drain(..) {
            let ids: Vec<Uuid> = sqlx::query_scalar(&format!("SELECT id FROM songs WHERE {by_artist} ORDER BY album,title"))
                .bind(artist)
                .fetch_all(&workspace.db)
                .await
                .map_err(|e| AppError::internal(e.to_string()))?;
            req.song_ids.extend(ids);
        }
        for album in req.album_selectors.drain(..) {
            let ids: Vec<Uuid> = sqlx::query_scalar(&format!("SELECT id FROM songs WHERE {by_artist} AND album=$2 ORDER BY title"))
                .bind(album.artist)
                .bind(album.album)
                .fetch_all(&workspace.db)
                .await
                .map_err(|e| AppError::internal(e.to_string()))?;
            req.song_ids.extend(ids);
        }
    }

    let mut tx = db.begin().await.map_err(|e| AppError::internal(e.to_string()))?;

    let mut pos = repository::compute_max_playlist_position(&mut tx, id).await?;

    for artist_name in &req.artist_names {
        let added = repository::insert_playlist_songs_by_artist(&mut tx, id, artist_name, pos).await?;
        pos += added;
    }

    for sel in &req.album_selectors {
        let added = repository::insert_playlist_songs_by_album(&mut tx, id, &sel.artist, &sel.album, pos).await?;
        pos += added;
    }

    for &song_id in &req.song_ids {
        repository::insert_playlist_song(&mut tx, id, song_id, pos).await?;
        pos += 1;
    }

    let songs = repository::find_playlist_songs_with_details(&mut tx, id).await?;
    let songs = songs.into_iter().map(build_playlist_song).collect();

    tx.commit().await.map_err(|e| AppError::internal(e.to_string()))?;

    Ok((StatusCode::CREATED, Json(songs)))
}

pub async fn remove_playlist_song(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path((id_or_slug, song_id)): Path<(String, Uuid)>,
) -> Result<StatusCode, AppError> {
    let id = repository::resolve_playlist_id(&db, &id_or_slug).await?;

    let mut conn = db.acquire().await.map_err(|e| AppError::internal(e.to_string()))?;
    repository::delete_playlist_song(&mut conn, id, song_id).await?;

    Ok(StatusCode::NO_CONTENT)
}

pub async fn remove_playlist_songs_batch(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path(id_or_slug): Path<String>,
    Json(req): Json<BatchRemovePlaylistSongsRequest>,
) -> Result<StatusCode, AppError> {
    let id = repository::resolve_playlist_id(&db, &id_or_slug).await?;

    let mut conn = db.acquire().await.map_err(|e| AppError::internal(e.to_string()))?;
    repository::delete_playlist_songs_batch(&mut conn, id, &req.song_ids).await?;

    Ok(StatusCode::NO_CONTENT)
}

pub async fn reorder_playlist_songs(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path(id_or_slug): Path<String>,
    Json(req): Json<ReorderPlaylistSongsRequest>,
) -> Result<Json<Vec<PlaylistSongResponse>>, AppError> {
    let id = repository::resolve_playlist_id(&db, &id_or_slug).await?;

    let mut tx = db.begin().await.map_err(|e| AppError::internal(e.to_string()))?;

    repository::reorder_playlist_songs(&mut tx, id, &req.song_ids).await?;

    let songs = repository::find_playlist_songs_with_details(&mut tx, id).await?;
    let songs = songs.into_iter().map(build_playlist_song).collect();

    tx.commit().await.map_err(|e| AppError::internal(e.to_string()))?;

    Ok(Json(songs))
}

pub async fn sort_playlist_songs(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path(id_or_slug): Path<String>,
    Json(req): Json<SortPlaylistSongsRequest>,
) -> Result<Json<Vec<PlaylistSongResponse>>, AppError> {
    let id = repository::resolve_playlist_id(&db, &id_or_slug).await?;
    if !repository::playlist_exists(&db, id).await? {
        return Err(AppError::not_found("Playlist not found".into()));
    }

    let mut tx = db.begin().await.db_error("failed to begin playlist sort")?;
    match req.by {
        PlaylistSortKey::FileName => repository::sort_playlist_songs_by_file_name(&mut tx, id, req.order).await?,
    }
    let songs = repository::find_playlist_songs_with_details(&mut tx, id).await?;
    tx.commit().await.db_error("failed to commit playlist sort")?;

    Ok(Json(songs.into_iter().map(build_playlist_song).collect()))
}

pub async fn add_playlist_to_queue(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(config): State<Config>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Path((playlist_id_or_slug, station_id)): Path<(String, String)>,
) -> Result<(StatusCode, Json<serde_json::Value>), AppError> {
    let playlist_id = repository::resolve_playlist_id(&db, &playlist_id_or_slug).await?;
    let station_id = crate::stations::handlers::resolve_station_id(&db, &station_id).await?;
    let exists = repository::playlist_exists(&db, playlist_id).await?;
    if !exists {
        return Err(AppError::not_found("Playlist not found".into()));
    }

    let song_ids = repository::find_playlist_song_ids(&db, playlist_id).await?;
    queue_repo::trim_consumed_queue_items(&db, station_id).await?;
    queue_repo::insert_queue_items_batch(&db, station_id, &song_ids, Some(playlist_id)).await?;

    for &song_id in &song_ids {
        crate::songs::analysis::spawn_analysis(&db, song_id, station_id, &config.music_dir);
    }

    crate::stations::handlers::sync_streamer_songs(&db, &streamers, &lifecycle, &config.music_dir, station_id, false).await?;

    Ok((StatusCode::CREATED, Json(serde_json::json!({ "added": song_ids.len() as i32 }))))
}
