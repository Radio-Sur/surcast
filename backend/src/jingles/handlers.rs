use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use chrono::Utc;
use sqlx::{PgConnection, PgPool};
use tower_http::services::ServeFile;
use uuid::Uuid;

use super::models::*;
use super::repository;
use super::{deck, pool, upload};
use crate::api::AppState;
use crate::auth::permissions::Access;
use crate::blocks::models::{trim, BlockKind, MAX_NAME_CHARS};
use crate::blocks::plan::Content;
use crate::blocks::queue::{insert_manual, reset_rule};
use crate::blocks::{find_station, repository as rules, sync_station, InsertedBlock};
use crate::errors::{AppError, DbResult};
use crate::playlists::access::check_use;
use crate::scheduling::validity::air_date;
use crate::stations::handlers::stream::check_insert;
use crate::stations::queue_repo::begin_queue_change;

fn check_name(name: &mut String) -> Result<(), AppError> {
    trim(name);
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        return Err(AppError::bad_request("name must have 1-255 characters".into()));
    }
    Ok(())
}

// ---------------------------------------------------------------
// Sets
// ---------------------------------------------------------------

pub async fn list_sets(State(db): State<PgPool>, Path(station): Path<String>) -> Result<Json<Vec<JingleSet>>, AppError> {
    let station_id = find_station(&db, &station).await?;
    Ok(Json(repository::list_sets(&db, station_id).await?))
}

pub async fn create_set(
    State(db): State<PgPool>,
    Path(station): Path<String>,
    Json(mut request): Json<SaveSetRequest>,
) -> Result<(StatusCode, Json<JingleSet>), AppError> {
    let station_id = find_station(&db, &station).await?;
    check_name(&mut request.name)?;
    let set_id = repository::insert_set(&db, station_id, &request).await?;
    Ok((StatusCode::CREATED, Json(repository::find_set(&db, station_id, set_id).await?)))
}

pub async fn update_set(
    State(state): State<AppState>,
    Path((station, set_id)): Path<(String, Uuid)>,
    Json(mut request): Json<SaveSetRequest>,
) -> Result<Json<JingleSet>, AppError> {
    let station_id = find_station(&state.db, &station).await?;
    check_name(&mut request.name)?;
    let mut tx = begin_queue_change(&state.db, station_id).await?;
    repository::update_set(&mut tx, station_id, set_id, &request).await?;
    tx.commit().await.db_error("failed to commit a jingle set")?;
    // Queued jingles show the name of the set and follow its other settings.
    sync_station(&state, station_id).await?;
    Ok(Json(repository::find_set(&state.db, station_id, set_id).await?))
}

pub async fn delete_set(State(state): State<AppState>, Path((station, set_id)): Path<(String, Uuid)>) -> Result<StatusCode, AppError> {
    let station_id = find_station(&state.db, &station).await?;
    let mut tx = begin_queue_change(&state.db, station_id).await?;
    let files = repository::delete_set(&mut tx, station_id, set_id).await?;
    tx.commit().await.db_error("failed to commit the deletion of a jingle set")?;
    upload::finish_deletion(state, station_id, files).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn order_jingles(
    State(db): State<PgPool>,
    Path((station, set_id)): Path<(String, Uuid)>,
    Json(request): Json<OrderRequest>,
) -> Result<Json<JingleSet>, AppError> {
    let station_id = find_station(&db, &station).await?;
    let mut tx = db.begin().await.db_error("failed to begin ordering jingles")?;
    repository::order_jingles(&mut tx, station_id, set_id, &request.jingle_ids).await?;
    tx.commit().await.db_error("failed to commit the order of jingles")?;
    Ok(Json(repository::find_set(&db, station_id, set_id).await?))
}

// ---------------------------------------------------------------
// Jingles
// ---------------------------------------------------------------

pub async fn update_jingle(
    State(state): State<AppState>,
    Path((station, jingle_id)): Path<(String, Uuid)>,
    Json(mut request): Json<UpdateJingleRequest>,
) -> Result<Json<Jingle>, AppError> {
    let station_id = find_station(&state.db, &station).await?;
    if let Some(name) = &mut request.name {
        check_name(name)?;
    }
    let mut tx = begin_queue_change(&state.db, station_id).await?;
    let jingle = repository::update_jingle(&mut tx, station_id, jingle_id, &request).await?;
    tx.commit().await.db_error("failed to commit a jingle")?;
    sync_station(&state, station_id).await?;
    Ok(Json(jingle))
}

pub async fn delete_jingle(
    State(state): State<AppState>,
    Path((station, jingle_id)): Path<(String, Uuid)>,
) -> Result<StatusCode, AppError> {
    let station_id = find_station(&state.db, &station).await?;
    let mut tx = begin_queue_change(&state.db, station_id).await?;
    let file = repository::delete_jingle(&mut tx, station_id, jingle_id).await?;
    tx.commit().await.db_error("failed to commit the deletion of a jingle")?;
    upload::finish_deletion(state, station_id, vec![file]).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn serve_jingle(
    State(db): State<PgPool>,
    Path((station, jingle_id)): Path<(String, Uuid)>,
    request: Request,
) -> Result<Response, AppError> {
    let station_id = find_station(&db, &station).await?;
    let mut connection = db.acquire().await.db_error("failed to acquire connection")?;
    let (path, mime_type) = repository::find_file(&mut connection, station_id, jingle_id).await?;
    drop(connection);
    send_audio(path, &mime_type, request).await
}

/// Answers with a stored file, whole or in part.
pub(crate) async fn send_audio(path: PathBuf, mime_type: &str, request: Request) -> Result<Response, AppError> {
    let mime = mime_type
        .parse()
        .map_err(|_| AppError::internal(format!("invalid type {mime_type}")))?;
    // Takes care of ranges and of conditional requests.
    let response = ServeFile::new_with_mime(path, &mime)
        .try_call(request)
        .await
        .map_err(|error| AppError::internal(format!("Failed to read a jingle: {error}")))?;
    if response.status() == StatusCode::NOT_FOUND {
        return Err(AppError::not_found("The audio file is gone".into()));
    }
    Ok(response.map(Body::new).into_response())
}

pub async fn queue_jingle(
    State(state): State<AppState>,
    Path(station): Path<String>,
    Json(mut request): Json<QueueJingleRequest>,
) -> Result<(StatusCode, Json<InsertedBlock>), AppError> {
    let station_id = find_station(&state.db, &station).await?;
    if let Some((item_id, placement)) = check_insert(&state.streamers, station_id, &request.play, request.queue_item_id).await? {
        (request.queue_item_id, request.placement) = (Some(item_id), Some(placement));
    }
    let mut tx = begin_queue_change(&state.db, station_id).await?;
    let jingle = match (request.jingle_id, request.set_id) {
        (Some(jingle_id), None) => repository::take_jingle(&mut tx, station_id, jingle_id).await?,
        (None, Some(set_id)) => {
            repository::lock_set(&mut tx, station_id, set_id).await?;
            pool::take_next(&mut tx, station_id, set_id, air_date(Utc::now()))
                .await?
                .ok_or_else(|| AppError::conflict("The set has no enabled jingle".into()).with_code("JINGLE_SET_EMPTY"))?
        }
        _ => return Err(AppError::bad_request("Give either jingle_id or set_id".into())),
    };
    let id = insert_manual(
        &mut tx,
        station_id,
        request.queue_item_id,
        request.placement,
        request.play,
        Content::Jingle(jingle),
    )
    .await?;
    tx.commit().await.db_error("failed to commit a queued jingle")?;
    sync_station(&state, station_id).await?;
    Ok((StatusCode::CREATED, Json(InsertedBlock { id })))
}

// ---------------------------------------------------------------
// Deck
// ---------------------------------------------------------------

pub(super) async fn play_on_deck(
    State(state): State<AppState>,
    Path(station): Path<String>,
    Json(request): Json<deck::PlayJingle>,
) -> Result<StatusCode, AppError> {
    let station_id = find_station(&state.db, &station).await?;
    deck::play(&state, station_id, request).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn stop_deck(State(state): State<AppState>, Path(station): Path<String>) -> Result<StatusCode, AppError> {
    let station_id = find_station(&state.db, &station).await?;
    deck::stop(&state, station_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------
// Rules
// ---------------------------------------------------------------

fn rule_invalid(message: impl Into<String>) -> AppError {
    AppError::bad_request(message.into()).with_code("JINGLE_RULE_INVALID")
}

fn rule_not_found() -> AppError {
    AppError::not_found("Jingle rule not found".into())
}

/// Keeps the set until the rule is saved.
async fn check_rule(conn: &mut PgConnection, station_id: Uuid, request: &mut SaveRuleRequest) -> Result<(), AppError> {
    request.settings.normalize().map_err(rule_invalid)?;
    repository::lock_set(&mut *conn, station_id, request.set_id)
        .await
        .map_err(|error| match error {
            AppError::NotFound { .. } => rule_invalid("set_id does not exist"),
            other => other,
        })?;
    if let Some(playlist_id) = request.settings.playlist_id {
        rules::find_playlist_ordered(conn, playlist_id)
            .await?
            .ok_or_else(|| rule_invalid("playlist_id does not exist"))?;
    }
    Ok(())
}

pub async fn list_rules(State(db): State<PgPool>, Path(station): Path<String>) -> Result<Json<Vec<JingleRule>>, AppError> {
    let station_id = find_station(&db, &station).await?;
    Ok(Json(repository::list_rules(&db, station_id).await?))
}

pub async fn create_rule(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    Path(station): Path<String>,
    Json(mut request): Json<SaveRuleRequest>,
) -> Result<(StatusCode, Json<JingleRule>), AppError> {
    let station_id = find_station(&db, &station).await?;
    check_use(&db, &access, station_id, request.settings.playlist_id).await?;
    let mut tx = db.begin().await.db_error("failed to begin saving a jingle rule")?;
    check_rule(&mut tx, station_id, &mut request).await?;
    let created = repository::insert_rule(&mut tx, station_id, &request).await?;
    tx.commit().await.db_error("failed to commit a jingle rule")?;
    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn update_rule(
    Extension(access): Extension<Arc<Access>>,
    State(state): State<AppState>,
    Path((station, rule_id)): Path<(String, Uuid)>,
    Json(mut request): Json<SaveRuleRequest>,
) -> Result<Json<JingleRule>, AppError> {
    let station_id = find_station(&state.db, &station).await?;
    check_use(&state.db, &access, station_id, request.settings.playlist_id).await?;
    let mut tx = begin_queue_change(&state.db, station_id).await?;
    if !rules::rule_exists(&mut tx, BlockKind::Jingle, station_id, rule_id).await? {
        return Err(rule_not_found());
    }
    check_rule(&mut tx, station_id, &mut request).await?;
    reset_rule(&mut tx, BlockKind::Jingle, rule_id).await?;
    let updated = repository::update_rule(&mut tx, rule_id, &request)
        .await?
        .ok_or_else(rule_not_found)?;
    tx.commit().await.db_error("failed to commit a jingle rule")?;
    sync_station(&state, station_id).await?;
    Ok(Json(updated))
}

pub async fn delete_rule(State(state): State<AppState>, Path((station, rule_id)): Path<(String, Uuid)>) -> Result<StatusCode, AppError> {
    let station_id = find_station(&state.db, &station).await?;
    let mut tx = begin_queue_change(&state.db, station_id).await?;
    if !rules::rule_exists(&mut tx, BlockKind::Jingle, station_id, rule_id).await? {
        return Err(rule_not_found());
    }
    reset_rule(&mut tx, BlockKind::Jingle, rule_id).await?;
    rules::delete_rule(&mut tx, BlockKind::Jingle, rule_id).await?;
    tx.commit().await.db_error("failed to commit the deletion of a jingle rule")?;
    sync_station(&state, station_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::blocks::models::PlaySettings;
    use crate::events::testsupport::{state, station, user};
    use crate::stations::handlers::stream::tests::recording_streamer;
    use crate::streamer::testsupport::RecordingPipeline;
    use crate::test_db::run_with_test_db;

    #[tokio::test]
    async fn what_a_running_station_has_queued_follows_the_mark_of_its_set() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let state = state(db, "/tmp");
            let station_id = station(db, "Radio", user(db, "owner", "user").await).await;
            let set_id: Uuid = sqlx::query_scalar(
                "WITH jingles AS (INSERT INTO station_jingle_sets (station_id, name) VALUES ($1, 'Idents') RETURNING id)
                 INSERT INTO station_jingles (set_id, name, file_path, duration_ms) SELECT id, 'J', '/dev/null', 4000 FROM jingles
                 RETURNING set_id",
            )
            .bind(station_id)
            .fetch_one(db)
            .await
            .unwrap();
            let (streamer, _keepalive) = recording_streamer(db, station_id, Arc::new(RecordingPipeline::new())).await;
            state.streamers.lock().unwrap().insert(station_id, streamer.clone());
            let mut queued = Vec::new();
            for _ in 0..2 {
                let request = QueueJingleRequest {
                    jingle_id: None,
                    set_id: Some(set_id),
                    queue_item_id: None,
                    placement: None,
                    play: PlaySettings::default(),
                };
                let (_, Json(block)) = queue_jingle(State(state.clone()), Path(station_id.to_string()), Json(request))
                    .await
                    .unwrap();
                queued.push(block.id);
            }
            streamer.play().await.unwrap();
            let is_kept = || streamer.song_info(queued[1]).unwrap().keep_in_recordings;
            assert!(!is_kept());

            let request = SaveSetRequest {
                name: "Idents".into(),
                playback_order: PlaybackOrder::Shuffle,
                show_title: false,
                keep_in_recordings: true,
            };
            let Json(saved) = update_set(State(state.clone()), Path((station_id.to_string(), set_id)), Json(request))
                .await
                .unwrap();
            assert!(saved.keep_in_recordings);
            assert!(is_kept());
            streamer.shutdown().await;
        })
        .await;
    }
}
