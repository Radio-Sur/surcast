//! One-time codes from an authenticator app (RFC 6238) as the second step of
//! signing in, and recovery codes for when the app is out of reach.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use chrono::Utc;
use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, KeyInit, Mac};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use subtle::{ConditionallySelectable, ConstantTimeEq};
use uuid::Uuid;

use crate::api::AppState;
use crate::auth::handlers::{changed_meanwhile, confirm_password, signed_in};
use crate::auth::middleware::{decode_token, AuthUser, CurrentSession};
use crate::auth::models::*;
use crate::auth::repository::{self, user_not_found, TwoFactor};
use crate::auth::sessions::{self, Client};
use crate::auth::throttle::{ClientAddress, LoginThrottle, ThrottleKey};
use crate::config::Config;
use crate::errors::{AppError, DbResult};

const ISSUER: &str = "Surcast";
const STEP_SECONDS: i64 = 30;
const DIGITS: usize = 6;

const RECOVERY_CODES: usize = 10;
const RECOVERY_LENGTH: usize = 16;
/// Without letters that look like a digit or like each other.
const RECOVERY_ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";

/// `/api/account/two-factor`: turning it on and off.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/account/two-factor", get(status))
        .route("/api/account/two-factor/setup", post(setup))
        .route("/api/account/two-factor/enable", post(enable))
        .route("/api/account/two-factor/disable", post(disable))
        .route("/api/account/two-factor/recovery-codes", post(renew_recovery_codes))
        .route("/api/users/{id}/two-factor", delete(reset))
}

/// The second step of a login; needs no session.
pub fn login_routes() -> Router<AppState> {
    Router::new().route("/api/auth/login/two-factor", post(login))
}

async fn login(
    State(db): State<PgPool>,
    State(config): State<Config>,
    Extension(throttle): Extension<Arc<LoginThrottle>>,
    client: Client,
    Json(req): Json<TwoFactorLoginRequest>,
) -> Result<Json<AuthResponse>, AppError> {
    let expired = || AppError::unauthorized("The sign-in took too long, enter the password again".into()).with_code("TWO_FACTOR_EXPIRED");
    let challenge = decode_token(&req.challenge, &config.jwt_secret, TokenPurpose::TwoFactor).map_err(|_| expired())?;
    let user = repository::find_user_by_id(&db, challenge.id)
        .await?
        .filter(|user| user.is_active && user.token_version == challenge.token_version)
        .ok_or_else(expired)?;
    let attempt = ThrottleKey::new(&user.username, client.address);
    throttle.attempt_code(attempt, user.id)?;

    let mut tx = db.begin().await.db_error("begin second step")?;
    let user = repository::record_login(&mut *tx, &user).await?.ok_or_else(expired)?;
    let two_factor = repository::lock_two_factor(&mut tx, user.id)
        .await?
        .filter(|two_factor| two_factor.confirmed)
        .ok_or_else(expired)?;
    if !accept(&mut tx, user.id, &two_factor, &req.code).await? {
        return Err(AppError::unauthorized(WRONG_CODE.into()).with_code("TWO_FACTOR_INVALID"));
    }
    let tokens = sessions::start(&mut tx, &config, &user, &client).await?;
    tx.commit().await.db_error("commit second step")?;
    throttle.code_accepted(attempt, user.id);
    Ok(Json(signed_in(&db, &user, tokens).await?))
}

async fn status(Extension(auth_user): Extension<AuthUser>, State(db): State<PgPool>) -> Result<Json<TwoFactorStatus>, AppError> {
    Ok(Json(repository::two_factor_status(&db, auth_user.id).await?))
}

async fn setup(
    Extension(auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Extension(throttle): Extension<Arc<LoginThrottle>>,
    ClientAddress(address): ClientAddress,
    Json(req): Json<TwoFactorSetupRequest>,
) -> Result<Json<TwoFactorSetupResponse>, AppError> {
    let user = account(&db, &auth_user).await?;
    confirm_password(&throttle, &user, req.password, address).await?;
    let secret = Secret::generate().to_base32();
    if !repository::start_two_factor(&db, user.id, &secret).await? {
        return Err(already_enabled());
    }
    Ok(Json(TwoFactorSetupResponse {
        uri: otpauth_uri(&user.username, &secret),
        secret,
    }))
}

async fn enable(
    Extension(auth_user): Extension<AuthUser>,
    Extension(CurrentSession(session)): Extension<CurrentSession>,
    State(db): State<PgPool>,
    State(config): State<Config>,
    Extension(throttle): Extension<Arc<LoginThrottle>>,
    client: Client,
    Json(req): Json<TwoFactorCodeRequest>,
) -> Result<Json<TwoFactorEnabledResponse>, AppError> {
    let user = account(&db, &auth_user).await?;
    let attempt = ThrottleKey::new(&user.username, client.address);
    throttle.attempt_code(attempt, user.id)?;

    let mut tx = db.begin().await.db_error("begin enabling two-factor sign-in")?;
    let user = repository::invalidate_tokens(&mut tx, &user).await?.ok_or_else(changed_meanwhile)?;
    let two_factor = repository::lock_two_factor(&mut tx, user.id)
        .await?
        .ok_or_else(|| AppError::conflict("Two-factor sign-in has to be set up first".into()).with_code("TWO_FACTOR_NOT_STARTED"))?;
    if two_factor.confirmed {
        return Err(already_enabled());
    }
    // There are no recovery codes yet, so only the app can answer.
    if !accept(&mut tx, user.id, &two_factor, &req.code).await? {
        return Err(wrong_code());
    }
    let recovery_codes = new_recovery_codes(&mut tx, user.id).await?;
    let tokens = sessions::keep_only(&mut tx, &config, &user, session, &client).await?;
    tx.commit().await.db_error("commit enabling two-factor sign-in")?;
    throttle.code_accepted(attempt, user.id);
    Ok(Json(TwoFactorEnabledResponse {
        recovery_codes,
        session: signed_in(&db, &user, tokens).await?,
    }))
}

async fn disable(
    Extension(auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Extension(throttle): Extension<Arc<LoginThrottle>>,
    ClientAddress(address): ClientAddress,
    Json(req): Json<DisableTwoFactorRequest>,
) -> Result<StatusCode, AppError> {
    let user = account(&db, &auth_user).await?;
    confirm_password(&throttle, &user, req.password, address).await?;
    let attempt = ThrottleKey::new(&user.username, address);
    throttle.attempt_code(attempt, user.id)?;

    let mut tx = db.begin().await.db_error("begin disabling two-factor sign-in")?;
    require_code(&mut tx, user.id, &req.code).await?;
    repository::remove_two_factor(&mut tx, user.id).await?;
    tx.commit().await.db_error("commit disabling two-factor sign-in")?;
    throttle.code_accepted(attempt, user.id);
    Ok(StatusCode::NO_CONTENT)
}

async fn renew_recovery_codes(
    Extension(auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Extension(throttle): Extension<Arc<LoginThrottle>>,
    ClientAddress(address): ClientAddress,
    Json(req): Json<TwoFactorCodeRequest>,
) -> Result<Json<RecoveryCodesResponse>, AppError> {
    let user = account(&db, &auth_user).await?;
    let attempt = ThrottleKey::new(&user.username, address);
    throttle.attempt_code(attempt, user.id)?;

    let mut tx = db.begin().await.db_error("begin renewing recovery codes")?;
    require_code(&mut tx, user.id, &req.code).await?;
    let recovery_codes = new_recovery_codes(&mut tx, user.id).await?;
    tx.commit().await.db_error("commit renewing recovery codes")?;
    throttle.code_accepted(attempt, user.id);
    Ok(Json(RecoveryCodesResponse { recovery_codes }))
}

/// For an administrator, when someone lost both the app and the recovery codes.
async fn reset(Extension(auth_user): Extension<AuthUser>, State(db): State<PgPool>, Path(id): Path<Uuid>) -> Result<StatusCode, AppError> {
    if id == auth_user.id {
        // It would let a stolen session skip the password and the code.
        return Err(AppError::forbidden("Turn off your own two-factor sign-in with a code".into()).with_code("TWO_FACTOR_OWN_RESET"));
    }
    if !repository::reset_two_factor(&db, id).await? {
        return Err(user_not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn account(db: &PgPool, auth_user: &AuthUser) -> Result<User, AppError> {
    repository::find_user_by_id(db, auth_user.id).await?.ok_or_else(user_not_found)
}

const WRONG_CODE: &str = "The code is wrong or was already used";

/// Not 401 as at the login: the session itself is fine.
fn wrong_code() -> AppError {
    AppError::bad_request(WRONG_CODE.into()).with_code("TWO_FACTOR_INVALID")
}

fn already_enabled() -> AppError {
    AppError::conflict("Two-factor sign-in is already on".into()).with_code("TWO_FACTOR_ALREADY_ENABLED")
}

/// Checks and uses up a code of an account that has two-factor sign-in on.
async fn require_code(conn: &mut PgConnection, user_id: Uuid, code: &str) -> Result<(), AppError> {
    let two_factor = repository::lock_two_factor(conn, user_id)
        .await?
        .filter(|two_factor| two_factor.confirmed)
        .ok_or_else(|| AppError::conflict("Two-factor sign-in is off".into()).with_code("TWO_FACTOR_NOT_ENABLED"))?;
    if accept(conn, user_id, &two_factor, code).await? {
        Ok(())
    } else {
        Err(wrong_code())
    }
}

/// Whether the code from the app or the recovery code is right. It counts as
/// used once the transaction that locked `two_factor` is committed.
async fn accept(conn: &mut PgConnection, user_id: Uuid, two_factor: &TwoFactor, code: &str) -> Result<bool, AppError> {
    match EnteredCode::parse(code) {
        Some(EnteredCode::App(code)) => {
            let now = Utc::now().timestamp() / STEP_SECONDS;
            let secret = Secret::parse(&two_factor.secret)?;
            let Some(step) = secret.matching_step(code, now, two_factor.last_used_step) else {
                return Ok(false);
            };
            repository::use_two_factor_step(conn, user_id, step).await?;
            Ok(true)
        }
        Some(EnteredCode::Recovery(code)) => repository::use_recovery_code(conn, user_id, &hash_recovery_code(&code)).await,
        None => Ok(false),
    }
}

/// Replaces the recovery codes. Only their hashes are kept.
async fn new_recovery_codes(conn: &mut PgConnection, user_id: Uuid) -> Result<Vec<String>, AppError> {
    let codes: Vec<String> = (0..RECOVERY_CODES).map(|_| random_recovery_code()).collect();
    let hashes: Vec<String> = codes.iter().map(|code| hash_recovery_code(code)).collect();
    repository::replace_recovery_codes(conn, user_id, &hashes).await?;
    Ok(codes.iter().map(|code| in_groups(code)).collect())
}

fn random_recovery_code() -> String {
    rand::random::<[u8; RECOVERY_LENGTH]>()
        .iter()
        .map(|byte| char::from(RECOVERY_ALPHABET[usize::from(byte % 32)]))
        .collect()
}

/// 80 random bits cannot be guessed from a fast hash either.
fn hash_recovery_code(code: &str) -> String {
    hex::encode(Sha256::digest(code))
}

/// `k7qm2xvp9rhtc4da` as `k7qm-2xvp-9rht-c4da`.
fn in_groups(code: &str) -> String {
    code.as_bytes().chunks(4).map(String::from_utf8_lossy).collect::<Vec<_>>().join("-")
}

fn otpauth_uri(username: &str, secret: &str) -> String {
    let account = utf8_percent_encode(username, NON_ALPHANUMERIC);
    format!("otpauth://totp/{ISSUER}:{account}?secret={secret}&issuer={ISSUER}&algorithm=SHA1&digits={DIGITS}&period={STEP_SECONDS}")
}

/// The secret in an `otpauth://` address of another program, as it is stored
/// here. `None` when the app shows codes for it that are not accepted here.
pub(crate) fn secret_from_uri(uri: &str) -> Option<String> {
    let uri = reqwest::Url::parse(uri.trim()).ok()?;
    if uri.scheme() != "otpauth" || !uri.host_str()?.eq_ignore_ascii_case("totp") {
        return None;
    }
    let mut secret = None;
    for (name, value) in uri.query_pairs() {
        let value = value.trim();
        let is_known = match &*name {
            "secret" => {
                secret = normalize_secret(value);
                true
            }
            "algorithm" => value.eq_ignore_ascii_case("SHA1"),
            "digits" => value.parse() == Ok(DIGITS),
            "period" => value.parse() == Ok(STEP_SECONDS),
            "epoch" => value.parse() == Ok(0_i64),
            _ => true,
        };
        if !is_known {
            return None;
        }
    }
    secret
}

/// Base32 as [`Secret::parse`] reads it.
fn normalize_secret(entered: &str) -> Option<String> {
    let secret: String = entered
        .chars()
        .filter(|character| !character.is_whitespace() && *character != '=')
        .map(|character| character.to_ascii_uppercase())
        .collect();
    let is_valid = !secret.is_empty() && BASE32_NOPAD.decode(secret.as_bytes()).is_ok();
    is_valid.then_some(secret)
}

/// What someone typed, told apart by its length.
#[derive(Debug, PartialEq, Eq)]
enum EnteredCode {
    App(u32),
    Recovery(String),
}

impl EnteredCode {
    /// Case, spaces and dashes do not matter.
    fn parse(entered: &str) -> Option<Self> {
        let code: String = entered
            .chars()
            .filter(|character| character.is_alphanumeric())
            .map(|character| match character.to_ascii_lowercase() {
                'o' => '0',
                'i' | 'l' => '1',
                other => other,
            })
            .take(RECOVERY_LENGTH + 1)
            .collect();
        if code.len() == DIGITS {
            code.parse().ok().map(Self::App)
        } else if code.len() == RECOVERY_LENGTH {
            Some(Self::Recovery(code))
        } else {
            None
        }
    }
}

/// The key shared with the authenticator app.
pub struct Secret(Vec<u8>);

impl Secret {
    fn generate() -> Self {
        Self(rand::random::<[u8; 20]>().to_vec())
    }

    pub fn parse(base32: &str) -> Result<Self, AppError> {
        BASE32_NOPAD
            .decode(base32.as_bytes())
            .map(Self)
            .map_err(|_| AppError::internal("A stored two-factor secret is damaged".into()))
    }

    fn to_base32(&self) -> String {
        BASE32_NOPAD.encode(&self.0)
    }

    /// The code the app shows during a time step (RFC 4226, section 5.3).
    pub fn code(&self, step: i64) -> u32 {
        let mut mac = Hmac::<Sha1>::new_from_slice(&self.0).expect("HMAC takes keys of any length");
        mac.update(&step.to_be_bytes());
        let hash = mac.finalize().into_bytes();
        let offset = usize::from(hash[19] & 0xf);
        let number = u32::from_be_bytes([hash[offset], hash[offset + 1], hash[offset + 2], hash[offset + 3]]);
        (number & 0x7fff_ffff) % 10_u32.pow(DIGITS as u32)
    }

    /// The step after `last_used` that `code` belongs to. One step before and
    /// after `now` make up for slow typing and clocks that differ.
    fn matching_step(&self, code: u32, now: i64, last_used: i64) -> Option<i64> {
        let mut matching = i64::MIN;
        for step in now - 1..=now + 1 {
            matching.conditional_assign(&step, self.code(step).ct_eq(&code));
        }
        (matching > last_used).then_some(matching)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The key of the test vectors in both RFCs.
    fn secret() -> Secret {
        Secret(b"12345678901234567890".to_vec())
    }

    #[test]
    fn codes_match_the_vectors_of_rfc_6238() {
        // The RFC lists eight digits; six are the end of the same number.
        for (time, code) in [
            (59, 94_287_082),
            (1_111_111_109, 7_081_804),
            (1_111_111_111, 14_050_471),
            (1_234_567_890, 89_005_924),
            (2_000_000_000, 69_279_037),
            (20_000_000_000, 65_353_130),
        ] {
            assert_eq!(secret().code(time / STEP_SECONDS), code % 1_000_000, "{time}");
        }
    }

    #[test]
    fn codes_match_the_vectors_of_rfc_4226() {
        let codes = [
            755_224, 287_082, 359_152, 969_429, 338_314, 254_676, 287_922, 162_583, 399_871, 520_489,
        ];
        for (step, code) in codes.into_iter().enumerate() {
            assert_eq!(secret().code(step as i64), code, "{step}");
        }
    }

    #[test]
    fn one_step_of_tolerance_on_both_sides() {
        let now = 1_000;
        let step_of = |step| secret().matching_step(secret().code(step), now, 0);
        assert_eq!(step_of(998), None);
        assert_eq!(step_of(999), Some(999));
        assert_eq!(step_of(1_000), Some(1_000));
        assert_eq!(step_of(1_001), Some(1_001));
        assert_eq!(step_of(1_002), None);
    }

    #[test]
    fn a_used_code_and_the_ones_before_it_are_refused() {
        let after = |used, step| secret().matching_step(secret().code(step), 1_000, used);
        assert_eq!(after(1_000, 1_000), None);
        assert_eq!(after(1_000, 999), None);
        assert_eq!(after(1_000, 1_001), Some(1_001));
    }

    #[test]
    fn secrets_of_other_programs_are_taken_when_the_codes_are_the_same() {
        const SECRET: &str = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP";
        for query in [
            "secret=JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP&issuer=AzuraCast",
            "issuer=A%26B&algorithm=sha1&digits=6&period=30&epoch=0&secret=JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP",
            "secret=jbsw%20y3dp+ehpk3pxp+jbswy3dpehpk3pxp%3D%3D%3D",
        ] {
            let uri = format!("otpauth://totp/AzuraCast:Redaktor%40Example.com?{query}");
            assert_eq!(secret_from_uri(&uri).as_deref(), Some(SECRET), "{query}");
        }
        for uri in [
            "",
            SECRET,
            "otpauth://totp/a",
            "otpauth://totp/a?secret=",
            "otpauth://totp/a?secret=not-base-32",
            "otpauth://hotp/a?secret=JBSWY3DPEHPK3PXP&counter=1",
            "otpauth://totp/a?secret=JBSWY3DPEHPK3PXP&algorithm=SHA256",
            "otpauth://totp/a?secret=JBSWY3DPEHPK3PXP&digits=8",
            "otpauth://totp/a?secret=JBSWY3DPEHPK3PXP&period=60",
            "https://totp/a?secret=JBSWY3DPEHPK3PXP",
        ] {
            assert_eq!(secret_from_uri(uri), None, "{uri}");
        }
    }

    #[test]
    fn the_secret_survives_its_text_form() {
        let secret = Secret::generate();
        let text = secret.to_base32();
        assert_eq!(text.len(), 32);
        assert_eq!(Secret::parse(&text).unwrap().0, secret.0);
        assert_eq!(super::tests::secret().to_base32(), "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
    }

    #[test]
    fn the_account_name_cannot_change_the_uri() {
        assert_eq!(
            otpauth_uri("Zoë: a&b/c?secret=x", "ABC"),
            "otpauth://totp/Surcast:Zo%C3%AB%3A%20a%26b%2Fc%3Fsecret%3Dx?secret=ABC&issuer=Surcast&algorithm=SHA1&digits=6&period=30"
        );
    }

    #[test]
    fn typed_codes_are_read_tolerantly() {
        assert_eq!(EnteredCode::parse(" 012 345 "), Some(EnteredCode::App(12_345)));
        let recovery = Some(EnteredCode::Recovery("k7qm2xvp9rht0104".into()));
        for typed in ["k7qm-2xvp-9rht-0104", " K7QM 2XVP\u{2013}9RHT oIo4 ", "k7qm2xvp9rhtOl04"] {
            assert_eq!(EnteredCode::parse(typed), recovery, "{typed}");
        }
        for typed in ["", "12345", "1234567", "12345a", "k7qm-2xvp-9rht-01045", "١٢٣٤٥٦"] {
            assert_eq!(EnteredCode::parse(typed), None, "{typed}");
        }
    }

    #[test]
    fn recovery_codes_can_be_typed_as_shown() {
        let code = random_recovery_code();
        assert_eq!(EnteredCode::parse(&in_groups(&code)), Some(EnteredCode::Recovery(code)));
    }
}
