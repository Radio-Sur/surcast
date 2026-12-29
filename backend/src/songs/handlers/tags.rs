//! Covers and tags in the files of songs.

use std::sync::Arc;

use axum::extract::multipart::MultipartError;
use axum::extract::{DefaultBodyLimit, Multipart, Path, State};
use axum::http::StatusCode;
use axum::routing::{post, put};
use axum::{Extension, Json, Router};
use sqlx::PgPool;
use uuid::Uuid;

use super::crud::visible_station_ids;
use crate::api::{AppState, StreamersMap};
use crate::auth::permissions::Access;
use crate::config::Config;
use crate::errors::{AppError, DbResult};
use crate::songs::models::SongResponse;
use crate::songs::repository;
use crate::songs::tagging::{self, cover_too_large, Change, Cover, MAX_COVER_BYTES};
use crate::stations::handlers::{find_streamer, for_each_station, StationLifecycleLocks};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/songs/{id}/cover",
            put(set_cover)
                .delete(remove_cover)
                // Leaves room for the other parts of the form.
                .layer(DefaultBodyLimit::max(MAX_COVER_BYTES + 64 * 1024)),
        )
        .route("/api/songs/{id}/tags", post(write_tags))
}

async fn set_cover(
    Extension(access): Extension<Arc<Access>>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    multipart: Multipart,
) -> Result<Json<SongResponse>, AppError> {
    let cover = Cover::new(receive(multipart).await?)?;
    change_cover(&state, &access, id, Some(cover)).await
}

async fn remove_cover(
    Extension(access): Extension<Arc<Access>>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<SongResponse>, AppError> {
    change_cover(&state, &access, id, None).await
}

async fn write_tags(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    State(config): State<Config>,
    Path(id): Path<Uuid>,
) -> Result<Json<SongResponse>, AppError> {
    tagging::rewrite(&db, &config.music_dir, id, Change::Tags).await?;
    song_response(&db, &access, id).await
}

/// The part `file` of the form.
async fn receive(mut multipart: Multipart) -> Result<Vec<u8>, AppError> {
    while let Some(mut field) = multipart.next_field().await.map_err(upload_error)? {
        if field.name() != Some("file") {
            continue;
        }
        let mut data = Vec::new();
        while let Some(chunk) = field.chunk().await.map_err(upload_error)? {
            data.extend_from_slice(&chunk);
            if data.len() > MAX_COVER_BYTES {
                return Err(cover_too_large());
            }
        }
        return Ok(data);
    }
    Err(AppError::bad_request("No file provided".into()))
}

fn upload_error(error: MultipartError) -> AppError {
    if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
        cover_too_large()
    } else {
        AppError::bad_request(format!("Invalid multipart: {error}"))
    }
}

async fn change_cover(state: &AppState, access: &Access, id: Uuid, cover: Option<Cover>) -> Result<Json<SongResponse>, AppError> {
    let songs = tagging::rewrite(&state.db, &state.config.music_dir, id, Change::Cover(cover)).await?;
    show_in_queues(&state.db, &state.streamers, &state.lifecycle, &songs).await;
    song_response(&state.db, access, id).await
}

async fn song_response(db: &PgPool, access: &Access, id: Uuid) -> Result<Json<SongResponse>, AppError> {
    let song = repository::find_song_by_id(db, id)
        .await?
        .ok_or_else(|| AppError::not_found("Song not found".into()))?;
    let stations = visible_station_ids(db, access, id).await?;
    Ok(Json(SongResponse::from((song, stations))))
}

/// Sends the queues with these songs to the panel again: they tell which songs
/// have a cover. Nothing changes for the stations themselves, and the cover is
/// saved already, so a failure is only logged.
async fn show_in_queues(db: &PgPool, streamers: &StreamersMap, lifecycle: &StationLifecycleLocks, songs: &[Uuid]) {
    let stations: Result<Vec<Uuid>, AppError> = sqlx::query_scalar("SELECT DISTINCT station_id FROM station_queue WHERE song_id = ANY($1)")
        .bind(songs)
        .fetch_all(db)
        .await
        .db_error("failed to find queues with a changed cover");
    let stations = match stations {
        Ok(stations) => stations,
        Err(error) => {
            tracing::warn!(%error, "queues do not show the changed cover yet");
            return;
        }
    };
    let shown = for_each_station(stations, "showing a changed cover in the queue", |station_id| {
        let streamer = find_streamer(streamers, station_id);
        if streamer.is_none() {
            lifecycle.notify_queue_changed(station_id);
        }
        async move {
            match streamer {
                Some(streamer) => streamer
                    .push_queue_update()
                    .await
                    .map_err(|error| AppError::internal(error.to_string())),
                None => Ok(()),
            }
        }
    });
    let _ = shown.await;
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::events::testsupport::{station, user};
    use crate::stations::handlers::stream::tests::recording_streamer;
    use crate::stations::handlers::stream::StationEvent;
    use crate::streamer::testsupport::RecordingPipeline;
    use crate::test_db::run_with_test_db;

    #[tokio::test]
    async fn a_changed_cover_is_shown_beside_a_station_that_hangs() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let owner = user(db, "owner", "user").await;
            let song: Uuid = sqlx::query_scalar("INSERT INTO songs (title, duration, file_path) VALUES ('A', 30, 'a.mp3') RETURNING id")
                .fetch_one(db)
                .await
                .unwrap();
            for name in ["One", "Two"] {
                sqlx::query("INSERT INTO station_queue (station_id, song_id, position) VALUES ($1, $2, 0)")
                    .bind(station(db, name, owner).await)
                    .bind(song)
                    .execute(db)
                    .await
                    .unwrap();
            }
            // In the order of `show_in_queues`: the first one hangs.
            let stations: Vec<Uuid> = sqlx::query_scalar("SELECT DISTINCT station_id FROM station_queue WHERE song_id = ANY($1)")
                .bind(vec![song])
                .fetch_all(db)
                .await
                .unwrap();
            let (stuck, other) = (stations[0], stations[1]);
            let (streamer, _events) = recording_streamer(db, stuck, Arc::new(RecordingPipeline::new())).await;
            let mut queue = streamer.subscribe_queue();
            let streamers = StreamersMap::default();
            streamers.lock().unwrap().insert(stuck, streamer.clone());
            let lifecycle = Arc::new(StationLifecycleLocks::default());
            let mut notifications = lifecycle.subscribe_notifications();

            // The streamer cannot read the songs of its queue.
            let mut lock = db.begin().await.unwrap();
            sqlx::query("LOCK TABLE songs IN ACCESS EXCLUSIVE MODE")
                .execute(&mut *lock)
                .await
                .unwrap();
            let show = tokio::spawn({
                let (db, streamers, lifecycle) = (db.clone(), streamers.clone(), lifecycle.clone());
                async move { show_in_queues(&db, &streamers, &lifecycle, &[song]).await }
            });
            let told = tokio::time::timeout(Duration::from_secs(5), notifications.recv()).await;
            assert_eq!(
                told.expect("nobody waits for the first"),
                Ok(StationEvent::Queue { station_id: other })
            );
            assert!(!show.is_finished());

            lock.rollback().await.unwrap();
            show.await.unwrap();
            assert!(queue.recv().await.unwrap().contains(&song.to_string()));
            streamer.shutdown().await;
        })
        .await;
    }
}
