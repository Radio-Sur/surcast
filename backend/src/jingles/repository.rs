use std::path::{Path, PathBuf};

use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::models::{Jingle, JingleRule, JingleSet, SaveRuleRequest, SaveSetRequest, UpdateJingleRequest};
use crate::blocks::models::BlockKind;
use crate::blocks::plan;
use crate::blocks::repository as rules;
use crate::errors::{AppError, DbResult};
use crate::scheduling::validity;
use crate::songs::analysis::ClipAnalysis;
use crate::songs::handlers::mime_from_ext;

pub(super) fn set_not_found() -> AppError {
    AppError::not_found("Jingle set not found".into())
}

pub(super) fn jingle_not_found() -> AppError {
    AppError::not_found("Jingle not found".into())
}

fn set_error(error: sqlx::Error) -> AppError {
    match error.as_database_error() {
        Some(cause) if cause.is_unique_violation() => {
            AppError::conflict("This station already has a jingle set with this name".into()).with_code("JINGLE_SET_NAME_TAKEN")
        }
        _ => Err::<(), _>(error).db_error("failed to save a jingle set").unwrap_err(),
    }
}

/// All sets of a station, or only one of them. Those that hold the spots of a
/// campaign belong to [`crate::campaigns`].
async fn fetch_sets(db: &PgPool, station_id: Uuid, set_id: Option<Uuid>) -> Result<Vec<JingleSet>, AppError> {
    let mut sets: Vec<JingleSet> = sqlx::query_as(
        "SELECT * FROM station_jingle_sets WHERE station_id = $1 AND campaign_id IS NULL AND ($2::uuid IS NULL OR id = $2)
         ORDER BY LOWER(name), id",
    )
    .bind(station_id)
    .bind(set_id)
    .fetch_all(db)
    .await
    .db_error("failed to list jingle sets")?;
    let set_ids: Vec<Uuid> = sets.iter().map(|set| set.id).collect();
    let jingles: Vec<Jingle> = sqlx::query_as("SELECT * FROM station_jingles WHERE set_id = ANY($1) ORDER BY position, created_at, id")
        .bind(&set_ids)
        .fetch_all(db)
        .await
        .db_error("failed to list jingles")?;
    for jingle in jingles {
        if let Some(set) = sets.iter_mut().find(|set| set.id == jingle.set_id) {
            set.jingles.push(jingle);
        }
    }
    Ok(sets)
}

pub async fn list_sets(db: &PgPool, station_id: Uuid) -> Result<Vec<JingleSet>, AppError> {
    fetch_sets(db, station_id, None).await
}

pub async fn find_set(db: &PgPool, station_id: Uuid, set_id: Uuid) -> Result<JingleSet, AppError> {
    fetch_sets(db, station_id, Some(set_id)).await?.pop().ok_or_else(set_not_found)
}

pub async fn insert_set(db: impl sqlx::PgExecutor<'_>, station_id: Uuid, request: &SaveSetRequest) -> Result<Uuid, AppError> {
    sqlx::query_scalar(
        "INSERT INTO station_jingle_sets (station_id, name, playback_order, show_title, keep_in_recordings)
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(station_id)
    .bind(&request.name)
    .bind(request.playback_order)
    .bind(request.show_title)
    .bind(request.keep_in_recordings)
    .fetch_one(db)
    .await
    .map_err(set_error)
}

/// A set that plays in another order starts over.
pub async fn update_set(conn: &mut PgConnection, station_id: Uuid, set_id: Uuid, request: &SaveSetRequest) -> Result<(), AppError> {
    lock_set(&mut *conn, station_id, set_id).await?;
    sqlx::query(
        "UPDATE station_jingles j SET played_in_cycle = false FROM station_jingle_sets s
         WHERE s.id = $1 AND j.set_id = s.id AND s.playback_order <> $2",
    )
    .bind(set_id)
    .bind(request.playback_order)
    .execute(&mut *conn)
    .await
    .db_error("failed to restart a jingle set")?;
    sqlx::query(
        "UPDATE station_jingle_sets SET name = $2, playback_order = $3, show_title = $4, keep_in_recordings = $5, updated_at = NOW()
         WHERE id = $1",
    )
    .bind(set_id)
    .bind(&request.name)
    .bind(request.playback_order)
    .bind(request.show_title)
    .bind(request.keep_in_recordings)
    .execute(conn)
    .await
    .map_err(set_error)?;
    Ok(())
}

/// Keeps the set, and the positions in it, as they are until the commit.
pub async fn lock_set(conn: &mut PgConnection, station_id: Uuid, set_id: Uuid) -> Result<(), AppError> {
    sqlx::query("SELECT 1 FROM station_jingle_sets WHERE id = $1 AND station_id = $2 AND campaign_id IS NULL FOR UPDATE")
        .bind(set_id)
        .bind(station_id)
        .fetch_optional(conn)
        .await
        .db_error("failed to lock a jingle set")?
        .map(drop)
        .ok_or_else(set_not_found)
}

/// Deletes a set with its jingles and rules. Expects `lock_station_queue`;
/// returns the files to delete.
pub async fn delete_set(conn: &mut PgConnection, station_id: Uuid, set_id: Uuid) -> Result<Vec<PathBuf>, AppError> {
    lock_set(&mut *conn, station_id, set_id).await?;
    let jingles: Vec<(Uuid, String)> = sqlx::query_as("SELECT id, file_path FROM station_jingles WHERE set_id = $1")
        .bind(set_id)
        .fetch_all(&mut *conn)
        .await
        .db_error("failed to list the jingles of a set")?;
    let (ids, files): (Vec<Uuid>, Vec<String>) = jingles.into_iter().unzip();
    remove_from_queue(&mut *conn, &ids).await?;
    sqlx::query("DELETE FROM station_jingle_sets WHERE id = $1")
        .bind(set_id)
        .execute(conn)
        .await
        .db_error("failed to delete a jingle set")?;
    Ok(files.into_iter().map(PathBuf::from).collect())
}

/// Also takes the one on air out of the queue; it plays to its end like a
/// removed song.
pub(crate) async fn remove_from_queue(conn: &mut PgConnection, jingle_ids: &[Uuid]) -> Result<(), AppError> {
    sqlx::query("DELETE FROM station_queue sq USING jingle_blocks b WHERE b.queue_item_id = sq.id AND b.jingle_id = ANY($1)")
        .bind(jingle_ids)
        .execute(conn)
        .await
        .db_error("failed to remove jingles from the queue")?;
    Ok(())
}

/// `ids` must be all jingles of the set.
pub async fn order_jingles(conn: &mut PgConnection, station_id: Uuid, set_id: Uuid, ids: &[Uuid]) -> Result<(), AppError> {
    lock_set(&mut *conn, station_id, set_id).await?;
    let is_complete: bool = sqlx::query_scalar(
        "SELECT cardinality($2::uuid[]) = COUNT(*) AND COUNT(*) FILTER (WHERE id = ANY($2)) = COUNT(*) FROM station_jingles WHERE set_id = $1",
    )
    .bind(set_id)
    .bind(ids)
    .fetch_one(&mut *conn)
    .await
    .db_error("failed to compare jingles")?;
    if !is_complete {
        return Err(AppError::bad_request("jingle_ids must list every jingle of the set once".into()));
    }
    sqlx::query(
        "UPDATE station_jingles j SET position = item.ord::int - 1
         FROM unnest($1::uuid[]) WITH ORDINALITY AS item(id, ord) WHERE j.id = item.id",
    )
    .bind(ids)
    .execute(conn)
    .await
    .db_error("failed to order jingles")?;
    Ok(())
}

/// A decoded file on disk.
pub struct NewJingle {
    pub id: Uuid,
    pub name: String,
    pub file_path: String,
    pub file_size: i64,
    pub mime_type: &'static str,
    pub duration_ms: i32,
    pub cue_in: f64,
    /// 0 for the end of the file.
    pub cue_out: f64,
    pub loudness: Option<f32>,
    pub true_peak_db: Option<f32>,
}

impl NewJingle {
    pub(crate) fn new(id: Uuid, name: String, path: &Path, bytes: u64, clip: &ClipAnalysis) -> Self {
        let file_path = path.to_string_lossy().into_owned();
        Self {
            id,
            name,
            mime_type: mime_from_ext(&file_path),
            file_path,
            file_size: bytes as i64,
            duration_ms: (clip.duration * 1000.0).round() as i32,
            cue_in: clip.cue_in,
            cue_out: clip.cue_out.unwrap_or(0.0),
            loudness: clip.loudness,
            true_peak_db: clip.true_peak_db,
        }
    }
}

/// Appends a jingle to a set, or a spot to the set of a campaign.
pub async fn insert_jingle(db: &PgPool, station_id: Uuid, set_id: Uuid, jingle: &NewJingle) -> Result<Jingle, AppError> {
    let mut tx = db.begin().await.db_error("failed to begin saving a jingle")?;
    let stored = insert_jingle_in(&mut tx, station_id, set_id, jingle).await?;
    tx.commit().await.db_error("failed to commit a jingle")?;
    Ok(stored)
}

/// [`insert_jingle`] for a transaction of the caller.
pub(crate) async fn insert_jingle_in(
    conn: &mut PgConnection,
    station_id: Uuid,
    set_id: Uuid,
    jingle: &NewJingle,
) -> Result<Jingle, AppError> {
    sqlx::query("SELECT 1 FROM station_jingle_sets WHERE id = $1 AND station_id = $2 FOR UPDATE")
        .bind(set_id)
        .bind(station_id)
        .fetch_optional(&mut *conn)
        .await
        .db_error("failed to lock a jingle set")?
        .ok_or_else(set_not_found)?;
    sqlx::query_as(
        "INSERT INTO station_jingles (id, set_id, name, position, file_path, file_size, mime_type, duration_ms, cue_in, cue_out,
                                      loudness, true_peak_db)
         SELECT $1, $2, $3, COALESCE(MAX(position) + 1, 0), $4, $5, $6, $7, $8, $9, $10, $11 FROM station_jingles WHERE set_id = $2
         RETURNING *",
    )
    .bind(jingle.id)
    .bind(set_id)
    .bind(&jingle.name)
    .bind(&jingle.file_path)
    .bind(jingle.file_size)
    .bind(jingle.mime_type)
    .bind(jingle.duration_ms)
    .bind(jingle.cue_in)
    .bind(jingle.cue_out)
    .bind(jingle.loudness)
    .bind(jingle.true_peak_db)
    .fetch_one(conn)
    .await
    .db_error("failed to save a jingle")
}

pub async fn update_jingle(
    conn: &mut PgConnection,
    station_id: Uuid,
    jingle_id: Uuid,
    request: &UpdateJingleRequest,
) -> Result<Jingle, AppError> {
    if let Some(set_id) = request.set_id {
        lock_set(&mut *conn, station_id, set_id).await?;
    }
    // In a new set it has not been played yet.
    let validity = &request.validity;
    let jingle: Jingle = sqlx::query_as(
        "UPDATE station_jingles j
         SET name = COALESCE($3, j.name), enabled = COALESCE($4, j.enabled), set_id = target.set_id,
             position = CASE WHEN target.set_id = j.set_id THEN j.position
                             ELSE (SELECT COALESCE(MAX(position) + 1, 0) FROM station_jingles WHERE set_id = target.set_id) END,
             played_in_cycle = j.played_in_cycle AND target.set_id = j.set_id,
             valid_from = CASE WHEN $6 THEN $7 ELSE j.valid_from END, valid_until = CASE WHEN $8 THEN $9 ELSE j.valid_until END
         FROM (SELECT j.id, COALESCE($5, j.set_id) AS set_id FROM station_jingles j JOIN station_jingle_sets s ON s.id = j.set_id
               WHERE j.id = $1 AND s.station_id = $2 AND s.campaign_id IS NULL) target
         WHERE j.id = target.id
         RETURNING j.*",
    )
    .bind(jingle_id)
    .bind(station_id)
    .bind(&request.name)
    .bind(request.enabled)
    .bind(request.set_id)
    .bind(validity.valid_from.is_some())
    .bind(validity.valid_from.flatten())
    .bind(validity.valid_until.is_some())
    .bind(validity.valid_until.flatten())
    .fetch_optional(conn)
    .await
    .db_error("failed to update a jingle")?
    .ok_or_else(jingle_not_found)?;
    // The caller rolls back.
    jingle.validity.check().map_err(validity::invalid)?;
    Ok(jingle)
}

/// Expects `lock_station_queue`; returns the file to delete.
pub async fn delete_jingle(conn: &mut PgConnection, station_id: Uuid, jingle_id: Uuid) -> Result<PathBuf, AppError> {
    let (file, _) = find_file(&mut *conn, station_id, jingle_id).await?;
    remove_from_queue(&mut *conn, &[jingle_id]).await?;
    sqlx::query("DELETE FROM station_jingles WHERE id = $1")
        .bind(jingle_id)
        .execute(conn)
        .await
        .db_error("failed to delete a jingle")?;
    Ok(file)
}

/// The file of a jingle and its type.
pub async fn find_file(conn: &mut PgConnection, station_id: Uuid, jingle_id: Uuid) -> Result<(PathBuf, String), AppError> {
    let file: Option<(String, String)> = sqlx::query_as(
        "SELECT j.file_path, j.mime_type FROM station_jingles j JOIN station_jingle_sets s ON s.id = j.set_id
         WHERE j.id = $1 AND s.station_id = $2 AND s.campaign_id IS NULL",
    )
    .bind(jingle_id)
    .bind(station_id)
    .fetch_optional(conn)
    .await
    .db_error("failed to find a jingle")?;
    let (path, mime_type) = file.ok_or_else(jingle_not_found)?;
    Ok((path.into(), mime_type))
}

/// A jingle chosen by hand, even a disabled one. The order of its set goes on
/// as if it had not been played. Expects `lock_station_queue`.
pub async fn take_jingle(conn: &mut PgConnection, station_id: Uuid, jingle_id: Uuid) -> Result<plan::Jingle, AppError> {
    let duration_ms: Option<i32> = sqlx::query_scalar(
        "UPDATE station_jingles j SET last_queued_at = NOW() FROM station_jingle_sets s
         WHERE s.id = j.set_id AND j.id = $1 AND s.station_id = $2 AND s.campaign_id IS NULL RETURNING j.duration_ms",
    )
    .bind(jingle_id)
    .bind(station_id)
    .fetch_optional(conn)
    .await
    .db_error("failed to choose a jingle")?;
    Ok(plan::Jingle {
        id: jingle_id,
        duration_ms: duration_ms.ok_or_else(jingle_not_found)?,
    })
}

/// Oldest first, the order blocks are stacked in.
pub async fn list_rules(db: &PgPool, station_id: Uuid) -> Result<Vec<JingleRule>, AppError> {
    sqlx::query_as("SELECT * FROM station_jingle_rules WHERE station_id = $1 ORDER BY created_at, id")
        .bind(station_id)
        .fetch_all(db)
        .await
        .db_error("failed to list jingle rules")
}

async fn find_rule(conn: &mut PgConnection, id: Uuid) -> Result<JingleRule, AppError> {
    sqlx::query_as("SELECT * FROM station_jingle_rules WHERE id = $1")
        .bind(id)
        .fetch_one(conn)
        .await
        .db_error("failed to read a jingle rule")
}

pub async fn insert_rule(conn: &mut PgConnection, station_id: Uuid, request: &SaveRuleRequest) -> Result<JingleRule, AppError> {
    let id = rules::insert_rule(&mut *conn, BlockKind::Jingle, station_id, request.set_id, &request.settings).await?;
    find_rule(conn, id).await
}

/// `None` when the rule does not exist.
pub async fn update_rule(conn: &mut PgConnection, id: Uuid, request: &SaveRuleRequest) -> Result<Option<JingleRule>, AppError> {
    if !rules::update_rule(&mut *conn, BlockKind::Jingle, id, request.set_id, &request.settings).await? {
        return Ok(None);
    }
    find_rule(conn, id).await.map(Some)
}
