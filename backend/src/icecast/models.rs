use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::config::Config;
use crate::errors::{AppError, DbResult};
use crate::icecast::ServerConfig;

const MAX_LISTENERS: std::ops::RangeInclusive<i32> = 1..=100_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum IcecastMode {
    Managed,
    External,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct IcecastSettings {
    pub id: Uuid,
    pub enabled: bool,
    pub mode: IcecastMode,
    pub port: i32,
    pub source_password: String,
    pub admin_user: String,
    pub admin_password: String,
    pub external_url: Option<String>,
    pub external_source_pw: Option<String>,
    pub external_admin_pw: Option<String>,
    /// For an external server without a publicly trusted certificate.
    pub external_accept_any_certificate: bool,
    /// Limit of connections to the managed server, for all stations together.
    pub max_listeners: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl IcecastSettings {
    /// What the managed server runs with; `None` when it should not run.
    pub fn managed_server(&self) -> Option<ServerConfig> {
        (self.enabled && self.mode == IcecastMode::Managed).then(|| self.server_config())
    }

    pub fn server_config(&self) -> ServerConfig {
        ServerConfig {
            port: self.port,
            source_password: self.source_password.clone(),
            admin_user: self.admin_user.clone(),
            admin_password: self.admin_password.clone(),
            max_listeners: self.max_listeners,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct IcecastSettingsUpdate {
    pub enabled: Option<bool>,
    pub mode: Option<IcecastMode>,
    pub port: Option<i32>,
    pub source_password: Option<String>,
    pub admin_user: Option<String>,
    pub admin_password: Option<String>,
    pub external_url: Option<String>,
    pub external_source_pw: Option<String>,
    pub external_admin_pw: Option<String>,
    pub external_accept_any_certificate: Option<bool>,
    pub max_listeners: Option<i32>,
}

pub async fn get_settings(pool: &PgPool) -> Result<IcecastSettings, AppError> {
    sqlx::query_as::<_, IcecastSettings>("SELECT * FROM icecast_settings ORDER BY id LIMIT 1")
        .fetch_one(pool)
        .await
        .db_error("failed to read icecast settings")
}

/// The address listeners use, without a trailing slash.
pub async fn public_url(pool: &PgPool, config: &Config) -> Result<String, AppError> {
    // `public`: demo sandboxes have an empty table of their own.
    let (panel, proxied): (String, bool) = sqlx::query_as("SELECT public_url, proxy_streams FROM public.web_settings")
        .fetch_one(pool)
        .await
        .db_error("failed to read the public address")?;
    let panel = panel.trim_end_matches('/');
    if proxied && !panel.is_empty() {
        return Ok(format!("{panel}/listen"));
    }
    let configured = config.icecast_public_url.trim_end_matches('/');
    if !configured.is_empty() {
        return Ok(configured.to_owned());
    }
    // Without `ICECAST_PUBLIC_URL` this is only a guess.
    let settings = get_settings(pool).await?;
    let external = settings
        .external_url
        .filter(|url| settings.mode == IcecastMode::External && !url.is_empty());
    Ok(external.map_or_else(|| format!("http://localhost:{}", settings.port), |url| without_credentials(&url)))
}

/// The setting for an external Icecast may carry a password; what is on air
/// is public.
fn without_credentials(url: &str) -> String {
    let url = if url.contains("://") {
        url.to_owned()
    } else {
        format!("http://{url}")
    };
    let Ok(mut url) = reqwest::Url::parse(&url) else {
        return String::new();
    };
    if url.set_username("").is_err() || url.set_password(None).is_err() {
        return String::new();
    }
    url.set_query(None);
    url.set_fragment(None);
    url.as_str().trim_end_matches('/').to_owned()
}

/// How to reach the current server.
pub struct ConnectionConfig {
    /// `host:port` or a URL.
    pub endpoint: String,
    pub source_password: String,
    pub accept_any_certificate: bool,
}

pub async fn get_connection_config(pool: &PgPool) -> Result<ConnectionConfig, AppError> {
    let settings = get_settings(pool).await?;
    if settings.mode == IcecastMode::External {
        Ok(ConnectionConfig {
            endpoint: settings.external_url.unwrap_or_default(),
            source_password: settings.external_source_pw.unwrap_or(settings.source_password),
            accept_any_certificate: settings.external_accept_any_certificate,
        })
    } else {
        Ok(ConnectionConfig {
            endpoint: format!("127.0.0.1:{}", settings.port),
            source_password: settings.source_password,
            accept_any_certificate: false,
        })
    }
}

pub async fn update_settings(pool: &PgPool, update: &IcecastSettingsUpdate) -> Result<IcecastSettings, AppError> {
    let current = get_settings(pool).await?;

    let enabled = update.enabled.unwrap_or(current.enabled);
    let mode = update.mode.clone().unwrap_or(current.mode);
    let port = update.port.unwrap_or(current.port);
    let source_password = update.source_password.clone().unwrap_or(current.source_password);
    let admin_user = update.admin_user.clone().unwrap_or(current.admin_user);
    let admin_password = update.admin_password.clone().unwrap_or(current.admin_password);
    let external_url = update.external_url.clone().or(current.external_url);
    let external_source_pw = update.external_source_pw.clone().or(current.external_source_pw);
    let external_admin_pw = update.external_admin_pw.clone().or(current.external_admin_pw);
    let external_accept_any_certificate = update
        .external_accept_any_certificate
        .unwrap_or(current.external_accept_any_certificate);
    let max_listeners = update.max_listeners.unwrap_or(current.max_listeners);
    if !MAX_LISTENERS.contains(&max_listeners) {
        return Err(AppError::bad_request("max_listeners must be between 1 and 100000".into()));
    }

    sqlx::query(
        r#"UPDATE icecast_settings SET
           enabled = $1, mode = $2, port = $3, source_password = $4,
           admin_user = $5, admin_password = $6,
           external_url = $7, external_source_pw = $8, external_admin_pw = $9, max_listeners = $10,
           external_accept_any_certificate = $11,
           updated_at = NOW()
           WHERE id = '00000000-0000-0000-0000-000000000001'"#,
    )
    .bind(enabled)
    .bind(&mode)
    .bind(port)
    .bind(&source_password)
    .bind(&admin_user)
    .bind(&admin_password)
    .bind(&external_url)
    .bind(&external_source_pw)
    .bind(&external_admin_pw)
    .bind(max_listeners)
    .bind(external_accept_any_certificate)
    .execute(pool)
    .await
    .db_error("failed to update icecast settings")?;

    get_settings(pool).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_of_an_external_icecast_hides_credentials() {
        for (setting, url) in [
            ("https://admin:secret@radio.example:8443/?x=1", "https://radio.example:8443"),
            ("admin:secret@radio.example:8000", "http://radio.example:8000"),
            ("http://admin:secret@", ""),
        ] {
            assert_eq!(without_credentials(setting), url);
        }
    }
}
