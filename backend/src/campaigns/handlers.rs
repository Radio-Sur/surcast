use axum::extract::{Multipart, Path, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Local;
use serde::Deserialize;
use sqlx::PgPool;
use uuid::Uuid;

use super::models::*;
use super::{pacing, repository};
use crate::api::AppState;
use crate::blocks::{find_station, sync_station};
use crate::errors::{AppError, DbResult};
use crate::jingles;
use crate::stations::queue_repo::begin_queue_change;
use crate::stats::csv::{append_text, time, BYTE_ORDER_MARK};

const MAX_PER_PAGE: i64 = 200;

fn campaign_invalid(message: String) -> AppError {
    AppError::bad_request(message).with_code("CAMPAIGN_INVALID")
}

fn break_invalid(message: impl Into<String>) -> AppError {
    AppError::bad_request(message.into()).with_code("AD_BREAK_INVALID")
}

// ---------------------------------------------------------------
// Campaigns
// ---------------------------------------------------------------

pub async fn list_campaigns(State(db): State<PgPool>, Path(station): Path<String>) -> Result<Json<Vec<Campaign>>, AppError> {
    let station_id = find_station(&db, &station).await?;
    Ok(Json(repository::list_campaigns(&db, station_id).await?))
}

pub async fn create_campaign(
    State(db): State<PgPool>,
    Path(station): Path<String>,
    Json(mut settings): Json<CampaignSettings>,
) -> Result<(StatusCode, Json<Campaign>), AppError> {
    let station_id = find_station(&db, &station).await?;
    settings.normalize().map_err(campaign_invalid)?;
    let mut tx = db.begin().await.db_error("failed to begin saving a campaign")?;
    let id = repository::insert_campaign(&mut tx, station_id, &settings).await?;
    tx.commit().await.db_error("failed to commit a campaign")?;
    Ok((StatusCode::CREATED, Json(repository::find_campaign(&db, station_id, id).await?)))
}

/// Past days keep their plan. Spots in the queue stay only if the campaign may
/// still be heard now.
pub async fn update_campaign(
    State(state): State<AppState>,
    Path((station, campaign_id)): Path<(String, Uuid)>,
    Json(mut settings): Json<CampaignSettings>,
) -> Result<Json<Campaign>, AppError> {
    let station_id = find_station(&state.db, &station).await?;
    settings.normalize().map_err(campaign_invalid)?;
    let now = Local::now();
    let mut tx = begin_queue_change(&state.db, station_id).await?;
    let before = repository::lock_campaign(&mut tx, station_id, campaign_id).await?;
    repository::freeze_days(&mut tx, &before, now.date_naive()).await?;
    repository::update_campaign(&mut tx, campaign_id, &settings).await?;
    if !pacing::may_air(&settings, now) {
        repository::drop_waiting_spots(&mut tx, campaign_id, None).await?;
    }
    tx.commit().await.db_error("failed to commit a campaign")?;
    sync_station(&state, station_id).await?;
    Ok(Json(repository::find_campaign(&state.db, station_id, campaign_id).await?))
}

pub async fn delete_campaign(
    State(state): State<AppState>,
    Path((station, campaign_id)): Path<(String, Uuid)>,
) -> Result<StatusCode, AppError> {
    let station_id = find_station(&state.db, &station).await?;
    let mut tx = begin_queue_change(&state.db, station_id).await?;
    let campaign = repository::lock_campaign(&mut tx, station_id, campaign_id).await?;
    let tomorrow = Local::now().date_naive() + chrono::Days::new(1);
    repository::freeze_days(&mut tx, &campaign, tomorrow).await?;
    let files = repository::delete_campaign(&mut tx, campaign_id).await?;
    tx.commit().await.db_error("failed to commit the deletion of a campaign")?;
    jingles::finish_deletion(state, station_id, files).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------
// Spots
// ---------------------------------------------------------------

pub async fn upload_spots(
    State(state): State<AppState>,
    Path((station, campaign_id)): Path<(String, Uuid)>,
    multipart: Multipart,
) -> Result<(StatusCode, Json<SpotUploadResponse>), AppError> {
    let station_id = find_station(&state.db, &station).await?;
    let set_id = repository::find_spot_set(&state.db, station_id, campaign_id).await?;
    let stored = jingles::store_files(&state, station_id, set_id, multipart).await?;
    let ids: Vec<Uuid> = stored.jingles.iter().map(|jingle| jingle.id).collect();
    let response = SpotUploadResponse {
        spots: repository::find_spots(&state.db, campaign_id, &ids).await?,
        errors: stored.errors,
    };
    Ok((StatusCode::CREATED, Json(response)))
}

pub async fn update_spot(
    State(state): State<AppState>,
    Path((station, campaign_id, spot_id)): Path<(String, Uuid, Uuid)>,
    Json(mut request): Json<UpdateSpotRequest>,
) -> Result<Json<Spot>, AppError> {
    let station_id = find_station(&state.db, &station).await?;
    request.normalize().map_err(campaign_invalid)?;
    let mut tx = begin_queue_change(&state.db, station_id).await?;
    let spot = repository::update_spot(&mut tx, station_id, campaign_id, spot_id, &request).await?;
    if !spot.enabled {
        repository::drop_waiting_spots(&mut tx, campaign_id, Some(spot_id)).await?;
    }
    tx.commit().await.db_error("failed to commit a spot")?;
    sync_station(&state, station_id).await?;
    Ok(Json(spot))
}

pub async fn delete_spot(
    State(state): State<AppState>,
    Path((station, campaign_id, spot_id)): Path<(String, Uuid, Uuid)>,
) -> Result<StatusCode, AppError> {
    let station_id = find_station(&state.db, &station).await?;
    let mut tx = begin_queue_change(&state.db, station_id).await?;
    let file = repository::delete_spot(&mut tx, station_id, campaign_id, spot_id).await?;
    tx.commit().await.db_error("failed to commit the deletion of a spot")?;
    jingles::finish_deletion(state, station_id, vec![file]).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn serve_spot(
    State(db): State<PgPool>,
    Path((station, campaign_id, spot_id)): Path<(String, Uuid, Uuid)>,
    request: Request,
) -> Result<Response, AppError> {
    let station_id = find_station(&db, &station).await?;
    let mut connection = db.acquire().await.db_error("failed to acquire connection")?;
    let (path, mime_type) = repository::find_spot_file(&mut connection, station_id, campaign_id, spot_id).await?;
    drop(connection);
    jingles::send_audio(path, &mime_type, request).await
}

// ---------------------------------------------------------------
// Breaks
// ---------------------------------------------------------------

async fn check_break(db: &PgPool, station_id: Uuid, settings: &mut BreakSettings) -> Result<(), AppError> {
    settings.normalize().map_err(break_invalid)?;
    let sets: Vec<Uuid> = settings.opening_set_id.into_iter().chain(settings.closing_set_id).collect();
    if !repository::are_jingle_sets(db, station_id, &sets).await? {
        return Err(break_invalid("opening_set_id or closing_set_id does not exist"));
    }
    let templates: Vec<Uuid> = settings.template_ids().collect();
    if !repository::are_templates(db, &templates).await? {
        return Err(break_invalid("opening_template_id or closing_template_id does not exist"));
    }
    Ok(())
}

pub async fn list_breaks(State(db): State<PgPool>, Path(station): Path<String>) -> Result<Json<Vec<AdBreak>>, AppError> {
    let station_id = find_station(&db, &station).await?;
    Ok(Json(repository::list_breaks(&db, station_id).await?))
}

pub async fn create_break(
    State(db): State<PgPool>,
    Path(station): Path<String>,
    Json(mut settings): Json<BreakSettings>,
) -> Result<(StatusCode, Json<AdBreak>), AppError> {
    let station_id = find_station(&db, &station).await?;
    check_break(&db, station_id, &mut settings).await?;
    let id = repository::insert_break(&db, station_id, &settings).await?;
    Ok((StatusCode::CREATED, Json(repository::find_break(&db, station_id, id).await?)))
}

pub async fn update_break(
    State(state): State<AppState>,
    Path((station, break_id)): Path<(String, Uuid)>,
    Json(mut settings): Json<BreakSettings>,
) -> Result<Json<AdBreak>, AppError> {
    let station_id = find_station(&state.db, &station).await?;
    repository::find_break(&state.db, station_id, break_id).await?;
    check_break(&state.db, station_id, &mut settings).await?;
    let mut tx = begin_queue_change(&state.db, station_id).await?;
    repository::update_break(&mut tx, station_id, break_id, &settings).await?;
    tx.commit().await.db_error("failed to commit an ad break")?;
    sync_station(&state, station_id).await?;
    Ok(Json(repository::find_break(&state.db, station_id, break_id).await?))
}

pub async fn delete_break(State(state): State<AppState>, Path((station, break_id)): Path<(String, Uuid)>) -> Result<StatusCode, AppError> {
    let station_id = find_station(&state.db, &station).await?;
    let mut tx = begin_queue_change(&state.db, station_id).await?;
    repository::delete_break(&mut tx, station_id, break_id).await?;
    tx.commit().await.db_error("failed to commit the deletion of an ad break")?;
    sync_station(&state, station_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------
// Report
// ---------------------------------------------------------------

fn resolve_period(query: PeriodQuery) -> Result<Period, AppError> {
    query.resolve(Local::now().date_naive()).map_err(AppError::bad_request)
}

pub async fn report(
    State(db): State<PgPool>,
    Path(station): Path<String>,
    Query(period): Query<PeriodQuery>,
) -> Result<Json<Vec<CampaignReport>>, AppError> {
    let station_id = find_station(&db, &station).await?;
    let period = resolve_period(period)?;
    let today = Local::now().date_naive();
    Ok(Json(repository::report(&db, station_id, None, period, today).await?))
}

#[derive(Debug, Deserialize)]
pub struct PageQuery {
    page: Option<i64>,
    per_page: Option<i64>,
}

pub async fn list_plays(
    State(db): State<PgPool>,
    Path((station, campaign_id)): Path<(String, Uuid)>,
    Query(period): Query<PeriodQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<AdPlaysPage>, AppError> {
    let station_id = find_station(&db, &station).await?;
    let period = resolve_period(period)?;
    repository::check_known(&db, station_id, campaign_id).await?;
    let per_page = page.per_page.unwrap_or(50).clamp(1, MAX_PER_PAGE);
    let page = page.page.unwrap_or(1).max(1);
    let offset = (page - 1).saturating_mul(per_page);
    Ok(Json(AdPlaysPage {
        plays: repository::list_plays(&db, station_id, campaign_id, period, Some(per_page), offset).await?,
        total: repository::count_plays(&db, station_id, campaign_id, period).await?,
        page,
        per_page,
    }))
}

#[derive(Debug, Deserialize)]
pub struct ExportQuery {
    #[serde(default)]
    rows: ExportRows,
}

pub async fn export_plays(
    State(db): State<PgPool>,
    Path((station, campaign_id)): Path<(String, Uuid)>,
    Query(period): Query<PeriodQuery>,
    Query(ExportQuery { rows }): Query<ExportQuery>,
) -> Result<impl IntoResponse, AppError> {
    let station_id = find_station(&db, &station).await?;
    let period = resolve_period(period)?;
    repository::check_known(&db, station_id, campaign_id).await?;
    let table = match rows {
        ExportRows::Days => {
            let today = Local::now().date_naive();
            days_table(&repository::report(&db, station_id, Some(campaign_id), period, today).await?)
        }
        ExportRows::Plays => plays_table(&repository::list_plays(&db, station_id, campaign_id, period, None, 0).await?),
    };
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"ad-plays.csv\""),
        ],
        table,
    ))
}

fn days_table(reports: &[CampaignReport]) -> String {
    let mut table = format!("{BYTE_ORDER_MARK}day,campaign,advertiser,planned,aired,missed\r\n");
    for report in reports {
        for day in &report.days {
            table.push_str(&format!("{},", day.day));
            append_text(&mut table, &report.name);
            table.push(',');
            append_text(&mut table, &report.advertiser);
            table.push_str(&format!(",{},{},{}\r\n", day.planned, day.aired, day.missed));
        }
    }
    table
}

fn plays_table(plays: &[AdPlay]) -> String {
    let mut table = format!("{BYTE_ORDER_MARK}started_at,campaign,advertiser,spot,seconds,seconds_heard,completed,listeners\r\n");
    for play in plays {
        table.push_str(&time(play.started_at));
        for text in [&play.campaign_name, &play.advertiser, &play.spot_name] {
            table.push(',');
            append_text(&mut table, text);
        }
        table.push_str(&format!(
            ",{:.1},{:.1},{},{}\r\n",
            f64::from(play.duration_ms) / 1000.0,
            play.seconds_heard,
            play.completed,
            play.listeners
        ));
    }
    table
}
