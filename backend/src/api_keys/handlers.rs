use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use chrono::{DateTime, Utc};
use rand::RngExt;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::api::openapi;
use crate::api_keys::models::*;
use crate::auth::middleware::AuthUser;
use crate::auth::permissions::Access;
use crate::auth::scopes::Scope;
use crate::errors::{AppError, DbResult};

const COLUMNS: &str = "id, name, key_prefix, is_active, last_used_at, expires_at, created_at, scopes, station_ids";

fn generate_api_key() -> (String, String, String) {
    let mut rng = rand::rng();
    let random_part: String = (0..40)
        .map(|_| {
            let idx = rng.random_range(0..62);
            b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"[idx] as char
        })
        .collect();
    let full_key = format!("sur_{}", random_part);
    let prefix = format!("sur_{}", &random_part[..8]);
    let hash = hex::encode(Sha256::digest(full_key.as_bytes()));
    (full_key, hash, prefix)
}

fn check_name(name: &str) -> Result<&str, AppError> {
    let name = name.trim();
    if (1..=255).contains(&name.chars().count()) {
        Ok(name)
    } else {
        Err(AppError::bad_request("The name must contain 1-255 characters".into()).with_code("TOKEN_NAME_INVALID"))
    }
}

fn check_expiry(expires_at: Option<DateTime<Utc>>) -> Result<(), AppError> {
    if expires_at.is_some_and(|at| at <= Utc::now()) {
        return Err(AppError::bad_request("The expiry must be in the future".into()).with_code("TOKEN_EXPIRY_INVALID"));
    }
    Ok(())
}

/// The scopes in their usual order. The account must be able to use every one
/// of them, except those the token already has.
fn check_scopes(access: &Access, names: &[String], previous: &[String]) -> Result<Vec<String>, AppError> {
    let invalid = |message: String| AppError::bad_request(message).with_code("TOKEN_SCOPES_INVALID");
    if names.is_empty() {
        return Err(invalid("A limited token needs at least one scope".into()));
    }
    if let Some(unknown) = names.iter().find(|name| Scope::parse(name).is_none()) {
        return Err(invalid(format!("Unknown scope {unknown}")));
    }
    let usable = usable_scopes(access);
    let mut scopes = Vec::new();
    for scope in Scope::ALL.iter().filter(|scope| names.iter().any(|name| name == scope.as_str())) {
        let name = scope.as_str().to_owned();
        if !usable.contains(scope) && !previous.contains(&name) {
            return Err(
                AppError::forbidden(format!("Your account lacks the permissions behind the scope {name}"))
                    .with_code("TOKEN_SCOPE_UNAVAILABLE"),
            );
        }
        scopes.push(name);
    }
    Ok(scopes)
}

fn usable_scopes(access: &Access) -> Vec<Scope> {
    openapi::usable_scopes(|requirement| access.meets_somewhere(requirement))
}

/// Stations the token already has may be gone or hidden by now.
async fn check_stations(db: &PgPool, access: &Access, ids: &[Uuid], previous: &[Uuid]) -> Result<Vec<Uuid>, AppError> {
    let mut stations = ids.to_vec();
    stations.sort_unstable();
    stations.dedup();
    let existing: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM stations WHERE id = ANY($1)")
        .bind(&stations)
        .fetch_all(db)
        .await
        .db_error("failed to look up the stations of an API token")?;
    let known = |id: &Uuid| previous.contains(id) || (existing.contains(id) && access.sees(*id));
    if stations.is_empty() || !stations.iter().all(known) {
        return Err(AppError::bad_request("Choose at least one of your stations".into()).with_code("TOKEN_STATIONS_INVALID"));
    }
    Ok(stations)
}

/// The scopes the account can give to a token.
pub async fn list_scopes(Extension(access): Extension<Arc<Access>>) -> Json<Vec<Scope>> {
    Json(usable_scopes(&access))
}

pub async fn list_api_keys(Extension(auth_user): Extension<AuthUser>, State(db): State<PgPool>) -> Result<Json<Vec<ApiKey>>, AppError> {
    sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM api_keys WHERE user_id = $1 ORDER BY created_at DESC"
    ))
    .bind(auth_user.id)
    .fetch_all(&db)
    .await
    .db_error("failed to list API tokens")
    .map(Json)
}

pub async fn create_api_key(
    Extension(auth_user): Extension<AuthUser>,
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    Json(req): Json<CreateApiKeyRequest>,
) -> Result<(StatusCode, Json<CreatedApiKey>), AppError> {
    let name = check_name(&req.name)?;
    check_expiry(req.expires_at)?;
    let scopes = match &req.scopes {
        Some(names) => Some(check_scopes(&access, names, &[])?),
        None => None,
    };
    let station_ids = match &req.station_ids {
        Some(ids) => Some(check_stations(&db, &access, ids, &[]).await?),
        None => None,
    };
    let (key, key_hash, key_prefix) = generate_api_key();

    let api_key = sqlx::query_as(&format!(
        "INSERT INTO api_keys (user_id, name, key_hash, key_prefix, expires_at, scopes, station_ids) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING {COLUMNS}"
    ))
    .bind(auth_user.id)
    .bind(name)
    .bind(key_hash)
    .bind(key_prefix)
    .bind(req.expires_at)
    .bind(scopes)
    .bind(station_ids)
    .fetch_one(&db)
    .await
    .db_error("failed to create an API token")?;

    Ok((StatusCode::CREATED, Json(CreatedApiKey { api_key, key })))
}

fn not_found() -> AppError {
    AppError::not_found("API token not found".into())
}

pub async fn update_api_key(
    Extension(auth_user): Extension<AuthUser>,
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateApiKeyRequest>,
) -> Result<Json<ApiKey>, AppError> {
    let mut key: ApiKey = sqlx::query_as(&format!("SELECT {COLUMNS} FROM api_keys WHERE id = $1 AND user_id = $2"))
        .bind(id)
        .bind(auth_user.id)
        .fetch_optional(&db)
        .await
        .db_error("failed to find an API token")?
        .ok_or_else(not_found)?;

    if let Some(name) = &req.name {
        key.name = check_name(name)?.to_owned();
    }
    if let Some(is_active) = req.is_active {
        key.is_active = is_active;
    }
    if let Some(expires_at) = req.expires_at.filter(|at| *at != key.expires_at) {
        check_expiry(expires_at)?;
        key.expires_at = expires_at;
    }
    if let Some(scopes) = &req.scopes {
        key.scopes = match scopes {
            Some(names) => Some(check_scopes(&access, names, key.scopes.as_deref().unwrap_or_default())?),
            None => None,
        };
    }
    if let Some(stations) = &req.station_ids {
        key.station_ids = match stations {
            Some(ids) => Some(check_stations(&db, &access, ids, key.station_ids.as_deref().unwrap_or_default()).await?),
            None => None,
        };
    }

    sqlx::query_as(&format!(
        "UPDATE api_keys SET name = $2, is_active = $3, expires_at = $4, scopes = $5, station_ids = $6 \
         WHERE id = $1 RETURNING {COLUMNS}"
    ))
    .bind(id)
    .bind(key.name)
    .bind(key.is_active)
    .bind(key.expires_at)
    .bind(key.scopes)
    .bind(key.station_ids)
    .fetch_optional(&db)
    .await
    .db_error("failed to update an API token")?
    .map(Json)
    .ok_or_else(not_found)
}

pub async fn delete_api_key(
    Extension(auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let result = sqlx::query("DELETE FROM api_keys WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(auth_user.id)
        .execute(&db)
        .await
        .db_error("failed to delete an API token")?;

    if result.rows_affected() == 0 {
        return Err(not_found());
    }

    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn test_generate_api_key_starts_with_sur() {
        let (full, _, _) = generate_api_key();
        assert!(full.starts_with("sur_"));
    }

    #[test]
    fn test_generate_api_key_format() {
        let (full, hash, prefix) = generate_api_key();
        assert_eq!(full.len(), 4 + 40);
        assert_eq!(prefix.len(), 4 + 8);
        assert_eq!(prefix, &full[..12]);
        assert_eq!(hash.len(), 64);
        let expected_hash = hex::encode(Sha256::digest(full.as_bytes()));
        assert_eq!(hash, expected_hash);
    }

    #[test]
    fn test_generate_api_key_unique() {
        let (full1, _, _) = generate_api_key();
        let (full2, _, _) = generate_api_key();
        assert_ne!(full1, full2);
    }
}
