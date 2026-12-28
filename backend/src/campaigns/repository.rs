use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use chrono::{DateTime, Local, NaiveDate, NaiveTime, TimeDelta, TimeZone, Utc};
use sqlx::postgres::PgArguments;
use sqlx::query::QueryScalar;
use sqlx::{PgConnection, PgPool, Postgres};
use uuid::Uuid;

use super::breaks::AD_ROWS;
use super::models::*;
use super::pacing::{self, Contender};
use crate::blocks::queue::NOT_STARTED;
use crate::errors::{AppError, DbResult};
use crate::jingles;

fn campaign_not_found() -> AppError {
    AppError::not_found("Campaign not found".into())
}

fn spot_not_found() -> AppError {
    AppError::not_found("Spot not found".into())
}

fn break_not_found() -> AppError {
    AppError::not_found("Ad break not found".into())
}

/// When a day begins by the clock of the server. In a few places midnight does
/// not exist when summer time begins.
fn day_start(day: NaiveDate) -> DateTime<Utc> {
    let midnight = day.and_time(NaiveTime::MIN);
    (0..=3)
        .find_map(|hour| Local.from_local_datetime(&(midnight + TimeDelta::hours(hour))).earliest())
        .map_or_else(|| midnight.and_utc(), |at| at.to_utc())
}

fn local_day(at: DateTime<Utc>) -> NaiveDate {
    at.with_timezone(&Local).date_naive()
}

type SaveQuery<'q> = QueryScalar<'q, Postgres, Uuid, PgArguments>;

// ---------------------------------------------------------------
// Campaigns
// ---------------------------------------------------------------

const CAMPAIGN_COLUMNS: &str = "name, advertiser, enabled, starts_on, ends_on, plays_per_day, days, window_start, window_end, total_plays";

/// Fills `$2` to `$11`.
fn bind_campaign<'q>(query: SaveQuery<'q>, settings: &'q CampaignSettings) -> SaveQuery<'q> {
    query
        .bind(&settings.name)
        .bind(&settings.advertiser)
        .bind(settings.enabled)
        .bind(settings.starts_on)
        .bind(settings.ends_on)
        .bind(settings.plays_per_day)
        .bind(&settings.days)
        .bind(settings.window_start)
        .bind(settings.window_end)
        .bind(settings.total_plays)
}

/// All campaigns of a station, the ones that end last first, or only one.
async fn fetch_campaigns(db: &PgPool, station_id: Uuid, campaign_id: Option<Uuid>) -> Result<Vec<CampaignRow>, AppError> {
    sqlx::query_as(
        "SELECT * FROM station_campaigns WHERE station_id = $1 AND ($2::uuid IS NULL OR id = $2)
         ORDER BY ends_on DESC, LOWER(name), id",
    )
    .bind(station_id)
    .bind(campaign_id)
    .fetch_all(db)
    .await
    .db_error("failed to list campaigns")
}

async fn describe(db: &PgPool, station_id: Uuid, campaign_id: Option<Uuid>, today: NaiveDate) -> Result<Vec<Campaign>, AppError> {
    let rows = fetch_campaigns(db, station_id, campaign_id).await?;
    let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
    let counts: Vec<(Uuid, i64, i64)> = sqlx::query_as(
        "SELECT campaign_id, COUNT(*) FILTER (WHERE started_at < $2), COUNT(*) FILTER (WHERE started_at >= $2)
         FROM ad_plays WHERE campaign_id = ANY($1) AND completed GROUP BY campaign_id",
    )
    .bind(&ids)
    .bind(day_start(today))
    .fetch_all(db)
    .await
    .db_error("failed to count the plays of campaigns")?;
    let counts: HashMap<Uuid, (i64, i64)> = counts.into_iter().map(|(id, before, today)| (id, (before, today))).collect();
    let mut spots: HashMap<Uuid, Vec<Spot>> = HashMap::new();
    for spot in fetch_spots(db, &ids).await? {
        spots.entry(spot.campaign_id).or_default().push(spot);
    }
    Ok(rows
        .into_iter()
        .map(|row| {
            let (before, aired) = counts.get(&row.id).copied().unwrap_or_default();
            Campaign {
                id: row.id,
                station_id: row.station_id,
                state: row.settings.state(today, before + aired),
                today: Progress {
                    planned: pacing::planned(&row.settings, row.created_on(), today, before),
                    aired,
                },
                aired_total: before + aired,
                spots: spots.remove(&row.id).unwrap_or_default(),
                settings: row.settings,
                created_at: row.created_at,
                updated_at: row.updated_at,
            }
        })
        .collect())
}

pub(super) async fn list_campaigns(db: &PgPool, station_id: Uuid) -> Result<Vec<Campaign>, AppError> {
    describe(db, station_id, None, Local::now().date_naive()).await
}

pub(super) async fn find_campaign(db: &PgPool, station_id: Uuid, campaign_id: Uuid) -> Result<Campaign, AppError> {
    let mut campaigns = describe(db, station_id, Some(campaign_id), Local::now().date_naive()).await?;
    campaigns.pop().ok_or_else(campaign_not_found)
}

/// Keeps the campaign as it is until the commit.
pub(super) async fn lock_campaign(conn: &mut PgConnection, station_id: Uuid, campaign_id: Uuid) -> Result<CampaignRow, AppError> {
    sqlx::query_as("SELECT * FROM station_campaigns WHERE id = $1 AND station_id = $2 FOR UPDATE")
        .bind(campaign_id)
        .bind(station_id)
        .fetch_optional(conn)
        .await
        .db_error("failed to lock a campaign")?
        .ok_or_else(campaign_not_found)
}

pub(super) async fn insert_campaign(conn: &mut PgConnection, station_id: Uuid, settings: &CampaignSettings) -> Result<Uuid, AppError> {
    let query = format!(
        "INSERT INTO station_campaigns (station_id, {CAMPAIGN_COLUMNS}) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING id"
    );
    let id = bind_campaign(sqlx::query_scalar(&query).bind(station_id), settings)
        .fetch_one(&mut *conn)
        .await
        .db_error("failed to create a campaign")?;
    sqlx::query("INSERT INTO station_jingle_sets (station_id, campaign_id, name) VALUES ($1, $2, $3)")
        .bind(station_id)
        .bind(id)
        .bind(&settings.name)
        .execute(conn)
        .await
        .db_error("failed to create the spots of a campaign")?;
    Ok(id)
}

/// Expects [`lock_campaign`] and [`freeze_days`].
pub(super) async fn update_campaign(conn: &mut PgConnection, campaign_id: Uuid, settings: &CampaignSettings) -> Result<(), AppError> {
    let query = format!(
        "UPDATE station_campaigns SET ({CAMPAIGN_COLUMNS}) = ($2, $3, $4, $5, $6, $7, $8, $9, $10, $11), updated_at = NOW()
         WHERE id = $1 RETURNING id"
    );
    bind_campaign(sqlx::query_scalar(&query).bind(campaign_id), settings)
        .fetch_one(&mut *conn)
        .await
        .db_error("failed to update a campaign")?;
    // The queue shows the name of the set.
    sqlx::query("UPDATE station_jingle_sets SET name = $2, updated_at = NOW() WHERE campaign_id = $1")
        .bind(campaign_id)
        .bind(&settings.name)
        .execute(conn)
        .await
        .db_error("failed to rename the spots of a campaign")?;
    Ok(())
}

/// Deletes a campaign with its spots. Its plays stay. Expects
/// `lock_station_queue`, [`lock_campaign`] and [`freeze_days`]; returns the
/// files to delete.
pub(super) async fn delete_campaign(conn: &mut PgConnection, campaign_id: Uuid) -> Result<Vec<PathBuf>, AppError> {
    let spots: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT j.id, j.file_path FROM station_jingles j JOIN station_jingle_sets s ON s.id = j.set_id WHERE s.campaign_id = $1",
    )
    .bind(campaign_id)
    .fetch_all(&mut *conn)
    .await
    .db_error("failed to list the spots of a campaign")?;
    let (ids, files): (Vec<Uuid>, Vec<String>) = spots.into_iter().unzip();
    jingles::remove_from_queue(&mut *conn, &ids).await?;
    sqlx::query("DELETE FROM station_campaigns WHERE id = $1")
        .bind(campaign_id)
        .execute(conn)
        .await
        .db_error("failed to delete a campaign")?;
    Ok(files.into_iter().map(PathBuf::from).collect())
}

/// Takes spots of a campaign, or only one of them, out of the queue. The one
/// on air plays to its end. Expects `lock_station_queue`.
pub(super) async fn drop_waiting_spots(conn: &mut PgConnection, campaign_id: Uuid, spot_id: Option<Uuid>) -> Result<(), AppError> {
    sqlx::query(&format!(
        "DELETE FROM station_queue sq USING jingle_blocks b, station_jingles j, station_jingle_sets s, stations st
         WHERE b.queue_item_id = sq.id AND j.id = b.jingle_id AND s.id = j.set_id AND st.id = sq.station_id
           AND s.campaign_id = $1 AND ($2::uuid IS NULL OR j.id = $2) AND {NOT_STARTED}"
    ))
    .bind(campaign_id)
    .bind(spot_id)
    .execute(conn)
    .await
    .db_error("failed to remove spots from the queue")?;
    Ok(())
}

/// Writes down what was planned from the first day until before `until`, so
/// that a change of the campaign does not change the past.
pub(super) async fn freeze_days(conn: &mut PgConnection, campaign: &CampaignRow, until: NaiveDate) -> Result<(), AppError> {
    let aired: Vec<DateTime<Utc>> = sqlx::query_scalar("SELECT started_at FROM ad_plays WHERE campaign_id = $1 AND completed")
        .bind(campaign.id)
        .fetch_all(&mut *conn)
        .await
        .db_error("failed to load the plays of a campaign")?;
    let mut by_day: HashMap<NaiveDate, i64> = HashMap::new();
    for started_at in aired {
        *by_day.entry(local_day(started_at)).or_default() += 1;
    }
    let created_on = campaign.created_on();
    let mut before = 0;
    let (days, plans): (Vec<NaiveDate>, Vec<i32>) = created_on
        .iter_days()
        .take_while(|day| *day < until)
        .map(|day| {
            let planned = pacing::planned(&campaign.settings, created_on, day, before);
            before += by_day.get(&day).copied().unwrap_or(0);
            (day, planned as i32)
        })
        .unzip();
    sqlx::query(
        "INSERT INTO ad_campaign_days (campaign_id, station_id, campaign_name, advertiser, day, planned)
         SELECT $1, $2, $3, $4, past.day, past.planned FROM unnest($5::date[], $6::int[]) AS past(day, planned)
         ON CONFLICT DO NOTHING",
    )
    .bind(campaign.id)
    .bind(campaign.station_id)
    .bind(&campaign.settings.name)
    .bind(&campaign.settings.advertiser)
    .bind(&days)
    .bind(&plans)
    .execute(conn)
    .await
    .db_error("failed to keep the plan of a campaign")?;
    Ok(())
}

// ---------------------------------------------------------------
// Spots
// ---------------------------------------------------------------

const SPOT_COLUMNS: &str =
    "j.id, s.campaign_id, j.name, j.enabled, j.weight, j.duration_ms, j.file_size, j.mime_type, j.loudness, j.created_at";

async fn fetch_spots(db: &PgPool, campaign_ids: &[Uuid]) -> Result<Vec<Spot>, AppError> {
    sqlx::query_as(&format!(
        "SELECT {SPOT_COLUMNS} FROM station_jingles j JOIN station_jingle_sets s ON s.id = j.set_id
         WHERE s.campaign_id = ANY($1) ORDER BY j.position, j.created_at, j.id"
    ))
    .bind(campaign_ids)
    .fetch_all(db)
    .await
    .db_error("failed to list spots")
}

/// The set that holds the spots of a campaign.
pub(super) async fn find_spot_set(db: &PgPool, station_id: Uuid, campaign_id: Uuid) -> Result<Uuid, AppError> {
    sqlx::query_scalar("SELECT id FROM station_jingle_sets WHERE campaign_id = $1 AND station_id = $2")
        .bind(campaign_id)
        .bind(station_id)
        .fetch_optional(db)
        .await
        .db_error("failed to find the spots of a campaign")?
        .ok_or_else(campaign_not_found)
}

pub(super) async fn find_spots(db: &PgPool, campaign_id: Uuid, ids: &[Uuid]) -> Result<Vec<Spot>, AppError> {
    let mut spots = fetch_spots(db, &[campaign_id]).await?;
    spots.retain(|spot| ids.contains(&spot.id));
    Ok(spots)
}

pub(super) async fn update_spot(
    conn: &mut PgConnection,
    station_id: Uuid,
    campaign_id: Uuid,
    spot_id: Uuid,
    request: &UpdateSpotRequest,
) -> Result<Spot, AppError> {
    sqlx::query_as(&format!(
        "UPDATE station_jingles j SET name = COALESCE($4, j.name), enabled = COALESCE($5, j.enabled), weight = COALESCE($6, j.weight)
         FROM station_jingle_sets s
         WHERE s.id = j.set_id AND j.id = $1 AND s.campaign_id = $2 AND s.station_id = $3
         RETURNING {SPOT_COLUMNS}"
    ))
    .bind(spot_id)
    .bind(campaign_id)
    .bind(station_id)
    .bind(&request.name)
    .bind(request.enabled)
    .bind(request.weight)
    .fetch_optional(conn)
    .await
    .db_error("failed to update a spot")?
    .ok_or_else(spot_not_found)
}

/// The file of a spot and its type.
pub(super) async fn find_spot_file(
    conn: &mut PgConnection,
    station_id: Uuid,
    campaign_id: Uuid,
    spot_id: Uuid,
) -> Result<(PathBuf, String), AppError> {
    let file: Option<(String, String)> = sqlx::query_as(
        "SELECT j.file_path, j.mime_type FROM station_jingles j JOIN station_jingle_sets s ON s.id = j.set_id
         WHERE j.id = $1 AND s.campaign_id = $2 AND s.station_id = $3",
    )
    .bind(spot_id)
    .bind(campaign_id)
    .bind(station_id)
    .fetch_optional(conn)
    .await
    .db_error("failed to find a spot")?;
    let (path, mime_type) = file.ok_or_else(spot_not_found)?;
    Ok((path.into(), mime_type))
}

/// Expects `lock_station_queue`; returns the file to delete.
pub(super) async fn delete_spot(conn: &mut PgConnection, station_id: Uuid, campaign_id: Uuid, spot_id: Uuid) -> Result<PathBuf, AppError> {
    let (file, _) = find_spot_file(&mut *conn, station_id, campaign_id, spot_id).await?;
    jingles::remove_from_queue(&mut *conn, &[spot_id]).await?;
    sqlx::query("DELETE FROM station_jingles WHERE id = $1")
        .bind(spot_id)
        .execute(conn)
        .await
        .db_error("failed to delete a spot")?;
    Ok(file)
}

// ---------------------------------------------------------------
// Breaks
// ---------------------------------------------------------------

const BREAK_COLUMNS: &str =
    "name, enabled, times, every_minutes, days, max_seconds, opening_set_id, closing_set_id, opening_template_id, closing_template_id";

/// Fills `$2` to `$11`.
fn bind_break<'q>(query: SaveQuery<'q>, settings: &'q BreakSettings) -> SaveQuery<'q> {
    query
        .bind(&settings.name)
        .bind(settings.enabled)
        .bind(&settings.times)
        .bind(settings.every_minutes)
        .bind(&settings.days)
        .bind(settings.max_seconds)
        .bind(settings.opening_set_id)
        .bind(settings.closing_set_id)
        .bind(settings.opening_template_id)
        .bind(settings.closing_template_id)
}

/// Oldest first.
pub(super) async fn list_breaks(db: &PgPool, station_id: Uuid) -> Result<Vec<AdBreak>, AppError> {
    sqlx::query_as("SELECT * FROM station_ad_breaks WHERE station_id = $1 ORDER BY created_at, id")
        .bind(station_id)
        .fetch_all(db)
        .await
        .db_error("failed to list ad breaks")
}

pub(super) async fn find_break(db: &PgPool, station_id: Uuid, break_id: Uuid) -> Result<AdBreak, AppError> {
    sqlx::query_as("SELECT * FROM station_ad_breaks WHERE id = $1 AND station_id = $2")
        .bind(break_id)
        .bind(station_id)
        .fetch_optional(db)
        .await
        .db_error("failed to read an ad break")?
        .ok_or_else(break_not_found)
}

pub(super) async fn enabled_breaks(conn: &mut PgConnection, station_id: Uuid) -> Result<Vec<AdBreak>, AppError> {
    sqlx::query_as("SELECT * FROM station_ad_breaks WHERE station_id = $1 AND enabled ORDER BY created_at, id")
        .bind(station_id)
        .fetch_all(conn)
        .await
        .db_error("failed to load ad breaks")
}

/// Whether these are jingle sets of the station.
pub(super) async fn are_jingle_sets(db: &PgPool, station_id: Uuid, set_ids: &[Uuid]) -> Result<bool, AppError> {
    sqlx::query_scalar(
        "SELECT NOT EXISTS (SELECT 1 FROM unnest($2::uuid[]) AS wanted(id) WHERE NOT EXISTS (
             SELECT 1 FROM station_jingle_sets s WHERE s.id = wanted.id AND s.station_id = $1 AND s.campaign_id IS NULL))",
    )
    .bind(station_id)
    .bind(set_ids)
    .fetch_one(db)
    .await
    .db_error("failed to check the jingle sets of an ad break")
}

/// Whether these are TTS templates. They belong to the server, not to a
/// station.
pub(super) async fn are_templates(db: &PgPool, template_ids: &[Uuid]) -> Result<bool, AppError> {
    sqlx::query_scalar(
        "SELECT NOT EXISTS (SELECT 1 FROM unnest($1::uuid[]) AS wanted(id)
                            WHERE NOT EXISTS (SELECT 1 FROM tts_templates t WHERE t.id = wanted.id AND NOT t.one_off))",
    )
    .bind(template_ids)
    .fetch_one(db)
    .await
    .db_error("failed to check the TTS templates of an ad break")
}

/// How long the last speech of each template was, in milliseconds. Templates
/// that never spoke are missing.
pub(super) async fn speech_lengths(conn: &mut PgConnection, template_ids: &[Uuid]) -> Result<HashMap<Uuid, i32>, AppError> {
    if template_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let lengths: Vec<(Uuid, i32)> =
        sqlx::query_as("SELECT id, last_clip_ms FROM tts_templates WHERE id = ANY($1) AND last_clip_ms IS NOT NULL")
            .bind(template_ids)
            .fetch_all(conn)
            .await
            .db_error("failed to load the length of speech")?;
    Ok(lengths.into_iter().collect())
}

pub(super) async fn insert_break(db: &PgPool, station_id: Uuid, settings: &BreakSettings) -> Result<Uuid, AppError> {
    let query = format!(
        "INSERT INTO station_ad_breaks (station_id, {BREAK_COLUMNS}) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING id"
    );
    bind_break(sqlx::query_scalar(&query).bind(station_id), settings)
        .fetch_one(db)
        .await
        .db_error("failed to create an ad break")
}

/// Also starts it anew: times that already passed today stay silent, and an
/// interval begins. Expects `lock_station_queue`.
pub(super) async fn update_break(
    conn: &mut PgConnection,
    station_id: Uuid,
    break_id: Uuid,
    settings: &BreakSettings,
) -> Result<(), AppError> {
    drop_waiting_break(&mut *conn, station_id, break_id).await?;
    let query = format!(
        "UPDATE station_ad_breaks
         SET ({BREAK_COLUMNS}) = ($2, $3, $4, $5, $6, $7, $8, $9, $10, $11), last_fired_at = NOW(), updated_at = NOW()
         WHERE id = $1 AND station_id = $12 RETURNING id"
    );
    bind_break(sqlx::query_scalar(&query).bind(break_id), settings)
        .bind(station_id)
        .fetch_optional(conn)
        .await
        .db_error("failed to update an ad break")?
        .map(drop)
        .ok_or_else(break_not_found)
}

/// Expects `lock_station_queue`.
pub(super) async fn delete_break(conn: &mut PgConnection, station_id: Uuid, break_id: Uuid) -> Result<(), AppError> {
    drop_waiting_break(&mut *conn, station_id, break_id).await?;
    let deleted = sqlx::query("DELETE FROM station_ad_breaks WHERE id = $1 AND station_id = $2")
        .bind(break_id)
        .bind(station_id)
        .execute(conn)
        .await
        .db_error("failed to delete an ad break")?;
    if deleted.rows_affected() == 0 {
        return Err(break_not_found());
    }
    Ok(())
}

/// Takes a break out of the queue unless it is on air already.
async fn drop_waiting_break(conn: &mut PgConnection, station_id: Uuid, break_id: Uuid) -> Result<(), AppError> {
    sqlx::query(&format!(
        "DELETE FROM station_queue sq USING ({AD_ROWS}) b, stations st
         WHERE b.queue_item_id = sq.id AND st.id = sq.station_id AND sq.station_id = $1 AND b.ad_break_id = $2 AND {NOT_STARTED}
           AND b.ad_group IS DISTINCT FROM (SELECT on_air.ad_group FROM ({AD_ROWS}) on_air
                                            WHERE on_air.queue_item_id = st.current_queue_item_id)"
    ))
    .bind(station_id)
    .bind(break_id)
    .execute(conn)
    .await
    .db_error("failed to remove an ad break from the queue")?;
    Ok(())
}

pub(super) async fn mark_fired(conn: &mut PgConnection, due: &[(&AdBreak, DateTime<Utc>)]) -> Result<(), AppError> {
    let (ids, times): (Vec<Uuid>, Vec<DateTime<Utc>>) = due.iter().map(|(ad_break, at)| (ad_break.id, *at)).unzip();
    sqlx::query(
        "UPDATE station_ad_breaks b SET last_fired_at = due.at FROM unnest($1::uuid[], $2::timestamptz[]) AS due(id, at)
         WHERE b.id = due.id",
    )
    .bind(&ids)
    .bind(&times)
    .execute(conn)
    .await
    .db_error("failed to save when a break was due")?;
    Ok(())
}

// ---------------------------------------------------------------
// Pacing
// ---------------------------------------------------------------

#[derive(sqlx::FromRow)]
struct Play {
    campaign_id: Uuid,
    queue_item_id: Uuid,
    completed: bool,
    on_air: bool,
}

/// Plays of a campaign that were heard on the day, are heard now or will be.
/// A row counts once, whether the queue or the history knows about it first.
fn committed(campaign_id: Uuid, plays: &[Play], waiting: &[(Uuid, Uuid)]) -> i64 {
    let own = |play: &&Play| play.campaign_id == campaign_id;
    let heard: Vec<Uuid> = plays
        .iter()
        .filter(own)
        .filter(|play| play.completed)
        .map(|play| play.queue_item_id)
        .collect();
    let on_air = plays.iter().filter(own).filter(|play| play.on_air).map(|play| play.queue_item_id);
    let queued = waiting
        .iter()
        .filter(|(campaign, _)| *campaign == campaign_id)
        .map(|(_, item)| *item);
    let coming: HashSet<Uuid> = on_air.chain(queued).filter(|item| !heard.contains(item)).collect();
    (heard.len() + coming.len()) as i64
}

/// The campaigns that run on the day of `airs_at`, with what they still owe.
/// `waiting` are their spots in the queue, as (campaign, queue item).
pub(super) async fn contenders(
    conn: &mut PgConnection,
    station_id: Uuid,
    airs_at: DateTime<Local>,
    waiting: &[(Uuid, Uuid)],
) -> Result<Vec<Contender>, AppError> {
    #[derive(sqlx::FromRow)]
    struct SpotRow {
        id: Uuid,
        campaign_id: Uuid,
        duration_ms: i32,
        weight: i32,
        enabled: bool,
        last_queued_at: Option<DateTime<Utc>>,
    }

    let day = airs_at.date_naive();
    let campaigns: Vec<CampaignRow> = sqlx::query_as(
        "SELECT * FROM station_campaigns WHERE station_id = $1 AND enabled AND $2 BETWEEN starts_on AND ends_on ORDER BY created_at, id",
    )
    .bind(station_id)
    .bind(day)
    .fetch_all(&mut *conn)
    .await
    .db_error("failed to load campaigns")?;
    if campaigns.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = campaigns.iter().map(|campaign| campaign.id).collect();
    let before: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT campaign_id, COUNT(*) FROM ad_plays WHERE campaign_id = ANY($1) AND completed AND started_at < $2 GROUP BY campaign_id",
    )
    .bind(&ids)
    .bind(day_start(day))
    .fetch_all(&mut *conn)
    .await
    .db_error("failed to count earlier plays")?;
    let before: HashMap<Uuid, i64> = before.into_iter().collect();
    let plays: Vec<Play> = sqlx::query_as(
        "SELECT campaign_id, queue_item_id, completed, ended_at IS NULL AS on_air FROM ad_plays
         WHERE campaign_id = ANY($1) AND started_at >= $2",
    )
    .bind(&ids)
    .bind(day_start(day))
    .fetch_all(&mut *conn)
    .await
    .db_error("failed to load the plays of the day")?;
    // Of every campaign: the last break may have been full of others.
    let spots: Vec<SpotRow> = sqlx::query_as(
        "SELECT j.id, s.campaign_id, j.duration_ms, j.weight, j.enabled, j.last_queued_at
         FROM station_jingles j JOIN station_jingle_sets s ON s.id = j.set_id
         WHERE s.station_id = $1 AND s.campaign_id IS NOT NULL ORDER BY j.position, j.created_at, j.id",
    )
    .bind(station_id)
    .fetch_all(conn)
    .await
    .db_error("failed to load spots")?;
    let last_break = spots.iter().filter_map(|spot| spot.last_queued_at).max();

    let contender = |campaign: CampaignRow| {
        let aired_before = before.get(&campaign.id).copied().unwrap_or(0);
        let own = spots.iter().filter(|spot| spot.enabled && spot.campaign_id == campaign.id);
        Contender {
            id: campaign.id,
            window: campaign.settings.window(),
            planned: pacing::planned(&campaign.settings, campaign.created_on(), day, aired_before),
            committed: committed(campaign.id, &plays, waiting),
            spots: own
                .map(|spot| pacing::Spot {
                    id: spot.id,
                    duration_ms: spot.duration_ms,
                    weight: spot.weight,
                    in_last_break: spot.last_queued_at.is_some() && spot.last_queued_at == last_break,
                })
                .collect(),
            advertiser: campaign.settings.advertiser,
        }
    };
    Ok(campaigns.into_iter().map(contender).collect())
}

/// Gives the spots of one break the same time, later than any other: that is
/// how [`contenders`] knows the last break.
pub(super) async fn mark_queued(conn: &mut PgConnection, station_id: Uuid, spot_ids: &[Uuid]) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE station_jingles SET last_queued_at = GREATEST(NOW(), (
             SELECT MAX(j.last_queued_at) + INTERVAL '1 microsecond' FROM station_jingles j JOIN station_jingle_sets s ON s.id = j.set_id
             WHERE s.station_id = $1 AND s.campaign_id IS NOT NULL))
         WHERE id = ANY($2)",
    )
    .bind(station_id)
    .bind(spot_ids)
    .execute(conn)
    .await
    .db_error("failed to save which spots were queued")?;
    Ok(())
}

// ---------------------------------------------------------------
// Report
// ---------------------------------------------------------------

#[derive(sqlx::FromRow)]
struct FrozenDay {
    campaign_id: Uuid,
    day: NaiveDate,
    campaign_name: String,
    advertiser: String,
    planned: i32,
}

#[derive(sqlx::FromRow)]
struct AiredPlay {
    campaign_id: Uuid,
    campaign_name: String,
    advertiser: String,
    started_at: DateTime<Utc>,
}

/// The days of a period until today on which something was planned or aired.
/// `planned` gets the day and the number of plays before it.
fn report_days(
    period: Period,
    today: NaiveDate,
    aired: &HashMap<NaiveDate, i64>,
    mut before: i64,
    planned: impl Fn(NaiveDate, i64) -> i64,
) -> Vec<DayReport> {
    let mut days = Vec::new();
    for day in period.from.iter_days().take_while(|day| *day <= period.to.min(today)) {
        let aired = aired.get(&day).copied().unwrap_or(0);
        let planned = planned(day, before);
        before += aired;
        if planned > 0 || aired > 0 {
            days.push(DayReport {
                day,
                planned,
                aired,
                missed: if day < today { (planned - aired).max(0) } else { 0 },
            });
        }
    }
    days
}

/// What was planned and aired, by campaign, also for deleted ones. Campaigns
/// without anything in the period are left out.
pub(super) async fn report(
    db: &PgPool,
    station_id: Uuid,
    campaign_id: Option<Uuid>,
    period: Period,
    today: NaiveDate,
) -> Result<Vec<CampaignReport>, AppError> {
    let campaigns = fetch_campaigns(db, station_id, campaign_id).await?;
    let frozen: Vec<FrozenDay> = sqlx::query_as(
        "SELECT campaign_id, day, campaign_name, advertiser, planned FROM ad_campaign_days
         WHERE station_id = $1 AND ($2::uuid IS NULL OR campaign_id = $2) AND day BETWEEN $3 AND $4 ORDER BY day",
    )
    .bind(station_id)
    .bind(campaign_id)
    .bind(period.from)
    .bind(period.to)
    .fetch_all(db)
    .await
    .db_error("failed to load the plans of campaigns")?;
    let plays: Vec<AiredPlay> = sqlx::query_as(
        "SELECT campaign_id, campaign_name, advertiser, started_at FROM ad_plays
         WHERE station_id = $1 AND ($2::uuid IS NULL OR campaign_id = $2) AND completed AND started_at >= $3 AND started_at < $4
         ORDER BY started_at",
    )
    .bind(station_id)
    .bind(campaign_id)
    .bind(day_start(period.from))
    .bind(day_start(period.to + TimeDelta::days(1)))
    .fetch_all(db)
    .await
    .db_error("failed to load the plays of campaigns")?;
    let before: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT campaign_id, COUNT(*) FROM ad_plays WHERE station_id = $1 AND completed AND started_at < $2 GROUP BY campaign_id",
    )
    .bind(station_id)
    .bind(day_start(period.from))
    .fetch_all(db)
    .await
    .db_error("failed to count earlier plays")?;
    let before: HashMap<Uuid, i64> = before.into_iter().collect();

    // The names used last come last.
    let mut names: HashMap<Uuid, (String, String)> = HashMap::new();
    let mut aired: HashMap<Uuid, HashMap<NaiveDate, i64>> = HashMap::new();
    let mut plans: HashMap<Uuid, HashMap<NaiveDate, i64>> = HashMap::new();
    for play in plays {
        *aired
            .entry(play.campaign_id)
            .or_default()
            .entry(local_day(play.started_at))
            .or_default() += 1;
        names.insert(play.campaign_id, (play.campaign_name, play.advertiser));
    }
    for day in frozen {
        plans.entry(day.campaign_id).or_default().insert(day.day, day.planned.into());
        names.insert(day.campaign_id, (day.campaign_name, day.advertiser));
    }

    let nothing = HashMap::new();
    let build = |id: Uuid, name: String, advertiser: String, campaign: Option<&CampaignRow>| {
        let plan = plans.get(&id).unwrap_or(&nothing);
        let planned = |day: NaiveDate, before: i64| {
            let kept = plan.get(&day).copied();
            kept.or_else(|| campaign.map(|campaign| pacing::planned(&campaign.settings, campaign.created_on(), day, before)))
                .unwrap_or(0)
        };
        let aired_before = before.get(&id).copied().unwrap_or(0);
        let days = report_days(period, today, aired.get(&id).unwrap_or(&nothing), aired_before, planned);
        CampaignReport {
            campaign_id: id,
            name,
            advertiser,
            deleted: campaign.is_none(),
            planned: days.iter().map(|day| day.planned).sum(),
            aired: days.iter().map(|day| day.aired).sum(),
            missed: days.iter().map(|day| day.missed).sum(),
            days,
        }
    };
    let mut reports: Vec<CampaignReport> = campaigns
        .iter()
        .map(|campaign| {
            names.remove(&campaign.id);
            let settings = &campaign.settings;
            build(campaign.id, settings.name.clone(), settings.advertiser.clone(), Some(campaign))
        })
        .collect();
    reports.extend(names.into_iter().map(|(id, (name, advertiser))| build(id, name, advertiser, None)));
    reports.retain(|report| !report.days.is_empty());
    reports.sort_by_cached_key(|report| (report.name.to_lowercase(), report.campaign_id));
    Ok(reports)
}

/// Fails unless the campaign exists or something is known of a deleted one.
pub(super) async fn check_known(db: &PgPool, station_id: Uuid, campaign_id: Uuid) -> Result<(), AppError> {
    let is_known: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM station_campaigns WHERE id = $1 AND station_id = $2)
             OR EXISTS (SELECT 1 FROM ad_plays WHERE campaign_id = $1 AND station_id = $2)
             OR EXISTS (SELECT 1 FROM ad_campaign_days WHERE campaign_id = $1 AND station_id = $2)",
    )
    .bind(campaign_id)
    .bind(station_id)
    .fetch_one(db)
    .await
    .db_error("failed to find a campaign")?;
    is_known.then_some(()).ok_or_else(campaign_not_found)
}

const PLAYS: &str = "FROM ad_plays WHERE station_id = $1 AND campaign_id = $2 AND started_at >= $3 AND started_at < $4";

/// The plays of a campaign, newest first, also the incomplete ones. Without a
/// limit all of them.
pub(super) async fn list_plays(
    db: &PgPool,
    station_id: Uuid,
    campaign_id: Uuid,
    period: Period,
    limit: Option<i64>,
    offset: i64,
) -> Result<Vec<AdPlay>, AppError> {
    sqlx::query_as(&format!(
        "SELECT id, spot_id, campaign_name, advertiser, spot_name, started_at, duration_ms, seconds_heard, completed, listeners
         {PLAYS} ORDER BY started_at DESC, id DESC LIMIT $5 OFFSET $6"
    ))
    .bind(station_id)
    .bind(campaign_id)
    .bind(day_start(period.from))
    .bind(day_start(period.to + TimeDelta::days(1)))
    .bind(limit)
    .bind(offset)
    .fetch_all(db)
    .await
    .db_error("failed to list plays")
}

pub(super) async fn count_plays(db: &PgPool, station_id: Uuid, campaign_id: Uuid, period: Period) -> Result<i64, AppError> {
    sqlx::query_scalar(&format!("SELECT COUNT(*) {PLAYS}"))
        .bind(station_id)
        .bind(campaign_id)
        .bind(day_start(period.from))
        .bind(day_start(period.to + TimeDelta::days(1)))
        .fetch_one(db)
        .await
        .db_error("failed to count plays")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 5, day).unwrap()
    }

    #[test]
    fn what_was_missed_is_not_carried_over() {
        let period = Period {
            from: date(1),
            to: date(9),
        };
        let aired = HashMap::from([(date(2), 4), (date(3), 1), (date(4), 5), (date(5), 1)]);
        let planned = |day: NaiveDate, _| if day == date(1) { 0 } else { 4 };
        let row = |day, planned, aired, missed| DayReport {
            day: date(day),
            planned,
            aired,
            missed,
        };
        assert_eq!(
            report_days(period, date(5), &aired, 0, planned),
            [row(2, 4, 4, 0), row(3, 4, 1, 3), row(4, 4, 5, 0), row(5, 4, 1, 0)],
            "today is not over, and nothing is known about tomorrow"
        );
    }

    #[test]
    fn the_total_counts_the_days_before() {
        let period = Period {
            from: date(3),
            to: date(5),
        };
        let aired = HashMap::from([(date(3), 4), (date(4), 1)]);
        let days = report_days(period, date(9), &aired, 5, |_, before| (10 - before).clamp(0, 4));
        let planned: Vec<i64> = days.iter().map(|day| day.planned).collect();
        assert_eq!(planned, [4, 1]);
    }

    #[test]
    fn a_play_is_counted_once_and_an_unfinished_one_not_at_all() {
        let campaign = Uuid::from_u128(1);
        let play = |item: u128, completed, on_air| Play {
            campaign_id: campaign,
            queue_item_id: Uuid::from_u128(item),
            completed,
            on_air,
        };
        let waiting = |items: &[u128]| -> Vec<(Uuid, Uuid)> {
            let own = items.iter().map(|item| (campaign, Uuid::from_u128(*item)));
            own.chain([(Uuid::from_u128(2), Uuid::from_u128(99))]).collect()
        };
        // Skipped or cut off by a DJ: owed again.
        assert_eq!(
            committed(campaign, &[play(1, true, false), play(2, false, false)], &waiting(&[])),
            1
        );
        // On air, whether its row is still in the queue or not.
        assert_eq!(committed(campaign, &[play(1, false, true)], &waiting(&[1, 2])), 2);
        assert_eq!(committed(campaign, &[play(1, false, true)], &waiting(&[2])), 2);
        // Heard to the end, but the queue has not moved on yet.
        assert_eq!(committed(campaign, &[play(1, true, false)], &waiting(&[1])), 1);
        // Interrupted by a restart, and to be played again.
        assert_eq!(committed(campaign, &[play(1, false, false)], &waiting(&[1])), 1);
    }
}
