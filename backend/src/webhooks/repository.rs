use chrono::{DateTime, TimeDelta, Utc};
use serde_json::Value;
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;

use super::models::{Delivery, Settings, Webhook};
use crate::errors::{AppError, DbResult};
use crate::events::{Event, EventData, OnAirKind};

/// History kept per webhook, whichever limit is reached first.
const KEPT_DELIVERIES: i64 = 100;
const KEPT_DAYS: i64 = 30;

pub async fn list(db: &PgPool, station_id: Option<Uuid>) -> Result<Vec<Webhook>, AppError> {
    sqlx::query_as("SELECT * FROM webhooks WHERE station_id IS NOT DISTINCT FROM $1 ORDER BY created_at, id")
        .bind(station_id)
        .fetch_all(db)
        .await
        .db_error("failed to list webhooks")
}

pub async fn find(db: &PgPool, station_id: Option<Uuid>, id: Uuid) -> Result<Webhook, AppError> {
    sqlx::query_as("SELECT * FROM webhooks WHERE id = $1 AND station_id IS NOT DISTINCT FROM $2")
        .bind(id)
        .bind(station_id)
        .fetch_optional(db)
        .await
        .db_error("failed to find a webhook")?
        .ok_or_else(|| AppError::not_found("Webhook not found".into()))
}

pub async fn insert(db: impl PgExecutor<'_>, station_id: Option<Uuid>, settings: &Settings) -> Result<Webhook, AppError> {
    sqlx::query_as(
        "INSERT INTO webhooks (station_id, name, kind, enabled, events, config, message, allow_private_targets)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING *",
    )
    .bind(station_id)
    .bind(&settings.name)
    .bind(settings.kind)
    .bind(settings.enabled)
    .bind(&settings.events)
    .bind(&settings.config)
    .bind(&settings.message)
    .bind(settings.allow_private_targets)
    .fetch_one(db)
    .await
    .db_error("failed to create a webhook")
}

/// Waiting deliveries become due at once: the change may be what they need,
/// or it switched the webhook off.
pub async fn update(db: &PgPool, id: Uuid, settings: &Settings) -> Result<Webhook, AppError> {
    let mut tx = db.begin().await.db_error("failed to begin a webhook update")?;
    let webhook = sqlx::query_as(
        "UPDATE webhooks SET name = $2, enabled = $3, events = $4, config = $5, message = $6, allow_private_targets = $7,
             updated_at = NOW()
         WHERE id = $1 RETURNING *",
    )
    .bind(id)
    .bind(&settings.name)
    .bind(settings.enabled)
    .bind(&settings.events)
    .bind(&settings.config)
    .bind(&settings.message)
    .bind(settings.allow_private_targets)
    .fetch_optional(&mut *tx)
    .await
    .db_error("failed to update a webhook")?
    .ok_or_else(|| AppError::not_found("Webhook not found".into()))?;
    sqlx::query("UPDATE webhook_deliveries SET next_attempt_at = $2 WHERE webhook_id = $1 AND state = 'pending'")
        .bind(id)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await
        .db_error("failed to resume webhook deliveries")?;
    tx.commit().await.db_error("failed to update a webhook")?;
    Ok(webhook)
}

pub async fn delete(db: &PgPool, station_id: Option<Uuid>, id: Uuid) -> Result<(), AppError> {
    let deleted = sqlx::query("DELETE FROM webhooks WHERE id = $1 AND station_id IS NOT DISTINCT FROM $2")
        .bind(id)
        .bind(station_id)
        .execute(db)
        .await
        .db_error("failed to delete a webhook")?;
    match deleted.rows_affected() {
        0 => Err(AppError::not_found("Webhook not found".into())),
        _ => Ok(()),
    }
}

pub async fn station_name(db: &PgPool, station_id: Uuid) -> Result<Option<(String, String)>, AppError> {
    sqlx::query_as("SELECT name, slug FROM stations WHERE id = $1")
        .bind(station_id)
        .fetch_optional(db)
        .await
        .db_error("failed to find the station of a webhook")
}

pub async fn last_deliveries(db: &PgPool, webhooks: &[Uuid]) -> Result<Vec<Delivery>, AppError> {
    sqlx::query_as("SELECT DISTINCT ON (webhook_id) * FROM webhook_deliveries WHERE webhook_id = ANY($1) ORDER BY webhook_id, id DESC")
        .bind(webhooks)
        .fetch_all(db)
        .await
        .db_error("failed to find the last webhook deliveries")
}

pub async fn list_deliveries(db: &PgPool, webhook_id: Uuid, limit: i64, offset: i64) -> Result<Vec<Delivery>, AppError> {
    sqlx::query_as("SELECT * FROM webhook_deliveries WHERE webhook_id = $1 ORDER BY id DESC LIMIT $2 OFFSET $3")
        .bind(webhook_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(db)
        .await
        .db_error("failed to list webhook deliveries")
}

pub async fn count_deliveries(db: &PgPool, webhook_id: Uuid) -> Result<i64, AppError> {
    sqlx::query_scalar("SELECT COUNT(*) FROM webhook_deliveries WHERE webhook_id = $1")
        .bind(webhook_id)
        .fetch_one(db)
        .await
        .db_error("failed to count webhook deliveries")
}

pub async fn next_delivery_id(db: &PgPool) -> Result<i64, AppError> {
    sqlx::query_scalar("SELECT nextval(pg_get_serial_sequence('webhook_deliveries', 'id'))")
        .fetch_one(db)
        .await
        .db_error("failed to number a webhook delivery")
}

/// The result of a delivery that did not go through the queue.
pub struct Finished<'a> {
    pub id: i64,
    pub webhook_id: Uuid,
    pub event_type: &'a str,
    pub payload: &'a Value,
    pub started_at: DateTime<Utc>,
    pub response_status: Option<i32>,
    pub error: Option<&'static str>,
}

pub async fn insert_finished(db: &PgPool, delivery: Finished<'_>) -> Result<Delivery, AppError> {
    let stored = sqlx::query_as(
        "INSERT INTO webhook_deliveries
             (id, webhook_id, event_id, event_type, payload, state, attempts, response_status, error, created_at, finished_at)
         SELECT $1, w.id, ($3::jsonb->>'id')::uuid, $4, $3, CASE WHEN $6::text IS NULL THEN 'delivered' ELSE 'failed' END, 1, $5, $6, $7, $8
         FROM webhooks w WHERE w.id = $2 FOR KEY SHARE
         RETURNING *",
    )
    .bind(delivery.id)
    .bind(delivery.webhook_id)
    .bind(delivery.payload)
    .bind(delivery.event_type)
    .bind(delivery.response_status)
    .bind(delivery.error)
    .bind(delivery.started_at)
    .bind(Utc::now())
    .fetch_optional(db)
    .await
    .db_error("failed to store a webhook test")?
    // Deleted while the test was running.
    .ok_or_else(|| AppError::not_found("Webhook not found".into()))?;
    prune(db, delivery.webhook_id).await?;
    Ok(stored)
}

/// Stores a delivery for every webhook that wants the event and returns their
/// number. Speech and jingles are no news for people, only for programs.
pub async fn enqueue(db: &PgPool, event: &Event) -> Result<u64, AppError> {
    let payload = serde_json::to_value(event).db_error("failed to serialize an event")?;
    let on_air = match event.data {
        EventData::SongChanged { kind, .. } => Some(kind),
        _ => None,
    };
    sqlx::query(
        "INSERT INTO webhook_deliveries (webhook_id, event_id, event_type, payload, next_attempt_at, created_at)
         SELECT w.id, $1, $2,
             $3 || jsonb_build_object('station', (SELECT jsonb_build_object('name', name, 'slug', slug) FROM stations WHERE id = $4)),
             $5, $5
         FROM webhooks w
         WHERE w.enabled AND $2 = ANY(w.events) AND (w.station_id IS NULL OR w.station_id = $4)
             AND (w.kind = 'generic' OR (w.kind = 'tunein' AND $6) OR (w.kind NOT IN ('generic', 'tunein') AND $7))
         ORDER BY w.id
         -- A webhook deleted meanwhile must not fail the others.
         FOR KEY SHARE",
    )
    .bind(event.id)
    .bind(event.data.event_type())
    .bind(payload)
    .bind(event.station_id)
    .bind(Utc::now())
    .bind(on_air == Some(OnAirKind::Song))
    .bind(matches!(on_air, None | Some(OnAirKind::Song | OnAirKind::Live)))
    .execute(db)
    .await
    .map(|inserted| inserted.rows_affected())
    .db_error("failed to store webhook deliveries")
}

/// The delivery whose turn it is.
#[derive(sqlx::FromRow)]
pub struct Head {
    pub id: i64,
    pub webhook_id: Uuid,
    pub next_attempt_at: DateTime<Utc>,
}

/// The oldest waiting delivery of each webhook except `busy` ones, the most
/// urgent first. Later ones wait for it, so that the order is kept.
pub async fn heads(db: &PgPool, busy: &[Uuid]) -> Result<Vec<Head>, AppError> {
    sqlx::query_as(
        "SELECT * FROM (
             SELECT DISTINCT ON (webhook_id) id, webhook_id, next_attempt_at FROM webhook_deliveries
             WHERE state = 'pending' AND webhook_id <> ALL($1) ORDER BY webhook_id, id
         ) heads ORDER BY next_attempt_at",
    )
    .bind(busy)
    .fetch_all(db)
    .await
    .db_error("failed to find due webhook deliveries")
}

#[derive(sqlx::FromRow)]
pub struct Job {
    pub event_type: String,
    pub payload: Value,
    pub attempts: i32,
    pub created_at: DateTime<Utc>,
}

pub async fn find_job(db: &PgPool, id: i64) -> Result<Option<Job>, AppError> {
    sqlx::query_as("SELECT event_type, payload, attempts, created_at FROM webhook_deliveries WHERE id = $1 AND state = 'pending'")
        .bind(id)
        .fetch_optional(db)
        .await
        .db_error("failed to load a webhook delivery")
}

pub async fn find_target(db: &PgPool, id: Uuid) -> Result<Option<Webhook>, AppError> {
    sqlx::query_as("SELECT * FROM webhooks WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
        .db_error("failed to load the webhook of a delivery")
}

/// Written before anything is sent. Without it, a database that can be read
/// but not written would make the server send the same event forever.
pub async fn begin_attempt(db: &PgPool, id: i64, next_attempt_at: DateTime<Utc>) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE webhook_deliveries SET attempts = attempts + 1, next_attempt_at = $2, response_status = NULL, error = NULL WHERE id = $1",
    )
    .bind(id)
    .bind(next_attempt_at)
    .execute(db)
    .await
    .map(drop)
    .db_error("failed to begin a webhook delivery")
}

pub async fn postpone(
    db: &PgPool,
    id: i64,
    next_attempt_at: DateTime<Utc>,
    status: Option<i32>,
    error: Option<&'static str>,
) -> Result<(), AppError> {
    sqlx::query("UPDATE webhook_deliveries SET next_attempt_at = $2, response_status = $3, error = $4 WHERE id = $1")
        .bind(id)
        .bind(next_attempt_at)
        .bind(status)
        .bind(error)
        .execute(db)
        .await
        .map(drop)
        .db_error("failed to postpone a webhook delivery")
}

/// Delivered without an `error`, failed with one.
pub async fn finish(db: &PgPool, id: i64, webhook_id: Uuid, status: Option<i32>, error: Option<&'static str>) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE webhook_deliveries SET state = CASE WHEN $3::text IS NULL THEN 'delivered' ELSE 'failed' END,
             response_status = $2, error = $3, finished_at = $4
         WHERE id = $1",
    )
    .bind(id)
    .bind(status)
    .bind(error)
    .bind(Utc::now())
    .execute(db)
    .await
    .db_error("failed to finish a webhook delivery")?;
    prune(db, webhook_id).await
}

async fn prune(db: &PgPool, webhook_id: Uuid) -> Result<(), AppError> {
    sqlx::query(
        "DELETE FROM webhook_deliveries WHERE webhook_id = $1 AND state <> 'pending' AND id <= (
             SELECT id FROM webhook_deliveries WHERE webhook_id = $1 AND state <> 'pending' ORDER BY id DESC OFFSET $2 LIMIT 1
         )",
    )
    .bind(webhook_id)
    .bind(KEPT_DELIVERIES)
    .execute(db)
    .await
    .map(drop)
    .db_error("failed to shorten the history of a webhook")
}

pub async fn delete_expired(db: &PgPool) -> Result<(), AppError> {
    sqlx::query("DELETE FROM webhook_deliveries WHERE finished_at < $1")
        .bind(Utc::now() - TimeDelta::days(KEPT_DAYS))
        .execute(db)
        .await
        .map(drop)
        .db_error("failed to delete old webhook deliveries")
}
