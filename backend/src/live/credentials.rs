//! Passwords of DJ accounts.

use sqlx::PgPool;

use super::repository::{self, Login};
use crate::auth::passwords::{self, BCRYPT_BYTES, NOBODY};
use crate::errors::AppError;

pub(super) async fn hash(password: String) -> Result<String, AppError> {
    if !(8..=BCRYPT_BYTES).contains(&password.len()) {
        return Err(AppError::bad_request("Password must contain 8–72 bytes".into()).with_code("PASSWORD_INVALID"));
    }
    passwords::hash(password).await
}

/// The DJ account with these credentials on a station, given by slug or id.
/// It has the hash that is stored now: an imported one is replaced here.
pub(super) async fn verify(db: &PgPool, station: &str, username: &str, password: &str) -> Result<Option<Login>, AppError> {
    loop {
        let Some((mut login, password)) = check(db, station, username, password).await? else {
            return Ok(None);
        };
        let Some(renewed) = passwords::renew(password, &login.password_hash).await? else {
            return Ok(Some(login));
        };
        if repository::replace_password_hash(db, &login, &renewed).await? {
            login.password_hash = renewed;
            return Ok(Some(login));
        }
        // Another login of the DJ was faster, or the password was changed.
    }
}

/// The account and the password without a username in front.
async fn check<'a>(db: &PgPool, station: &str, username: &str, password: &'a str) -> Result<Option<(Login, &'a str)>, AppError> {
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
    let hash = login
        .as_ref()
        .map_or_else(|| NOBODY.to_owned(), |login| login.password_hash.clone());
    let fits = password.len() <= BCRYPT_BYTES || passwords::is_argon2(&hash);
    let correct = passwords::verify(password.to_owned(), hash).await?;
    Ok(login.filter(|_| correct && fits).map(|login| (login, password)))
}

#[cfg(test)]
mod tests {
    use chrono::{TimeDelta, Utc};

    use super::*;
    use crate::events::testsupport::{station, user};
    use crate::test_db::run_with_test_db;

    /// Two at once, as when DJ software connects and sends a title.
    #[tokio::test]
    async fn the_first_logins_replace_an_imported_hash() {
        run_with_test_db(async |db| {
            // Of "correct horse".
            let argon2 = "$argon2i$v=19$m=1024,t=2,p=1$UGhwU2FsdE9mMTZCeXRlcw$mqQd6P9BAfeNM/7omCx6y3P/qxxzSc3vYS6aHqT0tD4";
            let station_id = station(db, "Radio", user(db, "owner", "user").await).await;
            sqlx::query("INSERT INTO station_streamers (station_id, username, password_hash) VALUES ($1, 'ana', $2)")
                .bind(station_id)
                .bind(argon2)
                .execute(&db.pool)
                .await
                .unwrap();
            let stored = async || repository::find_login(db, "radio", "ana").await.unwrap().unwrap();
            let expires_at = Utc::now() + TimeDelta::hours(1);
            let session = repository::start_session(db, &stored().await, expires_at).await.unwrap().unwrap();

            assert!(verify(db, "radio", "ana", "wrong horse").await.unwrap().is_none());
            assert_eq!(stored().await.password_hash, argon2);
            let (first, second) = tokio::join!(
                verify(db, "radio", "ana", "correct horse"),
                verify(db, "radio", "source", "ana:correct horse"),
            );
            let renewed = stored().await.password_hash;
            assert!(renewed.starts_with("$2b$12$"), "{renewed}");
            for login in [first, second] {
                assert_eq!(login.unwrap().expect("the password is right").password_hash, renewed);
            }
            let account = repository::find_signed_in(db, session).await.unwrap();
            assert!(account.is_some(), "the DJ stays signed in");
        })
        .await;
    }

    #[tokio::test]
    async fn only_bcrypt_limits_the_length_of_a_password() {
        run_with_test_db(async |db| {
            let station_id = station(db, "Radio", user(db, "owner", "user").await).await;
            let add = async |username: &str, hash: &str| {
                sqlx::query("INSERT INTO station_streamers (station_id, username, password_hash) VALUES ($1, $2, $3)")
                    .bind(station_id)
                    .bind(username)
                    .bind(hash)
                    .execute(&db.pool)
                    .await
                    .unwrap();
            };
            // Of 80 times "x".
            let argon2 = "$argon2id$v=19$m=1024,t=2,p=1$UGhwU2FsdE9mMTZCeXRlcw$hOrz+u7VSEVZjNRbiWSohsy9X7I7AvSiqINpnq6wJSI";
            add("imported", argon2).await;
            add("bcrypt", &bcrypt::hash("x".repeat(72), 4).unwrap()).await;
            add("broken", "$argon2id$v=19$nonsense").await;
            let signs_in =
                async |username: &str, length: usize| verify(db, "radio", username, &"x".repeat(length)).await.unwrap().is_some();
            assert!(signs_in("imported", 80).await);
            assert!(!signs_in("imported", 72).await);
            assert!(signs_in("bcrypt", 72).await);
            assert!(!signs_in("bcrypt", 80).await);
            assert!(!signs_in("broken", 8).await);
        })
        .await;
    }
}
