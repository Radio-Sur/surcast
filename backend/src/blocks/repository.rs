//! Rules of both kinds. What only one kind has is stored by its own module.
use std::sync::Arc;

use chrono::{DateTime, Utc};
use sqlx::postgres::PgArguments;
use sqlx::query::QueryScalar;
use sqlx::{PgConnection, Postgres};
use uuid::Uuid;

use super::models::{BlockKind, RuleSettings};
use super::plan::{Rule, RuleContent};
use crate::errors::{AppError, DbResult};
use crate::scheduling::holidays::{HolidayRule, Holidays};
use crate::tts::models::Pregenerate;

/// The columns of [`RuleSettings`] and the parameters [`bind`] fills.
const COLUMNS: &str = "name, enabled, trigger, placement, playlist_id, match_title, match_artist, match_album, every_n, every_minutes, \
     days, times, window_start, window_end, mode, overlay_offset_ms, duck_db, overlay_target, duck, lead_in_ms, lead_out_ms, \
     holiday_rule, valid_from, valid_until, keep_in_recordings";
const PARAMETERS: &str =
    "$3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26, $27";

type RuleQuery<'q> = QueryScalar<'q, Postgres, Uuid, PgArguments>;

fn bind<'q>(query: RuleQuery<'q>, settings: &'q RuleSettings) -> RuleQuery<'q> {
    query
        .bind(&settings.name)
        .bind(settings.enabled)
        .bind(settings.trigger)
        .bind(settings.placement)
        .bind(settings.playlist_id)
        .bind(&settings.match_title)
        .bind(&settings.match_artist)
        .bind(&settings.match_album)
        .bind(settings.every_n)
        .bind(settings.every_minutes)
        .bind(&settings.days)
        .bind(&settings.times)
        .bind(settings.window_start)
        .bind(settings.window_end)
        .bind(settings.play.mode)
        .bind(settings.play.overlay_offset_ms)
        .bind(settings.play.duck_db)
        .bind(settings.play.overlay_target)
        .bind(settings.play.duck)
        .bind(settings.play.lead_in_ms)
        .bind(settings.play.lead_out_ms)
        .bind(settings.holiday_rule)
        .bind(settings.validity.valid_from)
        .bind(settings.validity.valid_until)
        .bind(settings.play.keep_in_recordings)
}

/// Whether the playlist guarantees its order; `None` when it does not exist.
pub(crate) async fn find_playlist_ordered(conn: &mut PgConnection, playlist_id: Uuid) -> Result<Option<bool>, AppError> {
    sqlx::query_scalar("SELECT mode = 'chart' FROM playlists WHERE id = $1")
        .bind(playlist_id)
        .fetch_optional(conn)
        .await
        .db_error("failed to find playlist mode")
}

pub(crate) async fn rule_exists(conn: &mut PgConnection, kind: BlockKind, station_id: Uuid, id: Uuid) -> Result<bool, AppError> {
    let rules = kind.rules_table();
    sqlx::query_scalar(&format!("SELECT EXISTS(SELECT 1 FROM {rules} WHERE id = $1 AND station_id = $2)"))
        .bind(id)
        .bind(station_id)
        .fetch_one(conn)
        .await
        .db_error("failed to find a rule")
}

/// `content_id` is the template or the jingle set. `last_fired_at` starts at
/// now: times that already passed today stay silent until tomorrow, and an
/// interval begins.
pub(crate) async fn insert_rule(
    conn: &mut PgConnection,
    kind: BlockKind,
    station_id: Uuid,
    content_id: Uuid,
    settings: &RuleSettings,
) -> Result<Uuid, AppError> {
    let (rules, content) = (kind.rules_table(), kind.content_column());
    let query =
        format!("INSERT INTO {rules} (station_id, {content}, {COLUMNS}, last_fired_at) VALUES ($1, $2, {PARAMETERS}, NOW()) RETURNING id");
    bind(sqlx::query_scalar(&query).bind(station_id).bind(content_id), settings)
        .fetch_one(conn)
        .await
        .db_error("failed to create a rule")
}

/// Also restarts the rule, see [`insert_rule`]. False when it does not exist.
pub(crate) async fn update_rule(
    conn: &mut PgConnection,
    kind: BlockKind,
    id: Uuid,
    content_id: Uuid,
    settings: &RuleSettings,
) -> Result<bool, AppError> {
    let (rules, content) = (kind.rules_table(), kind.content_column());
    let query = format!(
        "UPDATE {rules} SET {content} = $2, ({COLUMNS}) = ({PARAMETERS}), songs_counter = 0, last_fired_at = NOW(), updated_at = NOW()
         WHERE id = $1 RETURNING id"
    );
    let updated = bind(sqlx::query_scalar(&query).bind(id).bind(content_id), settings)
        .fetch_optional(conn)
        .await
        .db_error("failed to update a rule")?;
    Ok(updated.is_some())
}

pub(crate) async fn delete_rule(conn: &mut PgConnection, kind: BlockKind, id: Uuid) -> Result<(), AppError> {
    sqlx::query(&format!("DELETE FROM {} WHERE id = $1", kind.rules_table()))
        .bind(id)
        .execute(conn)
        .await
        .db_error("failed to delete a rule")?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct RuleRow {
    id: Uuid,
    created_at: DateTime<Utc>,
    songs_counter: i32,
    last_fired_at: Option<DateTime<Utc>>,
    #[sqlx(flatten)]
    settings: RuleSettings,
    playlist_is_chart: bool,
    template_id: Option<Uuid>,
    pregenerate: Pregenerate,
    pregenerate_songs: i32,
    set_id: Option<Uuid>,
}

impl RuleRow {
    fn into_rule(self, holidays: &Arc<Holidays>) -> Option<Rule> {
        let speech = |template_id| RuleContent::Speech {
            template_id,
            pregenerate: self.pregenerate,
            pregenerate_songs: self.pregenerate_songs,
        };
        let jingle = |set_id| RuleContent::Jingle { set_id };
        Some(Rule {
            id: self.id,
            created_at: self.created_at,
            content: self.template_id.map(speech).or(self.set_id.map(jingle))?,
            settings: self.settings,
            holidays: holidays.clone(),
            playlist_is_chart: self.playlist_is_chart,
            songs_counter: self.songs_counter,
            last_fired_at: self.last_fired_at,
        })
    }
}

/// The rules of a station, oldest first: the order blocks are stacked in.
pub(crate) async fn load_rules(conn: &mut PgConnection, station_id: Uuid) -> Result<Vec<Rule>, AppError> {
    let rows: Vec<RuleRow> = sqlx::query_as(&format!(
        "SELECT r.*, COALESCE(p.mode = 'chart', false) AS playlist_is_chart
         FROM (SELECT id, created_at, songs_counter, last_fired_at, {COLUMNS},
                      template_id, pregenerate, pregenerate_songs, NULL::uuid AS set_id
               FROM station_tts_rules WHERE station_id = $1
               UNION ALL
               SELECT id, created_at, songs_counter, last_fired_at, {COLUMNS}, NULL, 'none', 0, set_id
               FROM station_jingle_rules WHERE station_id = $1) r
         LEFT JOIN playlists p ON p.id = r.playlist_id
         ORDER BY r.created_at, r.id"
    ))
    .bind(station_id)
    .fetch_all(&mut *conn)
    .await
    .db_error("failed to load the rules of a station")?;
    let holidays = if rows.iter().any(|row| row.settings.holiday_rule != HolidayRule::Any) {
        Arc::new(Holidays::load(conn, station_id).await?)
    } else {
        Arc::default()
    };
    Ok(rows.into_iter().filter_map(|row| row.into_rule(&holidays)).collect())
}

/// Stores what the planner changed: counters and the time rules last fired.
pub(crate) async fn save_rule_state(conn: &mut PgConnection, rule: &Rule) -> Result<(), AppError> {
    let kind = match rule.content {
        RuleContent::Speech { .. } => BlockKind::Tts,
        RuleContent::Jingle { .. } => BlockKind::Jingle,
    };
    sqlx::query(&format!(
        "UPDATE {} SET songs_counter = $2, last_fired_at = $3 WHERE id = $1",
        kind.rules_table()
    ))
    .bind(rule.id)
    .bind(rule.songs_counter)
    .bind(rule.last_fired_at)
    .execute(conn)
    .await
    .db_error("failed to save the state of a rule")?;
    Ok(())
}
