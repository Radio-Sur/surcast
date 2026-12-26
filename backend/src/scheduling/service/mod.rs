pub mod auto_fill;
mod chart;
pub mod recurrence;

pub use recurrence::*;

use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use self::auto_fill::AutoFillConfig;
use self::chart::ChartRun;
use crate::errors::{AppError, DbResult};
use crate::playlists::models::PlaylistMode;
use crate::scheduling::models::{AutoDjMode, RecurrenceType, SourceType};

#[derive(sqlx::FromRow)]
#[allow(dead_code)]
struct StationScheduleRow {
    id: Uuid,
    day_of_week: i16,
    start_time: NaiveTime,
    end_time: NaiveTime,
    source_type: SourceType,
    playlist_id: Option<Uuid>,
    playlist_mode: Option<PlaylistMode>,
    auto_dj_mode: Option<AutoDjMode>,
    auto_dj_avoid_repeat: Option<bool>,
    auto_dj_min_gap: Option<i32>,
    auto_dj_songs_ahead: Option<i32>,
}

#[derive(sqlx::FromRow)]
#[allow(dead_code)]
struct StationScheduleEventRow {
    id: Uuid,
    title: String,
    start_date: NaiveDate,
    start_time: NaiveTime,
    end_time: NaiveTime,
    source_type: SourceType,
    playlist_id: Option<Uuid>,
    playlist_mode: Option<PlaylistMode>,
    auto_dj_mode: Option<AutoDjMode>,
    auto_dj_avoid_repeat: Option<bool>,
    auto_dj_min_gap: Option<i32>,
    auto_dj_songs_ahead: Option<i32>,
    recurrence_type: RecurrenceType,
    recurrence_interval: Option<i32>,
    recurrence_days: Option<String>,
    recurrence_end_date: Option<NaiveDate>,
    recurrence_count: Option<i32>,
}

/// The schedule or event occurrence that is on now.
struct ActiveSchedule {
    /// Names the occurrence by the date it started on, so an overnight slot
    /// stays the same run after midnight.
    pub run_key: String,
    pub source_type: SourceType,
    pub playlist_id: Option<Uuid>,
    pub playlist_mode: Option<PlaylistMode>,
    pub auto_dj_mode: Option<AutoDjMode>,
    pub auto_dj_avoid_repeat: Option<bool>,
    pub auto_dj_min_gap: Option<i32>,
    pub auto_dj_songs_ahead: Option<i32>,
}

fn find_active_schedule(schedules: &[StationScheduleRow], now: NaiveDateTime) -> Option<ActiveSchedule> {
    let current_day = now.weekday().num_days_from_monday() as i16;
    let current_time = now.time();
    let current_seconds = current_time.hour() as i32 * 3600 + current_time.minute() as i32 * 60 + current_time.second() as i32;

    let mut best: Option<(i32, &StationScheduleRow)> = None;

    for entry in schedules {
        let start_seconds = entry.start_time.hour() as i32 * 3600 + entry.start_time.minute() as i32 * 60;
        let end_seconds = entry.end_time.hour() as i32 * 3600 + entry.end_time.minute() as i32 * 60;

        let is_active = if end_seconds > start_seconds {
            entry.day_of_week == current_day && current_seconds >= start_seconds && current_seconds < end_seconds
        } else {
            (entry.day_of_week == current_day && current_seconds >= start_seconds)
                || (entry.day_of_week == (current_day + 6) % 7 && current_seconds < end_seconds)
        };

        let start_seconds = if entry.day_of_week == current_day {
            start_seconds
        } else {
            start_seconds - 86400
        };

        if is_active {
            match best {
                Some((best_start, _)) if start_seconds > best_start => {
                    best = Some((start_seconds, entry));
                }
                None => {
                    best = Some((start_seconds, entry));
                }
                _ => {}
            }
        }
    }

    best.map(|(start_seconds, entry)| ActiveSchedule {
        run_key: format!("schedule:{}:{}", entry.id, start_date(now.date(), start_seconds < 0)),
        source_type: entry.source_type.clone(),
        playlist_id: entry.playlist_id,
        playlist_mode: entry.playlist_mode,
        auto_dj_mode: entry.auto_dj_mode.clone(),
        auto_dj_avoid_repeat: entry.auto_dj_avoid_repeat,
        auto_dj_min_gap: entry.auto_dj_min_gap,
        auto_dj_songs_ahead: entry.auto_dj_songs_ahead,
    })
}

/// The date an occurrence active today started on.
fn start_date(today: NaiveDate, since_yesterday: bool) -> NaiveDate {
    if since_yesterday {
        today.pred_opt().unwrap_or(today)
    } else {
        today
    }
}

#[cfg(test)]
#[test]
fn overnight_schedule_belongs_to_its_start_day() {
    let schedules = [StationScheduleRow {
        id: Uuid::new_v4(),
        day_of_week: 0,
        start_time: NaiveTime::from_hms_opt(23, 0, 0).unwrap(),
        end_time: NaiveTime::from_hms_opt(1, 0, 0).unwrap(),
        source_type: SourceType::GlobalLibrary,
        playlist_id: None,
        playlist_mode: None,
        auto_dj_mode: None,
        auto_dj_avoid_repeat: None,
        auto_dj_min_gap: None,
        auto_dj_songs_ahead: None,
    }];
    let monday = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
    let tuesday = monday.succ_opt().unwrap();
    let run_key = |date: NaiveDate, hour, minute| {
        find_active_schedule(&schedules, date.and_hms_opt(hour, minute, 0).unwrap()).map(|active| active.run_key)
    };
    let started_monday = Some(format!("schedule:{}:2026-01-05", schedules[0].id));
    assert_eq!(run_key(monday, 0, 30), None);
    assert_eq!(run_key(monday, 23, 30), started_monday);
    assert_eq!(run_key(tuesday, 0, 30), started_monday);
    assert_eq!(run_key(tuesday, 1, 0), None);
}

async fn fill_from_active_schedule_locked(
    connection: &mut PgConnection,
    station_id: Uuid,
    active: &ActiveSchedule,
    analyze: &mut Vec<Uuid>,
) -> Result<(), AppError> {
    let playlist_id = match active.source_type {
        SourceType::Playlist => match active.playlist_id {
            Some(playlist_id) => Some(playlist_id),
            None => return Ok(()),
        },
        SourceType::StationLibrary | SourceType::GlobalLibrary | SourceType::WeightedPlaylists => None,
    };
    let source_is_chart = active.playlist_mode == Some(PlaylistMode::Chart);
    let songs_ahead = match (playlist_id, &active.auto_dj_mode) {
        (Some(playlist_id), None) if !source_is_chart => {
            return auto_fill::fill_from_playlist_locked(connection, station_id, playlist_id, active.auto_dj_songs_ahead, analyze).await;
        }
        (Some(_), None) if active.auto_dj_songs_ahead.is_none() => auto_fill::station_songs_ahead(&mut *connection, station_id).await?,
        _ => active.auto_dj_songs_ahead.unwrap_or(5),
    };
    let config = AutoFillConfig {
        source_type: active.source_type.clone(),
        source_playlist_id: playlist_id,
        source_is_chart,
        origin_playlist_id: playlist_id,
        mode: active.auto_dj_mode.clone().unwrap_or_default(),
        avoid_repeat: active.auto_dj_avoid_repeat.unwrap_or(false),
        min_gap: active.auto_dj_min_gap.unwrap_or(3),
        songs_ahead,
    };

    // A chart plays once per occurrence, then AutoDJ takes the rest of the slot.
    let once = ChartRun {
        key: &active.run_key,
        slot_key: None,
        looping: false,
    };
    if !auto_fill::fill_from_auto_dj_source_locked(&mut *connection, station_id, &config, once, analyze).await? {
        return Ok(());
    }
    let queued = analyze.len();
    auto_fill::fill_from_auto_config_locked(&mut *connection, station_id, Some((&active.run_key, songs_ahead)), analyze).await?;
    if analyze.len() == queued {
        // AutoDJ has nothing to play: repeating the chart beats silence.
        let again = ChartRun { looping: true, ..once };
        auto_fill::fill_from_auto_dj_source_locked(connection, station_id, &config, again, analyze).await?;
    }
    Ok(())
}

pub async fn fill_queue_from_schedule(db: &PgPool, station_id: Uuid, music_dir: &str) -> Result<(), AppError> {
    // One advisory lock for the whole fill, so a manual trigger and a
    // streamer commit-fill can never count the queue from interleaved
    // cursor states (which used to over- and under-fill the window).
    let mut transaction = db.begin().await.db_error("failed to begin AutoDJ queue transaction")?;
    self::auto_fill::lock_station_queue(&mut transaction, station_id).await?;
    let analyze = fill_queue_from_schedule_locked(&mut transaction, station_id).await?;
    transaction.commit().await.db_error("failed to commit AutoDJ queue fill")?;
    spawn_pending_analyses(db, station_id, music_dir, &analyze);
    Ok(())
}

/// Song analysis is a side effect that cannot be rolled back: it must only
/// run after the fill transaction committed, never for rows a failed attempt
/// rolled back (a retry would otherwise analyze the same song repeatedly).
fn spawn_pending_analyses(db: &PgPool, station_id: Uuid, music_dir: &str, analyze: &[Uuid]) {
    for song_id in analyze {
        crate::songs::analysis::spawn_analysis(db, *song_id, station_id, music_dir);
    }
}

/// Fill variant that runs inside an already locked transaction. The caller
/// owns the advisory lock; no nested transaction is opened.
pub(crate) async fn fill_queue_from_schedule_locked(connection: &mut PgConnection, station_id: Uuid) -> Result<Vec<Uuid>, AppError> {
    let mut analyze = Vec::new();
    let now = Local::now().naive_local();
    let current_time = now.time();

    let schedules = sqlx::query_as::<_, StationScheduleRow>(
        "SELECT id, day_of_week, start_time, end_time, source_type, playlist_id, (SELECT p.mode FROM playlists p WHERE p.id = playlist_id) AS playlist_mode, auto_dj_mode, auto_dj_avoid_repeat, auto_dj_min_gap, auto_dj_songs_ahead FROM station_schedules WHERE station_id = $1 ORDER BY day_of_week, start_time",
    )
    .bind(station_id)
    .fetch_all(&mut *connection)
    .await
    .db_error("failed to load station schedules")?;

    if let Some(active) = find_active_schedule(&schedules, now) {
        fill_from_active_schedule_locked(&mut *connection, station_id, &active, &mut analyze).await?;
        return Ok(analyze);
    }

    let events = sqlx::query_as::<_, StationScheduleEventRow>(
        "SELECT id, title, start_date, start_time, end_time, source_type, playlist_id, (SELECT p.mode FROM playlists p WHERE p.id = playlist_id) AS playlist_mode, auto_dj_mode, auto_dj_avoid_repeat, auto_dj_min_gap, auto_dj_songs_ahead, recurrence_type, recurrence_interval, recurrence_days, recurrence_end_date, recurrence_count FROM station_schedule_events WHERE station_id = $1 ORDER BY start_date, start_time",
    )
    .bind(station_id)
    .fetch_all(&mut *connection)
    .await
    .db_error("failed to load station events")?;

    for event in events {
        let occurrence_date = start_date(now.date(), event.end_time <= event.start_time && current_time < event.end_time);
        if !self::recurrence::matches_recurrence(
            occurrence_date,
            event.start_date,
            &event.recurrence_type,
            event.recurrence_interval,
            event.recurrence_days.as_deref(),
            event.recurrence_end_date,
            event.recurrence_count,
        ) {
            continue;
        }

        let current_secs = current_time.hour() as i32 * 3600 + current_time.minute() as i32 * 60 + current_time.second() as i32;
        let start_secs = event.start_time.hour() as i32 * 3600 + event.start_time.minute() as i32 * 60;
        let end_secs = event.end_time.hour() as i32 * 3600 + event.end_time.minute() as i32 * 60;

        let is_active = if end_secs > start_secs {
            current_secs >= start_secs && current_secs < end_secs
        } else {
            current_secs >= start_secs || current_secs < end_secs
        };

        if is_active {
            let active = ActiveSchedule {
                run_key: format!("event:{}:{occurrence_date}", event.id),
                source_type: event.source_type,
                playlist_id: event.playlist_id,
                playlist_mode: event.playlist_mode,
                auto_dj_mode: event.auto_dj_mode,
                auto_dj_avoid_repeat: event.auto_dj_avoid_repeat,
                auto_dj_min_gap: event.auto_dj_min_gap,
                auto_dj_songs_ahead: event.auto_dj_songs_ahead,
            };
            fill_from_active_schedule_locked(&mut *connection, station_id, &active, &mut analyze).await?;
            return Ok(analyze);
        }
    }

    self::auto_fill::fill_from_auto_config_locked(&mut *connection, station_id, None, &mut analyze).await?;

    Ok(analyze)
}
