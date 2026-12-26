use std::sync::Arc;

use axum::extract::State;
use axum::response::IntoResponse;
use axum::Json;
use sqlx::PgPool;

use super::SystemSettings;
use crate::errors::AppError;
use crate::logs::LogStore;
use crate::stats::retention;

pub async fn get_settings(State(db): State<PgPool>) -> Result<Json<SystemSettings>, AppError> {
    super::load(&db).await.map(Json)
}

pub async fn put_settings(
    State(db): State<PgPool>,
    State(logs): State<Arc<LogStore>>,
    Json(settings): Json<SystemSettings>,
) -> Result<Json<SystemSettings>, AppError> {
    settings.validate()?;
    super::save(&db, &settings).await?;
    // May take long after a big change; the answer does not wait for it.
    tokio::spawn(async move { retention::prune(&db, &logs).await });
    Ok(Json(settings))
}

pub async fn get_usage(State(db): State<PgPool>, State(logs): State<Arc<LogStore>>) -> Result<impl IntoResponse, AppError> {
    super::usage(&db, &logs).await.map(Json)
}
