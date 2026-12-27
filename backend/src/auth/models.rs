use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::{PgTypeInfo, PgValueRef};
use sqlx::{Decode, Encode, Postgres, Type};
use uuid::Uuid;

use crate::auth::permissions::PermissionSummary;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    #[serde(rename = "admin")]
    Admin,
    /// Permissions come from the roles assigned to the account.
    #[serde(rename = "user")]
    User,
    #[serde(rename = "demo")]
    Demo,
}

impl Type<Postgres> for Role {
    fn type_info() -> PgTypeInfo {
        PgTypeInfo::with_name("text")
    }
}

impl Encode<'_, Postgres> for Role {
    fn encode_by_ref(
        &self,
        buf: &mut sqlx::postgres::PgArgumentBuffer,
    ) -> Result<sqlx::encode::IsNull, Box<dyn std::error::Error + Send + Sync>> {
        let s = self.to_string();
        <String as Encode<Postgres>>::encode(s, buf)
    }
}

impl<'r> Decode<'r, Postgres> for Role {
    fn decode(value: PgValueRef<'r>) -> Result<Self, Box<dyn std::error::Error + Send + Sync + 'static>> {
        let s = <&str as Decode<'r, Postgres>>::decode(value)?;
        s.parse::<Role>().map_err(|_| {
            Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid role value"))
                as Box<dyn std::error::Error + Send + Sync + 'static>
        })
    }
}

impl std::fmt::Display for Role {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Role::Admin => write!(f, "admin"),
            Role::User => write!(f, "user"),
            Role::Demo => write!(f, "demo"),
        }
    }
}

impl std::str::FromStr for Role {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "admin" => Ok(Role::Admin),
            "user" => Ok(Role::User),
            "demo" => Ok(Role::Demo),
            _ => Err(()),
        }
    }
}

#[derive(Debug, sqlx::FromRow)]
pub struct User {
    pub id: Uuid,
    pub username: String,
    pub password_hash: String,
    pub role: Role,
    pub is_active: bool,
    /// Raised to sign the account out everywhere; part of every token.
    pub token_version: i32,
}

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Deserialize)]
pub struct SetupRequest {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Serialize)]
pub struct SetupStatus {
    pub setup_complete: bool,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct UserResponse {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub role: Role,
    pub is_active: bool,
    pub last_login_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub role_ids: Vec<Uuid>,
    pub two_factor_enabled: bool,
}

/// The signed-in account with everything it may do.
#[derive(Debug, Serialize)]
pub struct CurrentUserResponse {
    #[serde(flatten)]
    pub user: UserResponse,
    pub permissions: PermissionSummary,
}

#[derive(Debug, Serialize)]
pub struct AuthResponse {
    pub access_token: String,
    pub refresh_token: String,
    pub user: CurrentUserResponse,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum LoginResponse {
    SignedIn(Box<AuthResponse>),
    /// The password was right, a code from the app is still missing.
    Challenge {
        two_factor_required: bool,
        challenge: String,
    },
}

#[derive(Debug, Deserialize)]
pub struct TwoFactorLoginRequest {
    pub challenge: String,
    pub code: String,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct TwoFactorStatus {
    pub enabled: bool,
    pub recovery_codes_left: i64,
}

#[derive(Debug, Deserialize)]
pub struct TwoFactorSetupRequest {
    pub password: String,
}

#[derive(Debug, Serialize)]
pub struct TwoFactorSetupResponse {
    pub secret: String,
    pub uri: String,
}

#[derive(Debug, Deserialize)]
pub struct TwoFactorCodeRequest {
    pub code: String,
}

#[derive(Debug, Deserialize)]
pub struct DisableTwoFactorRequest {
    pub password: String,
    pub code: String,
}

#[derive(Debug, Serialize)]
pub struct RecoveryCodesResponse {
    pub recovery_codes: Vec<String>,
}

/// Turning it on ends every session, so this one gets new tokens.
#[derive(Debug, Serialize)]
pub struct TwoFactorEnabledResponse {
    pub recovery_codes: Vec<String>,
    #[serde(flatten)]
    pub session: AuthResponse,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateUserRequest {
    pub username: String,
    pub password: String,
    pub role: String,
    #[serde(default)]
    pub display_name: String,
    /// Only accounts of the type `user` have roles; ignored for the others.
    #[serde(default)]
    pub role_ids: Vec<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateUserRequest {
    pub role: Option<String>,
    pub display_name: Option<String>,
    pub is_active: Option<bool>,
    pub role_ids: Option<Vec<Uuid>>,
    pub password: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateAccountRequest {
    pub display_name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String,
    pub exp: usize,
    pub iat: usize,
    pub purpose: TokenPurpose,
    /// Missing in tokens issued before versions existed.
    #[serde(default)]
    pub token_version: i32,
    /// See `auth/sessions.rs`. Missing in the challenge of a login, and in
    /// tokens issued before sessions existed, which no longer work.
    #[serde(default, rename = "sid", skip_serializing_if = "Option::is_none")]
    pub session: Option<Uuid>,
    /// Hash of the refresh token this one took the place of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenPurpose {
    Access,
    Refresh,
    /// Proves that the password was right; good for the second step only.
    TwoFactor,
    /// A DJ on their own page. Opens nothing of the panel, see `live::portal`.
    Dj,
}
