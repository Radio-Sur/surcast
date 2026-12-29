//! Hashes of passwords, of accounts and of DJs. New ones are bcrypt; those
//! imported from AzuraCast are mostly Argon2.

use std::future::Future;
use std::time::Duration;

use argon2::{Algorithm, Argon2, Params, PasswordHash, PasswordVerifier, Version, MIN_SALT_LEN};
use bcrypt::DEFAULT_COST;
use tokio::sync::Semaphore;
use tokio::time::Instant;

use crate::errors::{AppError, DbResult};

/// bcrypt ignores everything beyond.
pub(crate) const BCRYPT_BYTES: usize = 72;

/// Checked in place of an account that does not exist, so that the answer
/// takes as long as for a wrong password. The hash of a random, discarded
/// password.
pub(crate) const NOBODY: &str = "$2y$12$fPPzIGnRTlNxYumI.WiSkeq4b8h5Q.uxXb1GxGeMyxfB6//YV/CvS";

/// A hash says itself how much work and memory its check takes. PHP asks for
/// 64 MiB, 4 passes and 1 lane.
const MAX_ARGON2_KIB: u32 = 256 * 1024;
const MAX_ARGON2_PASSES: u32 = 16;
const MAX_ARGON2_LANES: u32 = 16;
/// Each step doubles the time; this is about 4 seconds.
const MAX_BCRYPT_COST: u32 = 16;

/// Many logins at once must not use up the memory.
static ARGON2_CHECKS: Semaphore = Semaphore::const_new(2);

/// What a refused login takes at least. Longer than any usual hash needs, so
/// that the time does not tell which accounts exist, or were imported.
pub(crate) const REFUSAL_TIME: Duration = Duration::from_secs(1);

/// Runs `login` and holds back an error until [`REFUSAL_TIME`] is over.
pub(crate) async fn hold_refusal<T, E>(login: impl Future<Output = Result<T, E>>) -> Result<T, E> {
    let earliest = Instant::now() + REFUSAL_TIME;
    let result = login.await;
    if result.is_err() {
        tokio::time::sleep_until(earliest).await;
    }
    result
}

pub(crate) async fn hash(password: String) -> Result<String, AppError> {
    tokio::task::spawn_blocking(move || bcrypt::hash(password, DEFAULT_COST))
        .await
        .map_err(|_| AppError::internal("Password hashing task failed".into()))?
        .db_error("failed to hash password")
}

/// A hash that cannot be checked belongs to no password.
pub(crate) async fn verify(password: String, mut hash: String) -> Result<bool, AppError> {
    let refused = check(&hash).err();
    if let Some(reason) = refused {
        tracing::warn!("a stored password hash is not used: {reason}");
        hash = NOBODY.to_owned();
    }
    let permit = if is_argon2(&hash) {
        Some(ARGON2_CHECKS.acquire().await.expect("never closed"))
    } else {
        None
    };
    let correct = tokio::task::spawn_blocking(move || {
        // Held to the end, also when nobody waits for the answer any more.
        let _permit = permit;
        matches(password.as_bytes(), &hash)
    })
    .await
    .map_err(|_| AppError::internal("Password verification task failed".into()))?;
    Ok(correct && refused.is_none())
}

/// The hash to store in place of `hash`, which was just checked with
/// `password`. `None` when it can stay.
pub(crate) async fn renew(password: &str, hash: &str) -> Result<Option<String>, AppError> {
    if is_argon2(hash) && password.len() <= BCRYPT_BYTES {
        self::hash(password.to_owned()).await.map(Some)
    } else {
        Ok(None)
    }
}

pub(crate) fn is_argon2(hash: &str) -> bool {
    hash.starts_with("$argon2")
}

/// Whether any password can match the hash.
pub(crate) fn is_usable(hash: &str) -> bool {
    check(hash).is_ok()
}

fn matches(password: &[u8], hash: &str) -> bool {
    if is_argon2(hash) {
        PasswordHash::new(hash).is_ok_and(|hash| Argon2::default().verify_password(password, &hash).is_ok())
    } else {
        bcrypt::verify(password, hash).unwrap_or(false)
    }
}

const UNREADABLE: &str = "it is unreadable";
const TOO_EXPENSIVE: &str = "it takes too much time or memory";

/// Says what is wrong with a hash, without the work of checking a password.
fn check(hash: &str) -> Result<(), &'static str> {
    if is_argon2(hash) {
        return check_argon2(hash);
    }
    match hash.parse::<bcrypt::HashParts>() {
        Ok(parts) if parts.get_cost() > MAX_BCRYPT_COST => Err(TOO_EXPENSIVE),
        Ok(parts) if parts.get_cost() >= 4 => Ok(()),
        _ => Err(UNREADABLE),
    }
}

fn check_argon2(hash: &str) -> Result<(), &'static str> {
    let hash = PasswordHash::new(hash).map_err(|_| UNREADABLE)?;
    let number = |name: &str| hash.params.get_decimal(name).ok_or(UNREADABLE);
    // First, because `Params` calculates with them.
    if number("m")? > MAX_ARGON2_KIB || number("t")? > MAX_ARGON2_PASSES || number("p")? > MAX_ARGON2_LANES {
        return Err(TOO_EXPENSIVE);
    }
    let mut buffer = [0; 64];
    let salt_bytes = hash.salt.and_then(|salt| salt.decode_b64(&mut buffer).ok().map(|salt| salt.len()));
    let readable = Algorithm::try_from(hash.algorithm).is_ok()
        && hash.version.is_some_and(|version| Version::try_from(version).is_ok())
        && Params::try_from(&hash).is_ok()
        && salt_bytes.is_some_and(|bytes| bytes >= MIN_SALT_LEN)
        && hash.hash.is_some();
    if readable {
        Ok(())
    } else {
        Err(UNREADABLE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Made by PHP for an account of AzuraCast.
    const PHP: &str = "$argon2id$v=19$m=65536,t=4,p=1$THlqMlZremJEdHZoZmc1QQ$Q3ehZjUUYwhQAV571IHFXDnFnAQjfO2ugYQ/ADqXfI4";

    async fn verify(password: &str, hash: &str) -> bool {
        super::verify(password.into(), hash.into()).await.unwrap()
    }

    /// Another cost would tell unknown usernames apart by the response time.
    #[test]
    fn the_hash_for_unknown_users_costs_as_much_as_a_real_one() {
        let parts: bcrypt::HashParts = NOBODY.parse().unwrap();
        assert_eq!(parts.get_cost(), DEFAULT_COST);
        assert!(!bcrypt::verify("password123", NOBODY).unwrap());
    }

    #[tokio::test]
    async fn only_refusals_are_held_back() {
        let started = Instant::now();
        assert_eq!(hold_refusal(async { Ok::<_, ()>(1) }).await, Ok(1));
        assert!(started.elapsed() < REFUSAL_TIME);

        let started = Instant::now();
        assert_eq!(hold_refusal(async { Err::<(), _>(2) }).await, Err(2));
        assert!(started.elapsed() >= REFUSAL_TIME);

        let started = Instant::now();
        let slow = async {
            tokio::time::sleep(REFUSAL_TIME).await;
            Err::<(), _>(3)
        };
        assert_eq!(hold_refusal(slow).await, Err(3));
        assert!(started.elapsed() < REFUSAL_TIME * 2, "the time of the check counts");
    }

    #[tokio::test]
    async fn every_kind_of_argon2_is_checked() {
        assert!(is_usable(PHP));
        assert!(verify("Redaktor-Haslo-9", PHP).await);
        for hash in [
            "$argon2i$v=19$m=1024,t=2,p=1$UGhwU2FsdE9mMTZCeXRlcw$mqQd6P9BAfeNM/7omCx6y3P/qxxzSc3vYS6aHqT0tD4",
            "$argon2d$v=19$m=1024,t=2,p=1$UGhwU2FsdE9mMTZCeXRlcw$vXVjXt5sqAO392LqF/U3Q4ZribPzPpnJyvLnVqmMp0M",
        ] {
            assert!(verify("correct horse", hash).await, "{hash}");
            assert!(!verify("correct horse ", hash).await, "{hash}");
        }
    }

    /// Checking them would take minutes, or more memory than there is.
    #[tokio::test]
    async fn expensive_hashes_are_refused_without_checking_them() {
        for costs in [
            "m=262145,t=4,p=1",
            "m=65536,t=17,p=1",
            "m=65536,t=4,p=17",
            "m=65536,t=4,p=4294967295",
        ] {
            assert_eq!(check(&PHP.replace("m=65536,t=4,p=1", costs)), Err(TOO_EXPENSIVE), "{costs}");
        }
        assert!(is_usable(&PHP.replace("m=65536,t=4,p=1", "m=262144,t=16,p=16")));
        assert_eq!(check(&NOBODY.replace("$12$", "$31$")), Err(TOO_EXPENSIVE));

        let greedy = PHP.replace("m=65536,t=4", "m=4294967295,t=4294967295");
        assert!(!verify("Redaktor-Haslo-9", &greedy).await);
    }

    #[tokio::test]
    async fn a_broken_hash_is_a_wrong_password() {
        let salt = "THlqMlZremJEdHZoZmc1QQ";
        for broken in [
            String::new(),
            "!".into(),
            "secret".into(),
            NOBODY[..59].into(),
            NOBODY.replace("$12$", "$03$"),
            "$argon2id$".into(),
            PHP[..PHP.rfind('$').unwrap()].into(),
            PHP.replace("argon2id", "argon2x"),
            PHP.replace("v=19", "v=20"),
            PHP.replace(",p=1", ""),
            PHP.replace(",p=1", ",p=0"),
            PHP.replace(salt, "c2hvcnQ"),
            format!("{PHP}$"),
        ] {
            assert_eq!(check(&broken), Err(UNREADABLE), "{broken}");
        }
        assert!(!verify("", "").await);
    }
}
