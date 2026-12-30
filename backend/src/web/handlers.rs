use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use chrono::Utc;
use serde_json::json;
use sqlx::PgPool;

use super::certificate::{normalize_name, self_signed, Certificate, PemPair, Problem};
use super::models::*;
use super::redirect::{is_safe, requested_host, OverHttps};
use super::repository;
use super::service::TlsService;
use crate::config::Config;
use crate::errors::{AppError, DbResult};

/// Names in one certificate.
const MAX_NAMES: usize = 100;

fn answer(settings: Settings, config: &Config, tls: &TlsService) -> Json<WebSettings> {
    let (certificate, error) = tls.status();
    Json(WebSettings {
        settings,
        https_port: config.https_port,
        certificate,
        error,
    })
}

pub async fn get_settings(
    State(db): State<PgPool>,
    State(config): State<Config>,
    State(tls): State<Arc<TlsService>>,
) -> Result<Json<WebSettings>, AppError> {
    Ok(answer(repository::load(&db).await?.settings, &config, &tls))
}

/// Changes the settings under a lock and puts them into effect.
async fn change(
    db: &PgPool,
    config: &Config,
    tls: &Arc<TlsService>,
    change: impl FnOnce(&mut Stored) -> Result<(), AppError>,
) -> Result<Json<WebSettings>, AppError> {
    let mut transaction = db.begin().await.db_error("failed to begin changing the web settings")?;
    let mut stored = repository::load_for_update(&mut *transaction).await?;
    change(&mut stored)?;
    repository::save(&mut *transaction, &stored).await?;
    transaction.commit().await.db_error("failed to change the web settings")?;
    tls.reload(db).await?;
    Ok(answer(stored.settings, config, tls))
}

pub async fn update_settings(
    State(db): State<PgPool>,
    State(config): State<Config>,
    State(tls): State<Arc<TlsService>>,
    over_https: Option<Extension<OverHttps>>,
    uri: Uri,
    headers: HeaderMap,
    Json(update): Json<SettingsUpdate>,
) -> Result<Json<WebSettings>, AppError> {
    let port = tls.https_port();
    change(&db, &config, &tls, |stored| {
        let redirect_requested = update.redirect_to_https == Some(true);
        let before = stored.settings.clone();
        let mut settings = update.apply(&before)?;

        let moved = settings.public_url != before.public_url || settings.https_enabled != before.https_enabled;
        let unproven = settings.redirect_to_https && (moved || !before.redirect_to_https);
        if unproven && !is_safe(&settings, port, over_https.is_some(), &headers) {
            if redirect_requested {
                return Err(
                    AppError::bad_request("Open the panel at its HTTPS address first, then turn on the redirect".into())
                        .with_code("HTTPS_REDIRECT_UNSAFE"),
                );
            }
            settings.redirect_to_https = false;
        }

        match settings.certificate_source {
            CertificateSource::Uploaded if stored.uploaded.is_none() => {
                return Err(AppError::bad_request("No certificate was uploaded yet".into()).with_code("CERTIFICATE_INVALID"));
            }
            // Turning HTTPS on is enough to have it.
            CertificateSource::SelfSigned if stored.self_signed.is_none() && settings.https_enabled => {
                let public = settings.public_url.parse::<Uri>().ok();
                let hosts = [public.and_then(|url| url.authority().cloned()), requested_host(&headers, &uri)];
                let mut names: Vec<String> = hosts.iter().flatten().filter_map(|host| normalize_name(host.host())).collect();
                names.push("localhost".into());
                stored.self_signed = Some(create(names)?);
            }
            _ => {}
        }
        stored.settings = settings;
        Ok(())
    })
    .await
}

/// `details` says what is wrong, in the words of `WebSettings::error`.
fn unusable_certificate(problem: Problem) -> Response {
    let body = json!({
        "error": problem.describe(),
        "code": "CERTIFICATE_INVALID",
        "category": "validation",
        "details": problem,
    });
    (StatusCode::BAD_REQUEST, Json(body)).into_response()
}

pub async fn upload_certificate(
    State(db): State<PgPool>,
    State(config): State<Config>,
    State(tls): State<Arc<TlsService>>,
    Json(upload): Json<CertificateUpload>,
) -> Response {
    let checked = Certificate::parse(upload.certificate_pem.as_bytes(), upload.private_key_pem.as_bytes())
        .and_then(|certificate| certificate.check_validity(Utc::now()));
    if let Err(problem) = checked {
        return unusable_certificate(problem);
    }
    change(&db, &config, &tls, |stored| {
        stored.uploaded = Some(PemPair {
            certificate: upload.certificate_pem,
            key: upload.private_key_pem,
        });
        stored.settings.certificate_source = CertificateSource::Uploaded;
        Ok(())
    })
    .await
    .into_response()
}

pub async fn create_certificate(
    State(db): State<PgPool>,
    State(config): State<Config>,
    State(tls): State<Arc<TlsService>>,
    Json(request): Json<SelfSignedRequest>,
) -> Result<Json<WebSettings>, AppError> {
    let names: Option<Vec<_>> = request.names.iter().map(|name| normalize_name(name)).collect();
    let names = names.filter(|names| (1..=MAX_NAMES).contains(&names.len())).ok_or_else(|| {
        AppError::bad_request("Names must be host names or IP addresses, such as radio.example.com".into())
            .with_code("CERTIFICATE_NAME_INVALID")
    })?;
    let pair = create(names)?;
    change(&db, &config, &tls, |stored| {
        stored.self_signed = Some(pair);
        stored.settings.certificate_source = CertificateSource::SelfSigned;
        Ok(())
    })
    .await
}

fn create(mut names: Vec<String>) -> Result<PemPair, AppError> {
    let mut seen = std::collections::HashSet::new();
    names.retain(|name| seen.insert(name.clone()));
    self_signed(names, Utc::now()).map_err(|error| AppError::internal(format!("failed to create a certificate: {error}")))
}
