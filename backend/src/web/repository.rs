use sqlx::{PgExecutor, Row};

use super::certificate::PemPair;
use super::models::{Settings, Stored};
use crate::errors::{AppError, DbResult};

pub async fn load(db: impl PgExecutor<'_>) -> Result<Stored, AppError> {
    read(db, "SELECT * FROM web_settings WHERE id = 1").await
}

/// Keeps others from changing the settings until the transaction ends.
pub async fn load_for_update(db: impl PgExecutor<'_>) -> Result<Stored, AppError> {
    read(db, "SELECT * FROM web_settings WHERE id = 1 FOR UPDATE").await
}

async fn read(db: impl PgExecutor<'_>, query: &'static str) -> Result<Stored, AppError> {
    let row = sqlx::query(query).fetch_one(db).await;
    let stored = row.and_then(|row| {
        let pair = |certificate: &str, key: &str| -> sqlx::Result<Option<PemPair>> {
            let (certificate, key) = (row.try_get(certificate)?, row.try_get(key)?);
            Ok(Option::zip(certificate, key).map(|(certificate, key)| PemPair { certificate, key }))
        };
        Ok(Stored {
            settings: sqlx::FromRow::from_row(&row)?,
            self_signed: pair("self_signed_certificate", "self_signed_key")?,
            uploaded: pair("uploaded_certificate", "uploaded_key")?,
        })
    });
    stored.db_error("failed to load the web settings")
}

pub async fn save(db: impl PgExecutor<'_>, stored: &Stored) -> Result<(), AppError> {
    let Settings {
        public_url,
        proxy_streams,
        https_enabled,
        certificate_source,
        certificate_path,
        private_key_path,
        redirect_to_https,
    } = &stored.settings;
    let (self_signed, uploaded) = (stored.self_signed.as_ref(), stored.uploaded.as_ref());
    sqlx::query(
        "UPDATE web_settings SET public_url = $1, proxy_streams = $2, https_enabled = $3, certificate_source = $4, certificate_path = $5, \
         private_key_path = $6, redirect_to_https = $7, self_signed_certificate = $8, self_signed_key = $9, uploaded_certificate = $10, \
         uploaded_key = $11, updated_at = NOW() WHERE id = 1",
    )
    .bind(public_url)
    .bind(proxy_streams)
    .bind(https_enabled)
    .bind(certificate_source)
    .bind(certificate_path)
    .bind(private_key_path)
    .bind(redirect_to_https)
    .bind(self_signed.map(|pair| &pair.certificate))
    .bind(self_signed.map(|pair| &pair.key))
    .bind(uploaded.map(|pair| &pair.certificate))
    .bind(uploaded.map(|pair| &pair.key))
    .execute(db)
    .await
    .db_error("failed to save the web settings")?;
    Ok(())
}
