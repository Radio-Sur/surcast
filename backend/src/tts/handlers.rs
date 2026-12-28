//! REST API of the TTS module.
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::Deserialize;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::models::*;
use super::providers::{self, SynthesisRequest};
use super::python::PythonStatus;
use super::repository::{self, TemplateOption};
use super::template::{self, PregenerateScope, TemplateError};
use super::{queue, TtsService};
use crate::api::router::AppState;
use crate::auth::middleware::AuthUser;
use crate::auth::models::Role;
use crate::auth::permissions::{forbidden, Access};
use crate::blocks::models::{trim, BlockKind, MAX_NAME_CHARS};
use crate::blocks::queue::reset_rule;
use crate::blocks::{find_station, repository as rules, sync_station, InsertedBlock};
use crate::errors::{AppError, DbResult};
use crate::playlists::access::check_use;
use crate::stations::handlers::stream::{check_insert, sync_station_queues};

const MAX_CONTENT_BYTES: usize = 100_000;
const MAX_LANGUAGE_CHARS: usize = 35;

#[derive(Debug, Deserialize)]
pub struct InstallPackageRequest {
    pub requirement: String,
}

fn template_invalid(message: impl Into<String>) -> AppError {
    AppError::bad_request(message.into()).with_code("TTS_TEMPLATE_INVALID")
}

fn template_error(error: TemplateError) -> AppError {
    template_invalid(error.0)
}

fn rule_invalid(message: impl Into<String>) -> AppError {
    AppError::bad_request(message.into()).with_code("TTS_RULE_INVALID")
}

fn settings_invalid(message: impl Into<String>) -> AppError {
    AppError::bad_request(message.into()).with_code("TTS_SETTINGS_INVALID")
}

fn template_not_found() -> AppError {
    AppError::not_found("TTS template not found".into())
}

fn rule_not_found() -> AppError {
    AppError::not_found("TTS rule not found".into())
}

// ---------------------------------------------------------------
// Settings
// ---------------------------------------------------------------

async fn settings_response(db: &PgPool) -> Result<Json<TtsSettingsResponse>, AppError> {
    let settings = repository::get_settings(db).await?;
    let providers = repository::list_providers(db).await?;
    Ok(Json(TtsSettingsResponse {
        retention_hours: settings.retention_hours,
        script_timeout_seconds: settings.script_timeout_seconds,
        providers: providers
            .into_iter()
            .map(|provider| ProviderSettingsResponse {
                provider: provider.provider,
                enabled: provider.enabled,
                has_api_key: !provider.api_key.is_empty(),
                voice: provider.voice,
                model: provider.model,
            })
            .collect(),
    }))
}

fn validate_settings(request: &SaveSettingsRequest) -> Result<(), AppError> {
    if request.retention_hours < 0 {
        return Err(settings_invalid("retention_hours must not be negative"));
    }
    if !(1..=300).contains(&request.script_timeout_seconds) {
        return Err(settings_invalid("script_timeout_seconds must be 1-300"));
    }
    let listed = |kind| request.providers.iter().any(|provider| provider.provider == kind);
    if request.providers.len() != 3
        || ![ProviderKind::Elevenlabs, ProviderKind::Edge, ProviderKind::Gtts]
            .into_iter()
            .all(listed)
    {
        return Err(settings_invalid("providers must list elevenlabs, edge and gtts exactly once"));
    }
    Ok(())
}

pub async fn get_settings(State(db): State<PgPool>) -> Result<Json<TtsSettingsResponse>, AppError> {
    settings_response(&db).await
}

pub async fn save_settings(
    State(db): State<PgPool>,
    Json(request): Json<SaveSettingsRequest>,
) -> Result<Json<TtsSettingsResponse>, AppError> {
    validate_settings(&request)?;
    repository::save_settings(&db, &request).await?;
    settings_response(&db).await
}

pub async fn list_voices(
    State(db): State<PgPool>,
    State(tts): State<Arc<TtsService>>,
    Path(provider): Path<ProviderKind>,
) -> Result<Json<Vec<Voice>>, AppError> {
    Ok(Json(providers::list_voices(&tts, &db, provider).await?))
}

// ---------------------------------------------------------------
// Templates
// ---------------------------------------------------------------

fn validate_language(language: &str) -> Result<(), AppError> {
    if language.is_empty()
        || language.len() > MAX_LANGUAGE_CHARS
        || !language.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(template_invalid("language must be a language tag such as pl-PL"));
    }
    Ok(())
}

fn validate_template(request: &mut SaveTemplateRequest) -> Result<(), AppError> {
    trim(&mut request.name);
    if request.name.is_empty() || request.name.chars().count() > MAX_NAME_CHARS {
        return Err(template_invalid("name must have 1-255 characters"));
    }
    if request.content.len() > MAX_CONTENT_BYTES {
        return Err(template_invalid("content must not exceed 100 kB"));
    }
    validate_language(&request.language)?;
    template::validate(request.kind, &request.content).map_err(template_error)
}

pub async fn list_templates(State(db): State<PgPool>) -> Result<Json<Vec<TtsTemplate>>, AppError> {
    Ok(Json(repository::list_templates(&db).await?))
}

pub async fn create_template(
    State(db): State<PgPool>,
    Json(mut request): Json<SaveTemplateRequest>,
) -> Result<(StatusCode, Json<TtsTemplate>), AppError> {
    validate_template(&mut request)?;
    let created = repository::insert_template(&db, &request, false).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn update_template(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(mut request): Json<SaveTemplateRequest>,
) -> Result<Json<TtsTemplate>, AppError> {
    validate_template(&mut request)?;
    let mut transaction = state.db.begin().await.db_error("failed to begin TTS template update")?;
    repository::lock_template(&mut transaction, id)
        .await?
        .ok_or_else(template_not_found)?;
    for rule in repository::list_pregenerating_rules(&mut transaction, id).await? {
        let scope = PregenerateScope {
            pregenerate: rule.pregenerate,
            trigger: rule.trigger,
            placement: rule.placement,
            has_playlist: rule.has_playlist,
            playlist_ordered: rule.playlist_ordered,
        };
        let conflicts = template::pregenerate_conflicts(request.kind, &request.content, scope).map_err(template_error)?;
        if !conflicts.is_empty() {
            let name = if rule.name.is_empty() { rule.id.to_string() } else { rule.name };
            return Err(pregenerate_conflict(&format!("Rule \"{name}\""), &conflicts));
        }
    }
    let updated = repository::update_template(&mut transaction, id, &request).await?;
    queue::invalidate_template_blocks(&mut transaction, id).await?;
    let station_ids = repository::list_template_stations(&mut transaction, id).await?;
    transaction.commit().await.db_error("failed to commit TTS template update")?;

    // Runtimes still hold the clips of the old text.
    sync_station_queues(
        &state.db,
        &state.streamers,
        &state.lifecycle,
        &state.config.music_dir,
        station_ids,
        true,
    )
    .await?;
    Ok(Json(updated))
}

pub async fn delete_template(State(state): State<AppState>, Path(id): Path<Uuid>) -> Result<StatusCode, AppError> {
    let mut transaction = state.db.begin().await.db_error("failed to begin TTS template delete")?;
    repository::lock_template(&mut transaction, id)
        .await?
        .ok_or_else(template_not_found)?;
    if repository::template_has_rules(&mut transaction, id).await? {
        return Err(AppError::conflict("The template is used by TTS rules".into()).with_code("TTS_TEMPLATE_IN_USE"));
    }
    let station_ids = queue::remove_template_blocks(&mut transaction, id).await?;
    repository::delete_template(&mut transaction, id).await?;
    transaction.commit().await.db_error("failed to commit TTS template delete")?;

    sync_station_queues(
        &state.db,
        &state.streamers,
        &state.lifecycle,
        &state.config.music_dir,
        station_ids,
        true,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The text of a template or script for made-up songs, or its error.
async fn preview_text(tts: &TtsService, db: &PgPool, request: &PreviewRequest, timeout: Duration) -> Result<String, String> {
    template::validate(request.kind, &request.content).map_err(|error| error.0)?;
    let context = template::sample_context();
    match request.kind {
        TemplateKind::Handlebars => template::render(&request.content, &context, &request.language).map_err(|error| error.0),
        TemplateKind::Python => {
            tts.python.ensure(db).await.map_err(|error| error.0)?;
            let context = template::context_json(&context, &request.language);
            tts.python
                .run_script(&request.content, &context, timeout)
                .await
                .map_err(|error| error.0)
        }
    }
}

pub async fn preview(
    State(db): State<PgPool>,
    State(tts): State<Arc<TtsService>>,
    Json(request): Json<PreviewRequest>,
) -> Result<Json<PreviewResponse>, AppError> {
    if request.content.len() > MAX_CONTENT_BYTES {
        return Err(template_invalid("content must not exceed 100 kB"));
    }
    validate_language(&request.language)?;
    let settings = repository::get_settings(&db).await?;
    let timeout = Duration::from_secs(settings.script_timeout_seconds.unsigned_abs().into());

    let mut response = PreviewResponse::default();
    let text = match preview_text(&tts, &db, &request, timeout).await {
        Ok(text) => text,
        Err(error) => {
            response.error = Some(error);
            return Ok(Json(response));
        }
    };
    // A blank text means "say nothing"; there is no audio to make of it.
    if request.synthesize && !text.is_empty() {
        let synthesis = SynthesisRequest {
            text: &text,
            language: &request.language,
            voices: &request.voices,
        };
        match providers::synthesize(&tts, &db, &synthesis).await {
            Ok((clip, failures)) => {
                let audio = tokio::fs::read(&clip.file_path).await.map_err(|error| {
                    tracing::error!(clip_id = %clip.id, %error, "failed to read TTS clip");
                    AppError::internal("Failed to read TTS clip".into())
                })?;
                response.audio = Some(format!("data:audio/mpeg;base64,{}", STANDARD.encode(audio)));
                response.provider = Some(clip.provider);
                response.failures = failures;
            }
            Err(error) => {
                // Without failures nothing would tell why there is no audio.
                if error.failures.is_empty() {
                    response.error = Some(error.to_string());
                }
                response.failures = error.failures;
            }
        }
    }
    response.text = Some(text);
    Ok(Json(response))
}

// ---------------------------------------------------------------
// Pregeneration conflicts
// ---------------------------------------------------------------

fn pregenerate_conflict(subject: &str, conflicts: &[String]) -> AppError {
    AppError::conflict(format!("{subject} cannot be generated in advance: {}", conflicts.join(", "))).with_code("TTS_PREGENERATE_CONFLICT")
}

pub async fn check_conflicts(State(db): State<PgPool>, Json(request): Json<ConflictRequest>) -> Result<Json<ConflictResponse>, AppError> {
    let template = repository::find_template(&db, request.template_id)
        .await?
        .ok_or_else(template_not_found)?;
    let playlist_ordered = match request.playlist_id {
        Some(id) => {
            let mut connection = db.acquire().await.db_error("failed to acquire connection")?;
            rules::find_playlist_ordered(&mut connection, id)
                .await?
                .ok_or_else(|| AppError::not_found("Playlist not found".into()))?
        }
        None => false,
    };
    let scope = PregenerateScope {
        pregenerate: request.pregenerate,
        trigger: request.trigger,
        placement: request.placement,
        has_playlist: request.playlist_id.is_some(),
        playlist_ordered,
    };
    let conflicts = template::pregenerate_conflicts(template.kind, &template.content, scope).map_err(template_error)?;
    Ok(Json(ConflictResponse { conflicts }))
}

// ---------------------------------------------------------------
// Python environment
// ---------------------------------------------------------------

pub async fn python_status(State(db): State<PgPool>, State(tts): State<Arc<TtsService>>) -> Result<Json<PythonStatus>, AppError> {
    Ok(Json(tts.python.status(&db).await?))
}

pub async fn setup_python(State(db): State<PgPool>, State(tts): State<Arc<TtsService>>) -> Result<StatusCode, AppError> {
    tts.python.setup(&db).await?;
    Ok(StatusCode::ACCEPTED)
}

pub async fn install_package(
    State(db): State<PgPool>,
    State(tts): State<Arc<TtsService>>,
    Json(request): Json<InstallPackageRequest>,
) -> Result<StatusCode, AppError> {
    tts.python.install(&db, &request.requirement).await?;
    Ok(StatusCode::ACCEPTED)
}

pub async fn uninstall_package(
    State(db): State<PgPool>,
    State(tts): State<Arc<TtsService>>,
    Path(name): Path<String>,
) -> Result<StatusCode, AppError> {
    tts.python.uninstall(&db, &name).await?;
    Ok(StatusCode::ACCEPTED)
}

// ---------------------------------------------------------------
// Station rules
// ---------------------------------------------------------------

/// Checks that need no database.
fn validate_rule(request: &mut SaveRuleRequest) -> Result<(), AppError> {
    request.settings.normalize().map_err(rule_invalid)?;
    if !(1..=100).contains(&request.pregenerate_songs) {
        return Err(rule_invalid("pregenerate_songs must be 1-100"));
    }
    Ok(())
}

/// Checks the references of a rule and whether its template can be rendered
/// as early as the rule asks. Keeps the template locked for the save.
async fn check_rule_template(conn: &mut PgConnection, request: &SaveRuleRequest) -> Result<(), AppError> {
    let template = repository::lock_template(conn, request.template_id)
        .await?
        .ok_or_else(|| rule_invalid("template_id does not exist"))?;
    let playlist_ordered = match request.settings.playlist_id {
        Some(id) => rules::find_playlist_ordered(conn, id)
            .await?
            .ok_or_else(|| rule_invalid("playlist_id does not exist"))?,
        None => false,
    };
    let scope = PregenerateScope {
        pregenerate: request.pregenerate,
        trigger: request.settings.trigger,
        placement: request.settings.placement,
        has_playlist: request.settings.playlist_id.is_some(),
        playlist_ordered,
    };
    let conflicts = template::pregenerate_conflicts(template.kind, &template.content, scope).map_err(template_error)?;
    if conflicts.is_empty() {
        return Ok(());
    }
    Err(pregenerate_conflict(&format!("Template \"{}\"", template.name), &conflicts))
}

pub async fn list_rules(State(db): State<PgPool>, Path(station_id): Path<String>) -> Result<Json<Vec<TtsRule>>, AppError> {
    let station_id = find_station(&db, &station_id).await?;
    Ok(Json(repository::list_rules(&db, station_id).await?))
}

pub async fn create_rule(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    Path(station_id): Path<String>,
    Json(mut request): Json<SaveRuleRequest>,
) -> Result<(StatusCode, Json<TtsRule>), AppError> {
    let station_id = find_station(&db, &station_id).await?;
    check_use(&db, &access, station_id, request.settings.playlist_id).await?;
    validate_rule(&mut request)?;
    let mut transaction = db.begin().await.db_error("failed to begin TTS rule create")?;
    check_rule_template(&mut transaction, &request).await?;
    let created = repository::insert_rule(&mut transaction, station_id, &request).await?;
    transaction.commit().await.db_error("failed to commit TTS rule create")?;
    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn update_rule(
    Extension(access): Extension<Arc<Access>>,
    State(state): State<AppState>,
    Path((station_id, rule_id)): Path<(String, Uuid)>,
    Json(mut request): Json<SaveRuleRequest>,
) -> Result<Json<TtsRule>, AppError> {
    let station_id = find_station(&state.db, &station_id).await?;
    check_use(&state.db, &access, station_id, request.settings.playlist_id).await?;
    let mut transaction = state.db.begin().await.db_error("failed to begin TTS rule update")?;
    if !rules::rule_exists(&mut transaction, BlockKind::Tts, station_id, rule_id).await? {
        return Err(rule_not_found());
    }
    validate_rule(&mut request)?;
    check_rule_template(&mut transaction, &request).await?;
    reset_rule(&mut transaction, BlockKind::Tts, rule_id).await?;
    let updated = repository::update_rule(&mut transaction, rule_id, &request)
        .await?
        .ok_or_else(rule_not_found)?;
    transaction.commit().await.db_error("failed to commit TTS rule update")?;

    sync_station(&state, station_id).await?;
    Ok(Json(updated))
}

pub async fn delete_rule(State(state): State<AppState>, Path((station_id, rule_id)): Path<(String, Uuid)>) -> Result<StatusCode, AppError> {
    let station_id = find_station(&state.db, &station_id).await?;
    let mut transaction = state.db.begin().await.db_error("failed to begin TTS rule delete")?;
    if !rules::rule_exists(&mut transaction, BlockKind::Tts, station_id, rule_id).await? {
        return Err(rule_not_found());
    }
    reset_rule(&mut transaction, BlockKind::Tts, rule_id).await?;
    rules::delete_rule(&mut transaction, BlockKind::Tts, rule_id).await?;
    transaction.commit().await.db_error("failed to commit TTS rule delete")?;

    sync_station(&state, station_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------
// Station blocks
// ---------------------------------------------------------------

pub async fn list_template_options(
    State(db): State<PgPool>,
    Path(station_id): Path<String>,
) -> Result<Json<Vec<TemplateOption>>, AppError> {
    find_station(&db, &station_id).await?;
    Ok(Json(repository::list_template_options(&db).await?))
}

fn block_text(user: &AuthUser, template_id: Option<Uuid>, one_off: Option<OneOffTemplate>) -> Result<BlockText, AppError> {
    match (template_id, one_off) {
        (Some(id), None) => Ok(BlockText::Template(id)),
        (None, Some(one_off)) => {
            // Scripts run on the server. As for templates, that takes an
            // administrator with a session.
            if one_off.kind == TemplateKind::Python && (user.role != Role::Admin || user.token.is_some()) {
                return Err(forbidden());
            }
            let mut template = one_off.into();
            validate_template(&mut template)?;
            Ok(BlockText::OneOff(template))
        }
        _ => Err(template_invalid("give either template_id or one_off")),
    }
}

pub async fn insert_block(
    Extension(user): Extension<AuthUser>,
    State(state): State<AppState>,
    Path(station_id): Path<String>,
    Json(mut request): Json<InsertBlockRequest>,
) -> Result<(StatusCode, Json<InsertedBlock>), AppError> {
    let station_id = find_station(&state.db, &station_id).await?;
    let text = block_text(&user, request.template_id, request.one_off.take())?;
    if let Some((item_id, placement)) = check_insert(&state.streamers, station_id, &request.play, request.queue_item_id).await? {
        (request.queue_item_id, request.placement) = (Some(item_id), Some(placement));
    }
    let id = queue::insert_manual_block(&state.db, station_id, &text, request.queue_item_id, request.placement, request.play).await?;
    sync_station(&state, station_id).await?;
    Ok((StatusCode::CREATED, Json(InsertedBlock { id })))
}

pub async fn regenerate_block(
    State(state): State<AppState>,
    Path((station_id, item_id)): Path<(String, Uuid)>,
) -> Result<StatusCode, AppError> {
    let station_id = find_station(&state.db, &station_id).await?;
    queue::regenerate_block(&state.db, station_id, item_id).await?;
    sync_station(&state, station_id).await?;
    Ok(StatusCode::ACCEPTED)
}
