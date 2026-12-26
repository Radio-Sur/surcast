use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use sqlx::PgPool;
use uuid::Uuid;

use super::models::{RoleDefinition, RoleResponse, SaveRoleRequest};
use super::repository;
use crate::errors::AppError;

fn role_not_found() -> AppError {
    AppError::not_found("Role not found".into())
}

async fn role_response(db: &PgPool, id: Uuid) -> Result<Json<RoleResponse>, AppError> {
    repository::find_role(db, id).await?.map(Json).ok_or_else(role_not_found)
}

pub async fn list_roles(State(db): State<PgPool>) -> Result<Json<Vec<RoleResponse>>, AppError> {
    Ok(Json(repository::list_roles(&db).await?))
}

pub async fn create_role(
    State(db): State<PgPool>,
    Json(request): Json<SaveRoleRequest>,
) -> Result<(StatusCode, Json<RoleResponse>), AppError> {
    let id = Uuid::new_v4();
    repository::save_role(&db, id, &request.try_into()?, true).await?;
    Ok((StatusCode::CREATED, role_response(&db, id).await?))
}

pub async fn update_role(
    State(db): State<PgPool>,
    Path(id): Path<Uuid>,
    Json(request): Json<SaveRoleRequest>,
) -> Result<Json<RoleResponse>, AppError> {
    let role: RoleDefinition = request.try_into()?;
    if !repository::save_role(&db, id, &role, false).await? {
        return Err(role_not_found());
    }
    role_response(&db, id).await
}

pub async fn delete_role(State(db): State<PgPool>, Path(id): Path<Uuid>) -> Result<StatusCode, AppError> {
    if !repository::delete_role(&db, id).await? {
        return Err(role_not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}
