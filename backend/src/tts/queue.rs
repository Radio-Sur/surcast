//! TTS blocks inside `station_queue`. Placement and rules are shared with
//! jingles, see [`crate::blocks`].
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::models::BlockText;
use super::repository;
use crate::blocks::models::{Placement, PlaySettings};
use crate::blocks::plan::{Content, Speech};
use crate::blocks::queue::{insert_manual, NOT_STARTED};
use crate::errors::{AppError, DbResult};
use crate::scheduling::service::auto_fill::lock_station_queue;
use crate::stations::queue_repo;

/// Inserts a manual block and returns its queue item id. The caller syncs the
/// streamer afterwards.
pub async fn insert_manual_block(
    db: &PgPool,
    station_id: Uuid,
    text: &BlockText,
    beside: Option<Uuid>,
    placement: Option<Placement>,
    play: PlaySettings,
) -> Result<Uuid, AppError> {
    let mut tx = queue_repo::begin_queue_change(db, station_id).await?;
    let template_id = match text {
        BlockText::Template(id) => {
            // The share lock keeps the template from being deleted meanwhile.
            sqlx::query("SELECT 1 FROM tts_templates WHERE id = $1 AND NOT one_off FOR KEY SHARE")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await
                .db_error("failed to find TTS template")?
                .ok_or_else(|| AppError::not_found("TTS template not found".into()))?;
            *id
        }
        // Nobody sees it before the block is there, not even the cleanup.
        BlockText::OneOff(template) => repository::insert_template(&mut *tx, template, true).await?.id,
    };
    let content = Content::Speech(Speech::new(template_id));
    let id = insert_manual(&mut tx, station_id, beside, placement, play, content).await?;
    tx.commit().await.db_error("failed to commit TTS block")?;
    Ok(id)
}

/// Locks the queue of every station holding a block of the template, or about
/// to get one from an ad break. The fixed order keeps two such callers from
/// deadlocking.
async fn lock_template_stations(conn: &mut PgConnection, template_id: Uuid) -> Result<Vec<Uuid>, AppError> {
    let station_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT sq.station_id FROM tts_blocks b JOIN station_queue sq ON sq.id = b.queue_item_id WHERE b.template_id = $1
         UNION SELECT station_id FROM station_ad_breaks WHERE $1 IN (opening_template_id, closing_template_id)
         ORDER BY station_id",
    )
    .bind(template_id)
    .fetch_all(&mut *conn)
    .await
    .db_error("failed to find stations using a TTS template")?;
    for &station_id in &station_ids {
        lock_station_queue(&mut *conn, station_id).await?;
    }
    Ok(station_ids)
}

/// Removes every queued block of a template; returns the affected stations.
pub async fn remove_template_blocks(conn: &mut PgConnection, template_id: Uuid) -> Result<Vec<Uuid>, AppError> {
    let station_ids = lock_template_stations(&mut *conn, template_id).await?;
    sqlx::query("DELETE FROM station_queue sq USING tts_blocks b WHERE b.queue_item_id = sq.id AND b.template_id = $1")
        .bind(template_id)
        .execute(conn)
        .await
        .db_error("failed to remove TTS blocks of a template")?;
    Ok(station_ids)
}

/// Marks queued blocks of a template for re-rendering after an edit.
pub async fn invalidate_template_blocks(conn: &mut PgConnection, template_id: Uuid) -> Result<(), AppError> {
    lock_template_stations(&mut *conn, template_id).await?;
    sqlx::query(&format!(
        "UPDATE tts_blocks b
         SET context_key = '', planned_at = NULL, status = 'pending', text = NULL, clip_id = NULL,
             error = NULL, attempts = 0, next_attempt_at = NULL
         FROM station_queue sq JOIN stations st ON st.id = sq.station_id
         WHERE sq.id = b.queue_item_id AND b.template_id = $1 AND {NOT_STARTED}"
    ))
    .bind(template_id)
    .execute(conn)
    .await
    .db_error("failed to invalidate TTS blocks")?;
    Ok(())
}

/// Forces one block to be rendered again (e.g. after it failed). Blocks that
/// already started are left alone.
pub async fn regenerate_block(db: &PgPool, station_id: Uuid, item_id: Uuid) -> Result<(), AppError> {
    let found: Option<bool> = sqlx::query_scalar(&format!(
        "WITH block AS (
             SELECT sq.id, ({NOT_STARTED}) AS upcoming
             FROM station_queue sq JOIN stations st ON st.id = sq.station_id JOIN tts_blocks b ON b.queue_item_id = sq.id
             WHERE sq.id = $1 AND sq.station_id = $2
         ), reset AS (
             UPDATE tts_blocks b
             SET context_key = '', planned_at = NULL, status = 'pending', text = NULL, clip_id = NULL,
                 error = NULL, attempts = 0, next_attempt_at = NULL
             FROM block WHERE b.queue_item_id = block.id AND block.upcoming
         )
         SELECT upcoming FROM block"
    ))
    .bind(item_id)
    .bind(station_id)
    .fetch_optional(db)
    .await
    .db_error("failed to reset TTS block")?;
    found.map(drop).ok_or_else(|| AppError::not_found("TTS block not found".into()))
}
