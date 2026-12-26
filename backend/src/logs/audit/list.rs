use axum::extract::{Query, State};
use axum::Json;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::errors::{AppError, DbResult};

const MAX_PER_PAGE: i64 = 200;

#[derive(Debug, Serialize, sqlx::FromRow)]
struct AuditEntry {
    id: i64,
    created_at: DateTime<Utc>,
    /// Null once the account is deleted, and for a sign-in with an unknown name.
    user_id: Option<Uuid>,
    /// Empty for a sign-in with an unknown name.
    username: String,
    token_name: Option<String>,
    token_prefix: Option<String>,
    address: Option<String>,
    method: String,
    route: String,
    path: String,
    station_id: Option<Uuid>,
    station_name: Option<String>,
    object: Option<String>,
    status: i16,
    error_code: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct AuditPage {
    entries: Vec<AuditEntry>,
    total: i64,
    page: i64,
    per_page: i64,
}

#[derive(Debug, Deserialize)]
pub struct AuditQuery {
    page: Option<i64>,
    per_page: Option<i64>,
    user_id: Option<Uuid>,
    station_id: Option<Uuid>,
    q: Option<String>,
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
}

const FILTER: &str = "($1::uuid IS NULL OR user_id = $1) \
     AND ($2::uuid IS NULL OR station_id = $2) \
     AND ($3::text IS NULL OR CONCAT_WS(E'\\n', username, token_name, address, path, station_name, object, error_code) ILIKE $3) \
     AND ($4::timestamptz IS NULL OR created_at >= $4) \
     AND ($5::timestamptz IS NULL OR created_at < $5)";

/// An ILIKE pattern that finds `text` literally, `None` when it is blank.
fn contains(text: Option<&str>) -> Option<String> {
    let text = text.map(str::trim).filter(|text| !text.is_empty())?;
    let escaped = text.replace('\\', r"\\").replace('%', r"\%").replace('_', r"\_");
    Some(format!("%{escaped}%"))
}

pub async fn list(State(db): State<PgPool>, Query(query): Query<AuditQuery>) -> Result<Json<AuditPage>, AppError> {
    let per_page = query.per_page.unwrap_or(50).clamp(1, MAX_PER_PAGE);
    let page = query.page.unwrap_or(1).max(1);
    let pattern = contains(query.q.as_deref());
    let entries = sqlx::query_as(&format!(
        "SELECT * FROM audit_log WHERE {FILTER} ORDER BY created_at DESC, id DESC LIMIT $6 OFFSET $7"
    ))
    .bind(query.user_id)
    .bind(query.station_id)
    .bind(&pattern)
    .bind(query.from)
    .bind(query.to)
    .bind(per_page)
    .bind((page - 1).saturating_mul(per_page))
    .fetch_all(&db)
    .await
    .db_error("failed to list the activity log")?;
    let total = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM audit_log WHERE {FILTER}"))
        .bind(query.user_id)
        .bind(query.station_id)
        .bind(&pattern)
        .bind(query.from)
        .bind(query.to)
        .fetch_one(&db)
        .await
        .db_error("failed to count the activity log")?;
    Ok(Json(AuditPage {
        entries,
        total,
        page,
        per_page,
    }))
}
