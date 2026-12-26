//! Passwords of DJ accounts.

use bcrypt::DEFAULT_COST;
use sqlx::PgPool;
use uuid::Uuid;

use super::repository;
use crate::errors::{AppError, DbResult};

/// bcrypt ignores everything beyond.
const MAX_BYTES: usize = 72;

/// Checked in place of an account that does not exist, so the answer takes
/// as long as for one that does. Nothing hashes to it.
const NOBODY: &str = "$2b$12$abcdefghijklmnopqrstuuuuuuuuuuuuuuuuuuuuuuuuuuuuuuuuu";
const _: () = assert!(DEFAULT_COST == 12);

pub(super) async fn hash(password: String) -> Result<String, AppError> {
    if !(8..=MAX_BYTES).contains(&password.len()) {
        return Err(AppError::bad_request("Password must contain 8–72 bytes".into()).with_code("PASSWORD_INVALID"));
    }
    tokio::task::spawn_blocking(move || bcrypt::hash(password, DEFAULT_COST))
        .await
        .map_err(|_| AppError::internal("Password hashing task failed".into()))?
        .db_error("failed to hash password")
}

/// The DJ account with these credentials on a station, given by slug or id.
pub(super) async fn verify(db: &PgPool, station: &str, username: &str, password: &str) -> Result<Option<Uuid>, AppError> {
    let mut login = repository::find_login(db, station, username).await?;
    let mut password = password;
    // Some software (Traktor, VirtualDJ) has no field for a username and always
    // sends "source". The password field then takes "username:password".
    if login.is_none() && matches!(username, "" | "source") {
        if let Some((name, rest)) = password.split_once(':') {
            login = repository::find_login(db, station, name).await?;
            password = rest;
        }
    }
    let (streamer_id, hash) = match login {
        Some(login) => (Some(login.streamer_id), login.password_hash),
        None => (None, NOBODY.to_owned()),
    };
    let fits = password.len() <= MAX_BYTES;
    let password = password.to_owned();
    let correct = tokio::task::spawn_blocking(move || bcrypt::verify(password, &hash))
        .await
        .map_err(|_| AppError::internal("Password verification task failed".into()))?
        .db_error("failed to verify password")?;
    Ok(streamer_id.filter(|_| correct && fits))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_placeholder_is_a_valid_hash_nobody_knows() {
        assert!(!bcrypt::verify("", NOBODY).unwrap());
    }
}
