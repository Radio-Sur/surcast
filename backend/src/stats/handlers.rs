use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::header;
use axum::response::IntoResponse;
use axum::Json;
use chrono::{DateTime, Utc};
use futures::StreamExt;
use serde::Deserialize;
use sqlx::PgPool;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use super::models::{HistoryFilter, ListenersReport, PaginatedHistory, TopReport};
use super::{csv, repository};
use crate::errors::AppError;
use crate::listeners::handlers::{Range, RangeQuery};
use crate::stations::handlers::resolve_station_id;

const MAX_PER_PAGE: i64 = 200;
const MAX_TOP: i64 = 100;
/// How much of an export is sent at once.
const CHUNK: usize = 32 * 1024;

#[derive(Debug, Deserialize)]
pub struct PageQuery {
    page: Option<i64>,
    per_page: Option<i64>,
}

pub async fn list_history(
    State(db): State<PgPool>,
    Path(station_id): Path<String>,
    Query(page): Query<PageQuery>,
    Query(filter): Query<HistoryFilter>,
) -> Result<Json<PaginatedHistory>, AppError> {
    let station_id = resolve_station_id(&db, &station_id).await?;
    let per_page = page.per_page.unwrap_or(50).clamp(1, MAX_PER_PAGE);
    let page = page.page.unwrap_or(1).max(1);
    let offset = (page - 1).saturating_mul(per_page);
    let (entries, total) = repository::find_history(&db, station_id, &filter, per_page, offset).await?;
    Ok(Json(PaginatedHistory {
        entries,
        total,
        page,
        per_page,
    }))
}

#[derive(Debug, Deserialize)]
pub struct ExportQuery {
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
}

pub async fn export_history(
    State(db): State<PgPool>,
    Path(station_id): Path<String>,
    Query(range): Query<ExportQuery>,
) -> Result<impl IntoResponse, AppError> {
    let station_id = resolve_station_id(&db, &station_id).await?;
    let with_artists = repository::has_artists(&db, station_id, range.from, range.to).await?;
    // Years of history: rows leave as they arrive from the database.
    let (tx, rx) = mpsc::channel::<Result<String, sqlx::Error>>(2);
    tokio::spawn(async move {
        let mut rows = repository::stream_history(&db, station_id, range.from, range.to);
        let mut chunk = csv::header(with_artists);
        while let Some(row) = rows.next().await {
            match row {
                Ok(entry) => csv::append(&mut chunk, &entry, with_artists),
                Err(error) => {
                    tracing::error!(%station_id, %error, "history export failed");
                    // Breaks the download off instead of passing for complete.
                    let _ = tx.send(Err(error)).await;
                    return;
                }
            }
            if chunk.len() >= CHUNK && tx.send(Ok(std::mem::take(&mut chunk))).await.is_err() {
                return;
            }
        }
        let _ = tx.send(Ok(chunk)).await;
    });
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"play-history.csv\""),
        ],
        Body::from_stream(ReceiverStream::new(rx)),
    ))
}

#[derive(Debug, Deserialize)]
pub struct TopQuery {
    range: Option<Range>,
    limit: Option<i64>,
}

pub async fn top_report(
    State(db): State<PgPool>,
    Path(station_id): Path<String>,
    Query(query): Query<TopQuery>,
) -> Result<Json<TopReport>, AppError> {
    let station_id = resolve_station_id(&db, &station_id).await?;
    let (days, _) = query.range.unwrap_or_default().window();
    let limit = query.limit.unwrap_or(20).clamp(1, MAX_TOP);
    repository::top_report(&db, station_id, days, limit).await.map(Json)
}

pub async fn listeners_report(
    State(db): State<PgPool>,
    Path(station_id): Path<String>,
    Query(query): Query<RangeQuery>,
) -> Result<Json<ListenersReport>, AppError> {
    let station_id = resolve_station_id(&db, &station_id).await?;
    let (days, _) = query.range.unwrap_or_default().window();
    repository::listeners_report(&db, station_id, days).await.map(Json)
}
