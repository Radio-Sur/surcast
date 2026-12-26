use serde::Serialize;
use sqlx::types::Json;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::models::{
    Placement, Pregenerate, ProviderSettings, SaveRuleRequest, SaveSettingsRequest, SaveTemplateRequest, TemplateKind, Trigger, TtsRule,
    TtsSettings, TtsTemplate,
};
use crate::errors::{AppError, DbResult};

/// What a template picker needs; station users never see the content.
#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct TemplateOption {
    pub id: Uuid,
    pub name: String,
    pub kind: TemplateKind,
}

/// The part of a pregenerating rule that decides about tag conflicts.
#[derive(Debug, sqlx::FromRow)]
pub struct PregeneratingRule {
    pub id: Uuid,
    pub name: String,
    pub trigger: Trigger,
    pub placement: Placement,
    pub pregenerate: Pregenerate,
    pub has_playlist: bool,
    pub playlist_ordered: bool,
}

pub async fn find_template(db: &PgPool, id: Uuid) -> Result<Option<TtsTemplate>, AppError> {
    sqlx::query_as("SELECT * FROM tts_templates WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
        .db_error("failed to find TTS template")
}

/// Serializes template edits with rule saves, so neither can slip a
/// pregeneration conflict past the other. Weaker than `FOR UPDATE` on
/// purpose: block inserts (foreign key share locks) must not wait for it
/// while they hold the queue lock.
pub async fn lock_template(conn: &mut PgConnection, id: Uuid) -> Result<Option<TtsTemplate>, AppError> {
    sqlx::query_as("SELECT * FROM tts_templates WHERE id = $1 FOR NO KEY UPDATE")
        .bind(id)
        .fetch_optional(conn)
        .await
        .db_error("failed to lock TTS template")
}

pub async fn list_templates(db: &PgPool) -> Result<Vec<TtsTemplate>, AppError> {
    sqlx::query_as("SELECT * FROM tts_templates ORDER BY LOWER(name), id")
        .fetch_all(db)
        .await
        .db_error("failed to list TTS templates")
}

pub async fn list_template_options(db: &PgPool) -> Result<Vec<TemplateOption>, AppError> {
    sqlx::query_as("SELECT id, name, kind FROM tts_templates ORDER BY LOWER(name), id")
        .fetch_all(db)
        .await
        .db_error("failed to list TTS template options")
}

pub async fn insert_template(db: &PgPool, request: &SaveTemplateRequest) -> Result<TtsTemplate, AppError> {
    sqlx::query_as("INSERT INTO tts_templates (name, kind, content, language, voices) VALUES ($1, $2, $3, $4, $5) RETURNING *")
        .bind(&request.name)
        .bind(request.kind)
        .bind(&request.content)
        .bind(&request.language)
        .bind(Json(&request.voices))
        .fetch_one(db)
        .await
        .db_error("failed to create TTS template")
}

pub async fn update_template(conn: &mut PgConnection, id: Uuid, request: &SaveTemplateRequest) -> Result<TtsTemplate, AppError> {
    sqlx::query_as(
        "UPDATE tts_templates SET name = $2, kind = $3, content = $4, language = $5, voices = $6, updated_at = NOW()
         WHERE id = $1 RETURNING *",
    )
    .bind(id)
    .bind(&request.name)
    .bind(request.kind)
    .bind(&request.content)
    .bind(&request.language)
    .bind(Json(&request.voices))
    .fetch_one(conn)
    .await
    .db_error("failed to update TTS template")
}

pub async fn delete_template(conn: &mut PgConnection, id: Uuid) -> Result<(), AppError> {
    sqlx::query("DELETE FROM tts_templates WHERE id = $1")
        .bind(id)
        .execute(conn)
        .await
        .db_error("failed to delete TTS template")?;
    Ok(())
}

pub async fn template_has_rules(conn: &mut PgConnection, id: Uuid) -> Result<bool, AppError> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM station_tts_rules WHERE template_id = $1)")
        .bind(id)
        .fetch_one(conn)
        .await
        .db_error("failed to check TTS template usage")
}

/// Stations with blocks of the template in their queue.
pub async fn list_template_stations(conn: &mut PgConnection, id: Uuid) -> Result<Vec<Uuid>, AppError> {
    sqlx::query_scalar(
        "SELECT DISTINCT sq.station_id FROM station_queue sq JOIN tts_blocks b ON b.queue_item_id = sq.id WHERE b.template_id = $1",
    )
    .bind(id)
    .fetch_all(conn)
    .await
    .db_error("failed to list stations using a TTS template")
}

pub async fn list_pregenerating_rules(conn: &mut PgConnection, template_id: Uuid) -> Result<Vec<PregeneratingRule>, AppError> {
    sqlx::query_as(
        "SELECT r.id, r.name, r.trigger, r.placement, r.pregenerate,
                p.id IS NOT NULL AS has_playlist, COALESCE(p.mode = 'chart', false) AS playlist_ordered
         FROM station_tts_rules r LEFT JOIN playlists p ON p.id = r.playlist_id
         WHERE r.template_id = $1 AND r.pregenerate <> 'none'
         ORDER BY r.created_at, r.id",
    )
    .bind(template_id)
    .fetch_all(conn)
    .await
    .db_error("failed to list pregenerating TTS rules")
}

/// Whether the playlist guarantees its order; `None` when it does not exist.
pub async fn find_playlist_ordered(conn: &mut PgConnection, playlist_id: Uuid) -> Result<Option<bool>, AppError> {
    sqlx::query_scalar("SELECT mode = 'chart' FROM playlists WHERE id = $1")
        .bind(playlist_id)
        .fetch_optional(conn)
        .await
        .db_error("failed to find playlist mode")
}

/// All rules of a station, oldest first (the order blocks are stacked in).
pub async fn list_rules(db: &PgPool, station_id: Uuid) -> Result<Vec<TtsRule>, AppError> {
    sqlx::query_as("SELECT * FROM station_tts_rules WHERE station_id = $1 ORDER BY created_at, id")
        .bind(station_id)
        .fetch_all(db)
        .await
        .db_error("failed to list TTS rules")
}

pub async fn rule_exists(conn: &mut PgConnection, station_id: Uuid, id: Uuid) -> Result<bool, AppError> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM station_tts_rules WHERE id = $1 AND station_id = $2)")
        .bind(id)
        .bind(station_id)
        .fetch_one(conn)
        .await
        .db_error("failed to find TTS rule")
}

/// `last_fired_at` starts at now, so times that already passed today stay
/// silent until tomorrow.
pub async fn insert_rule(conn: &mut PgConnection, station_id: Uuid, request: &SaveRuleRequest) -> Result<TtsRule, AppError> {
    sqlx::query_as(
        "INSERT INTO station_tts_rules (station_id, template_id, name, enabled, trigger, placement, playlist_id,
             match_title, match_artist, match_album, every_n, days, times, window_start, window_end,
             pregenerate, pregenerate_songs, last_fired_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, NOW())
         RETURNING *",
    )
    .bind(station_id)
    .bind(request.template_id)
    .bind(&request.name)
    .bind(request.enabled)
    .bind(request.trigger)
    .bind(request.placement)
    .bind(request.playlist_id)
    .bind(&request.match_title)
    .bind(&request.match_artist)
    .bind(&request.match_album)
    .bind(request.every_n)
    .bind(&request.days)
    .bind(&request.times)
    .bind(request.window_start)
    .bind(request.window_end)
    .bind(request.pregenerate)
    .bind(request.pregenerate_songs)
    .fetch_one(conn)
    .await
    .db_error("failed to create TTS rule")
}

/// Also restarts the runtime state of the rule, see [`insert_rule`].
pub async fn update_rule(
    conn: &mut PgConnection,
    station_id: Uuid,
    id: Uuid,
    request: &SaveRuleRequest,
) -> Result<Option<TtsRule>, AppError> {
    sqlx::query_as(
        "UPDATE station_tts_rules SET template_id = $3, name = $4, enabled = $5, trigger = $6, placement = $7, playlist_id = $8,
             match_title = $9, match_artist = $10, match_album = $11, every_n = $12, days = $13, times = $14,
             window_start = $15, window_end = $16, pregenerate = $17, pregenerate_songs = $18,
             songs_counter = 0, last_fired_at = NOW(), updated_at = NOW()
         WHERE id = $2 AND station_id = $1
         RETURNING *",
    )
    .bind(station_id)
    .bind(id)
    .bind(request.template_id)
    .bind(&request.name)
    .bind(request.enabled)
    .bind(request.trigger)
    .bind(request.placement)
    .bind(request.playlist_id)
    .bind(&request.match_title)
    .bind(&request.match_artist)
    .bind(&request.match_album)
    .bind(request.every_n)
    .bind(&request.days)
    .bind(&request.times)
    .bind(request.window_start)
    .bind(request.window_end)
    .bind(request.pregenerate)
    .bind(request.pregenerate_songs)
    .fetch_optional(conn)
    .await
    .db_error("failed to update TTS rule")
}

pub async fn delete_rule(conn: &mut PgConnection, id: Uuid) -> Result<(), AppError> {
    sqlx::query("DELETE FROM station_tts_rules WHERE id = $1")
        .bind(id)
        .execute(conn)
        .await
        .db_error("failed to delete TTS rule")?;
    Ok(())
}

pub async fn get_settings(db: &PgPool) -> Result<TtsSettings, AppError> {
    sqlx::query_as("SELECT retention_hours, script_timeout_seconds FROM tts_settings")
        .fetch_one(db)
        .await
        .db_error("failed to get TTS settings")
}

/// All providers in fallback order, disabled ones included.
pub async fn list_providers(db: &PgPool) -> Result<Vec<ProviderSettings>, AppError> {
    sqlx::query_as("SELECT * FROM tts_providers ORDER BY priority")
        .fetch_all(db)
        .await
        .db_error("failed to list TTS providers")
}

/// The position in `request.providers` becomes the priority. An absent API
/// key keeps the stored one.
pub async fn save_settings(db: &PgPool, request: &SaveSettingsRequest) -> Result<(), AppError> {
    let mut transaction = db.begin().await.db_error("failed to begin TTS settings update")?;
    sqlx::query("UPDATE tts_settings SET retention_hours = $1, script_timeout_seconds = $2")
        .bind(request.retention_hours)
        .bind(request.script_timeout_seconds)
        .execute(&mut *transaction)
        .await
        .db_error("failed to update TTS settings")?;
    for (priority, provider) in (0i32..).zip(&request.providers) {
        sqlx::query(
            "UPDATE tts_providers SET priority = $2, enabled = $3, voice = $4, model = $5, api_key = COALESCE($6, api_key)
             WHERE provider = $1",
        )
        .bind(provider.provider)
        .bind(priority)
        .bind(provider.enabled)
        .bind(provider.voice.trim())
        .bind(provider.model.trim())
        .bind(provider.api_key.as_deref().map(str::trim))
        .execute(&mut *transaction)
        .await
        .db_error("failed to update TTS provider")?;
    }
    transaction.commit().await.db_error("failed to commit TTS settings update")
}
