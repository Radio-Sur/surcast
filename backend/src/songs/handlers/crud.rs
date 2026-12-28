use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use sqlx::PgPool;
use uuid::Uuid;

/// Unlinks the audio file of a deleted song unless another song still plays it
/// (files are shared on forced duplicates). Also drops the scanner tracking
/// row.
pub(super) async fn unlink_song_files(db: &PgPool, config: &Config, song: &crate::songs::models::Song) -> Result<(), AppError> {
    if crate::songs::import::delete_unused_file(db, &config.music_dir, &song.file_path).await? {
        repository::delete_library_file(db, &song.file_path).await?;
    }
    Ok(())
}
use crate::api::StreamersMap;
use crate::auth::middleware::AuthUser;
use crate::auth::permissions::Access;
use crate::config::Config;
use crate::errors::AppError;
use crate::errors::DbResult;
use crate::scheduling::validity;
use crate::songs::artist_lists;
use crate::songs::models::*;
use crate::songs::repository;
use crate::stations::handlers::{sync_station_queues, StationLifecycleLocks};
use std::sync::Arc;

pub async fn list_songs(Extension(access): Extension<Arc<Access>>, State(db): State<PgPool>) -> Result<Json<Vec<SongResponse>>, AppError> {
    let songs = repository::find_all_songs(&db).await?;

    Ok(Json(with_stations(&db, &access, songs).await?))
}

/// The stations with the song in their library, as far as the account may see them.
pub(super) async fn visible_station_ids(db: &PgPool, access: &Access, song_id: Uuid) -> Result<Vec<Uuid>, AppError> {
    let stations = repository::find_station_ids_for_song(db, song_id).await?;
    Ok(stations.into_iter().map(|(id,)| id).filter(|id| access.sees(*id)).collect())
}

async fn with_stations(db: &PgPool, access: &Access, songs: Vec<Song>) -> Result<Vec<SongResponse>, AppError> {
    let ids: Vec<Uuid> = songs.iter().map(|song| song.id).collect();
    let mut stations = repository::find_station_ids_for_songs(db, &ids).await?;
    Ok(songs
        .into_iter()
        .map(|song| {
            let mut ids = stations.remove(&song.id).unwrap_or_default();
            ids.retain(|id| access.sees(*id));
            SongResponse::from((song, ids))
        })
        .collect())
}

/// Lazy library scan: imports files dropped into the music directory
/// (FTP/manual copies), follows renames by content hash and flags deleted
/// files as missing. Fast for steady state (only new/changed files are
/// read); never runs autocue analysis.
pub async fn scan_library_endpoint(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    State(config): State<Config>,
) -> Result<Json<crate::songs::scan::ScanReport>, AppError> {
    let report = crate::songs::scan::scan_library(&db, &config.music_dir, config.lastfm_api_key.as_deref()).await?;
    Ok(Json(report))
}

pub async fn search_songs(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    Query(params): Query<SongSearchParams>,
) -> Result<Json<PaginatedSongs>, AppError> {
    let page = params.page.unwrap_or(1).max(1);
    let per_page = params.per_page.unwrap_or(50).clamp(1, 200);
    let offset = (page - 1) * per_page;

    let songs = repository::find_songs_search(
        &db,
        params.q.as_deref(),
        params.artist.as_deref(),
        params.album.as_deref(),
        per_page,
        offset,
    )
    .await?;

    let total = repository::count_songs_search(&db, params.q.as_deref(), params.artist.as_deref(), params.album.as_deref()).await?;

    let results = with_stations(&db, &access, songs).await?;

    Ok(Json(PaginatedSongs {
        songs: results,
        total,
        page,
        per_page,
    }))
}

pub async fn list_artists(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Query(params): Query<ArtistParams>,
) -> Result<Json<PaginatedArtists>, AppError> {
    let page = params.page.unwrap_or(1).max(1);
    let per_page = params.per_page.unwrap_or(50).clamp(1, 200);
    let offset = (page - 1) * per_page;

    let artists = repository::find_artists(&db, params.q.as_deref(), per_page, offset).await?;
    let total = repository::count_artists(&db, params.q.as_deref()).await?;

    Ok(Json(PaginatedArtists {
        artists,
        total,
        page,
        per_page,
    }))
}

pub async fn count_songs(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Json(req): Json<CountSongsRequest>,
) -> Result<Json<CountSongsResponse>, AppError> {
    let (album_artists, album_names): (Vec<String>, Vec<String>) =
        req.album_selectors.into_iter().map(|sel| (sel.artist, sel.album)).unzip();

    let count = repository::count_songs_by_selectors(&db, &req.artist_names, &album_artists, &album_names, &req.exclude_ids).await?;

    Ok(Json(CountSongsResponse { count }))
}

pub async fn get_song(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    Path(id): Path<Uuid>,
) -> Result<Json<SongResponse>, AppError> {
    let song = repository::find_song_by_id(&db, id)
        .await?
        .ok_or_else(|| AppError::not_found("Song not found".into()))?;

    let station_ids = visible_station_ids(&db, &access, song.id).await?;

    Ok(Json(SongResponse::from((song, station_ids))))
}

pub async fn update_song(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    State(config): State<Config>,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateSongRequest>,
) -> Result<Json<SongResponse>, AppError> {
    let song = repository::find_song_by_id(&db, id)
        .await?
        .ok_or_else(|| AppError::not_found("Song not found".into()))?;

    let artists = req.artists.as_deref().map(artist_lists::check_list).transpose()?;
    let is_same_credit = req.artist.as_ref().is_none_or(|artist| artist.trim() == song.artist.trim());
    let title = req.title.unwrap_or(song.title);
    let artist = req.artist.unwrap_or(song.artist);
    let album = req.album.unwrap_or(song.album);
    let duration = req.duration.unwrap_or(song.duration);

    let dates = req.validity.apply(song.validity);
    dates.check().map_err(validity::invalid)?;

    repository::update_song_fields(&db, id, &title, &artist, &album, duration, dates).await?;
    match artists {
        Some(artists) if !artists.is_empty() => artist_lists::set_by_hand(&db, id, &artists).await?,
        // Not from the file, which may still have the list that is given up.
        Some(_) => artist_lists::split_credit(&db, id).await?,
        None => {
            // Of a credit somebody just wrote, the file knows nothing.
            let music_dir = is_same_credit.then_some(config.music_dir.as_str());
            artist_lists::settle(&db, music_dir, id).await?;
        }
    }

    let updated = repository::find_song_by_id(&db, id).await?.ok_or_else(|| {
        tracing::error!("Update succeeded but fetch returned None");
        AppError::internal("".into())
    })?;

    let station_ids = visible_station_ids(&db, &access, updated.id).await?;

    Ok(Json(SongResponse::from((updated, station_ids))))
}

pub async fn delete_song(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(config): State<Config>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let song = repository::find_song_by_id(&db, id)
        .await?
        .ok_or_else(|| AppError::not_found("Song not found".into()))?;

    // The affected stations come from the deleting transaction itself, never
    // from a snapshot taken before it: it locks the song row, so a concurrent
    // enqueue cannot slip a queue row past the returned set.
    let affected = repository::delete_song_globally(&db, id).await?;

    let cleanup = unlink_song_files(&db, &config, &song).await;

    sync_station_queues(&db, &streamers, &lifecycle, &config.music_dir, affected, true).await?;
    cleanup?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete_songs_batch(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(config): State<Config>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Json(req): Json<BatchDeleteSongsRequest>,
) -> Result<StatusCode, AppError> {
    let songs = sqlx::query_as::<_, crate::songs::models::Song>("SELECT * FROM songs WHERE id = ANY($1)")
        .bind(&req.ids)
        .fetch_all(&db)
        .await
        .db_error("failed to fetch songs for batch delete")?;

    // Same destructive semantics as the single delete: affected stations
    // come from the actually deleted rows, deduplicated by DISTINCT.
    let affected = repository::delete_songs_globally(&db, &req.ids).await?;

    let mut cleanup = Ok(());
    for song in &songs {
        if let Err(error) = unlink_song_files(&db, &config, song).await {
            cleanup = Err(error);
        }
    }

    sync_station_queues(&db, &streamers, &lifecycle, &config.music_dir, affected, true).await?;
    cleanup?;
    Ok(StatusCode::NO_CONTENT)
}
