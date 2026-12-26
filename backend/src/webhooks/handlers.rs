use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use chrono::Utc;
use serde::Deserialize;
use sqlx::PgPool;
use uuid::Uuid;

use super::message::{self, Escape};
use super::models::{
    invalid, Delivery, DeliveryPage, DeliveryQuery, PreviewRequest, PreviewResponse, SaveWebhookRequest, TestRequest, Webhook,
    WebhookResponse,
};
use super::{repository, sender};
use crate::auth::middleware::AuthUser;
use crate::auth::models::Role;
use crate::auth::permissions::Access;
use crate::errors::AppError;
use crate::events::EventData;
use crate::stations::handlers::stream::resolve_station_id;
use crate::stations::repository::verify_station_exists;

/// Per station. They share the worker with everyone else.
const MAX_WEBHOOKS: usize = 20;

/// The part of the path before `/webhooks`: a station, or nothing for the
/// webhooks of the server.
#[derive(Deserialize)]
pub struct Owner {
    id: Option<String>,
}

#[derive(Deserialize)]
pub struct Item {
    id: Option<String>,
    webhook_id: Uuid,
}

async fn find_station(db: &PgPool, station: Option<String>) -> Result<Option<Uuid>, AppError> {
    let Some(station) = station else { return Ok(None) };
    let id = resolve_station_id(db, &station).await?;
    verify_station_exists(db, id).await?;
    Ok(Some(id))
}

/// A token of an administrator that is limited to some permissions is meant
/// for others, so it does not count.
fn may_use_private_targets(user: &AuthUser, access: &Access) -> bool {
    user.role == Role::Admin && access.unrestricted
}

async fn describe(db: &PgPool, webhook: Webhook) -> Result<Json<WebhookResponse>, AppError> {
    let last = repository::last_deliveries(db, &[webhook.id]).await?.pop();
    Ok(Json(WebhookResponse::new(webhook, last)))
}

pub async fn list(State(db): State<PgPool>, Path(owner): Path<Owner>) -> Result<Json<Vec<WebhookResponse>>, AppError> {
    let station_id = find_station(&db, owner.id).await?;
    let webhooks = repository::list(&db, station_id).await?;
    let ids: Vec<Uuid> = webhooks.iter().map(|webhook| webhook.id).collect();
    let mut last: HashMap<Uuid, Delivery> = repository::last_deliveries(&db, &ids)
        .await?
        .into_iter()
        .map(|delivery| (delivery.webhook_id, delivery))
        .collect();
    let webhooks = webhooks.into_iter().map(|webhook| {
        let last = last.remove(&webhook.id);
        WebhookResponse::new(webhook, last)
    });
    Ok(Json(webhooks.collect()))
}

pub async fn create(
    State(db): State<PgPool>,
    Extension(user): Extension<AuthUser>,
    Extension(access): Extension<Arc<Access>>,
    Path(owner): Path<Owner>,
    Json(request): Json<SaveWebhookRequest>,
) -> Result<(StatusCode, Json<WebhookResponse>), AppError> {
    let station_id = find_station(&db, owner.id).await?;
    let settings = request.into_settings(None, station_id.is_none(), may_use_private_targets(&user, &access))?;
    if repository::list(&db, station_id).await?.len() >= MAX_WEBHOOKS {
        return Err(AppError::conflict(format!("There can be at most {MAX_WEBHOOKS} webhooks")).with_code("WEBHOOK_LIMIT"));
    }
    let webhook = repository::insert(&db, station_id, &settings).await?;
    Ok((StatusCode::CREATED, Json(WebhookResponse::new(webhook, None))))
}

pub async fn update(
    State(db): State<PgPool>,
    Extension(user): Extension<AuthUser>,
    Extension(access): Extension<Arc<Access>>,
    Path(item): Path<Item>,
    Json(request): Json<SaveWebhookRequest>,
) -> Result<Json<WebhookResponse>, AppError> {
    let station_id = find_station(&db, item.id).await?;
    let current = repository::find(&db, station_id, item.webhook_id).await?;
    let settings = request.into_settings(Some(current), station_id.is_none(), may_use_private_targets(&user, &access))?;
    let webhook = repository::update(&db, item.webhook_id, &settings).await?;
    describe(&db, webhook).await
}

pub async fn delete(State(db): State<PgPool>, Path(item): Path<Item>) -> Result<StatusCode, AppError> {
    let station_id = find_station(&db, item.id).await?;
    repository::delete(&db, station_id, item.webhook_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Sends a made-up event right away, past the queue.
pub async fn test(State(db): State<PgPool>, Path(item): Path<Item>, Json(request): Json<TestRequest>) -> Result<Json<Delivery>, AppError> {
    let station_id = find_station(&db, item.id).await?;
    let webhook = repository::find(&db, station_id, item.webhook_id).await?;
    let event_type = request.event_type.as_ref().or(webhook.events.first()).cloned().unwrap_or_default();
    let payload = sample(&db, station_id, &event_type).await?;
    let id = repository::next_delivery_id(&db).await?;
    let started_at = Utc::now();
    let outcome = sender::shared().send(&webhook, id, &payload).await;
    let delivery = repository::Finished {
        id,
        webhook_id: webhook.id,
        event_type: &event_type,
        payload: &payload,
        started_at,
        response_status: outcome.status.map(i32::from),
        error: outcome.error(),
    };
    Ok(Json(repository::insert_finished(&db, delivery).await?))
}

async fn sample(db: &PgPool, station_id: Option<Uuid>, event_type: &str) -> Result<serde_json::Value, AppError> {
    let station = match station_id {
        Some(id) => repository::station_name(db, id).await?,
        None => None,
    };
    message::sample(event_type, station_id, station)
        .filter(|_| station_id.is_none() || !EventData::is_system(event_type))
        .ok_or_else(|| invalid("There is no such event here"))
}

pub async fn preview(
    State(db): State<PgPool>,
    Path(owner): Path<Owner>,
    Json(request): Json<PreviewRequest>,
) -> Result<Json<PreviewResponse>, AppError> {
    let station_id = find_station(&db, owner.id).await?;
    let payload = sample(&db, station_id, &request.event_type).await?;
    Ok(Json(match message::render(request.message.trim(), &payload, Escape::None) {
        Ok(text) => PreviewResponse {
            text: Some(text),
            error: None,
        },
        Err(error) => PreviewResponse {
            text: None,
            error: Some(error.0),
        },
    }))
}

pub async fn list_deliveries(
    State(db): State<PgPool>,
    Path(item): Path<Item>,
    Query(query): Query<DeliveryQuery>,
) -> Result<Json<DeliveryPage>, AppError> {
    let station_id = find_station(&db, item.id).await?;
    let webhook = repository::find(&db, station_id, item.webhook_id).await?;
    let page = query.page.unwrap_or(1).clamp(1, i64::from(i32::MAX));
    let per_page = query.per_page.unwrap_or(20).clamp(1, 100);
    Ok(Json(DeliveryPage {
        deliveries: repository::list_deliveries(&db, webhook.id, per_page, (page - 1) * per_page).await?,
        total: repository::count_deliveries(&db, webhook.id).await?,
        page,
        per_page,
    }))
}
