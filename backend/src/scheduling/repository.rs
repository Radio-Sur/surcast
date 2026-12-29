use std::collections::HashMap;

use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::errors::{AppError, DbResult};
use crate::scheduling::models::*;

/// Columns of [`SlotProgram`] and the names shown for it.
const PROGRAM_COLUMNS: &str = "source_type, playlist_id, clock_id, start_mode, auto_dj_mode, auto_dj_avoid_repeat, auto_dj_min_gap, \
     auto_dj_songs_ahead, (SELECT p.name FROM playlists p WHERE p.id = playlist_id) AS playlist_name, \
     (SELECT c.name FROM station_clocks c WHERE c.id = clock_id) AS clock_name";

const SCHEDULE_COLUMNS: &str = "id, station_id, day_of_week, start_time, end_time, holiday_rule, excluded_dates, created_at";

const EVENT_COLUMNS: &str = "id, station_id, title, start_date, start_time, end_time, recurrence_type, recurrence_interval, \
     recurrence_days, recurrence_end_date, recurrence_count, holiday_rule, excluded_dates, created_at, updated_at";

pub async fn find_schedules_for_station(db: impl sqlx::PgExecutor<'_>, station_id: Uuid) -> Result<Vec<StationSchedule>, AppError> {
    sqlx::query_as(&format!(
        "SELECT {SCHEDULE_COLUMNS}, {PROGRAM_COLUMNS} FROM station_schedules WHERE station_id = $1 ORDER BY day_of_week, start_time"
    ))
    .bind(station_id)
    .fetch_all(db)
    .await
    .db_error("failed to list schedules")
}

pub async fn find_schedule_by_id(db: &PgPool, id: Uuid) -> Result<Option<StationSchedule>, AppError> {
    sqlx::query_as(&format!(
        "SELECT {SCHEDULE_COLUMNS}, {PROGRAM_COLUMNS} FROM station_schedules WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(db)
    .await
    .db_error("failed to find schedule")
}

pub async fn insert_schedule(
    db: impl sqlx::PgExecutor<'_>,
    station_id: Uuid,
    schedule: &ScheduleInput,
) -> Result<StationSchedule, AppError> {
    let program = &schedule.program;
    sqlx::query_as(&format!(
        "INSERT INTO station_schedules (station_id, day_of_week, start_time, end_time, source_type, playlist_id, clock_id, start_mode,
                                        auto_dj_mode, auto_dj_avoid_repeat, auto_dj_min_gap, auto_dj_songs_ahead, holiday_rule,
                                        excluded_dates)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
         RETURNING {SCHEDULE_COLUMNS}, {PROGRAM_COLUMNS}"
    ))
    .bind(station_id)
    .bind(schedule.day_of_week)
    .bind(schedule.start_time)
    .bind(schedule.end_time)
    .bind(program.source_type)
    .bind(program.playlist_id)
    .bind(program.clock_id)
    .bind(program.start_mode)
    .bind(program.auto_dj_mode)
    .bind(program.auto_dj_avoid_repeat)
    .bind(program.auto_dj_min_gap)
    .bind(program.auto_dj_songs_ahead)
    .bind(schedule.limits.holiday_rule)
    .bind(&schedule.limits.excluded_dates)
    .fetch_one(db)
    .await
    .db_error("failed to create schedule")
}

pub async fn update_schedule(db: &PgPool, id: Uuid, schedule: &ScheduleInput) -> Result<StationSchedule, AppError> {
    let program = &schedule.program;
    sqlx::query_as(&format!(
        "UPDATE station_schedules
         SET day_of_week = $2, start_time = $3, end_time = $4, source_type = $5, playlist_id = $6, clock_id = $7, start_mode = $8,
             auto_dj_mode = $9, auto_dj_avoid_repeat = $10, auto_dj_min_gap = $11, auto_dj_songs_ahead = $12, holiday_rule = $13,
             excluded_dates = $14
         WHERE id = $1
         RETURNING {SCHEDULE_COLUMNS}, {PROGRAM_COLUMNS}"
    ))
    .bind(id)
    .bind(schedule.day_of_week)
    .bind(schedule.start_time)
    .bind(schedule.end_time)
    .bind(program.source_type)
    .bind(program.playlist_id)
    .bind(program.clock_id)
    .bind(program.start_mode)
    .bind(program.auto_dj_mode)
    .bind(program.auto_dj_avoid_repeat)
    .bind(program.auto_dj_min_gap)
    .bind(program.auto_dj_songs_ahead)
    .bind(schedule.limits.holiday_rule)
    .bind(&schedule.limits.excluded_dates)
    .fetch_one(db)
    .await
    .db_error("failed to update schedule")
}

pub async fn delete_schedule(db: &PgPool, id: Uuid) -> Result<u64, AppError> {
    let result = sqlx::query("DELETE FROM station_schedules WHERE id = $1")
        .bind(id)
        .execute(db)
        .await
        .db_error("failed to delete schedule")?;
    Ok(result.rows_affected())
}

pub async fn find_events_for_station(db: impl sqlx::PgExecutor<'_>, station_id: Uuid) -> Result<Vec<StationScheduleEvent>, AppError> {
    sqlx::query_as(&format!(
        "SELECT {EVENT_COLUMNS}, {PROGRAM_COLUMNS} FROM station_schedule_events WHERE station_id = $1 ORDER BY start_date, start_time"
    ))
    .bind(station_id)
    .fetch_all(db)
    .await
    .db_error("failed to list schedule events")
}

pub async fn find_event_by_id(db: &PgPool, id: Uuid) -> Result<Option<StationScheduleEvent>, AppError> {
    sqlx::query_as(&format!(
        "SELECT {EVENT_COLUMNS}, {PROGRAM_COLUMNS} FROM station_schedule_events WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(db)
    .await
    .db_error("failed to find schedule event")
}

pub async fn insert_event(db: impl sqlx::PgExecutor<'_>, station_id: Uuid, event: &EventInput) -> Result<StationScheduleEvent, AppError> {
    let EventInput {
        program,
        recurrence,
        limits,
        ..
    } = event;
    sqlx::query_as(&format!(
        "INSERT INTO station_schedule_events
             (station_id, title, start_date, start_time, end_time, source_type, playlist_id, clock_id, start_mode, auto_dj_mode,
              auto_dj_avoid_repeat, auto_dj_min_gap, auto_dj_songs_ahead, recurrence_type, recurrence_interval, recurrence_days,
              recurrence_end_date, recurrence_count, holiday_rule, excluded_dates)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20)
         RETURNING {EVENT_COLUMNS}, {PROGRAM_COLUMNS}"
    ))
    .bind(station_id)
    .bind(&event.title)
    .bind(event.start_date)
    .bind(event.start_time)
    .bind(event.end_time)
    .bind(program.source_type)
    .bind(program.playlist_id)
    .bind(program.clock_id)
    .bind(program.start_mode)
    .bind(program.auto_dj_mode)
    .bind(program.auto_dj_avoid_repeat)
    .bind(program.auto_dj_min_gap)
    .bind(program.auto_dj_songs_ahead)
    .bind(&recurrence.recurrence_type)
    .bind(recurrence.recurrence_interval)
    .bind(&recurrence.recurrence_days)
    .bind(recurrence.recurrence_end_date)
    .bind(recurrence.recurrence_count)
    .bind(limits.holiday_rule)
    .bind(&limits.excluded_dates)
    .fetch_one(db)
    .await
    .db_error("failed to create schedule event")
}

pub async fn update_event(db: &PgPool, id: Uuid, event: &EventInput) -> Result<StationScheduleEvent, AppError> {
    let EventInput {
        program,
        recurrence,
        limits,
        ..
    } = event;
    sqlx::query_as(&format!(
        "UPDATE station_schedule_events
         SET title = $2, start_date = $3, start_time = $4, end_time = $5, source_type = $6, playlist_id = $7, clock_id = $8,
             start_mode = $9, auto_dj_mode = $10, auto_dj_avoid_repeat = $11, auto_dj_min_gap = $12, auto_dj_songs_ahead = $13,
             recurrence_type = $14, recurrence_interval = $15, recurrence_days = $16, recurrence_end_date = $17,
             recurrence_count = $18, holiday_rule = $19, excluded_dates = $20, updated_at = NOW()
         WHERE id = $1
         RETURNING {EVENT_COLUMNS}, {PROGRAM_COLUMNS}"
    ))
    .bind(id)
    .bind(&event.title)
    .bind(event.start_date)
    .bind(event.start_time)
    .bind(event.end_time)
    .bind(program.source_type)
    .bind(program.playlist_id)
    .bind(program.clock_id)
    .bind(program.start_mode)
    .bind(program.auto_dj_mode)
    .bind(program.auto_dj_avoid_repeat)
    .bind(program.auto_dj_min_gap)
    .bind(program.auto_dj_songs_ahead)
    .bind(&recurrence.recurrence_type)
    .bind(recurrence.recurrence_interval)
    .bind(&recurrence.recurrence_days)
    .bind(recurrence.recurrence_end_date)
    .bind(recurrence.recurrence_count)
    .bind(limits.holiday_rule)
    .bind(&limits.excluded_dates)
    .fetch_one(db)
    .await
    .db_error("failed to update schedule event")
}

pub async fn delete_event(db: &PgPool, id: Uuid) -> Result<u64, AppError> {
    let result = sqlx::query("DELETE FROM station_schedule_events WHERE id = $1")
        .bind(id)
        .execute(db)
        .await
        .db_error("failed to delete schedule event")?;
    Ok(result.rows_affected())
}

pub async fn find_auto_fill_config(db: impl sqlx::PgExecutor<'_>, station_id: Uuid) -> Result<Option<StationAutoFill>, AppError> {
    sqlx::query_as(
        "SELECT enabled, mode, source_type, source_playlist_id, clock_id, avoid_artist_repeat, min_song_gap, songs_ahead,
                song_separation_minutes, artist_separation_minutes, album_separation_minutes
         FROM station_auto_fill WHERE station_id = $1",
    )
    .bind(station_id)
    .fetch_optional(db)
    .await
    .db_error("failed to load AutoDJ settings")
}

pub async fn upsert_auto_fill_config(db: impl sqlx::PgExecutor<'_>, station_id: Uuid, config: &StationAutoFill) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO station_auto_fill (station_id, enabled, mode, source_type, source_playlist_id, clock_id, avoid_artist_repeat,
                                        min_song_gap, songs_ahead, song_separation_minutes, artist_separation_minutes,
                                        album_separation_minutes)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
         ON CONFLICT (station_id) DO UPDATE
         SET enabled = $2, mode = $3, source_type = $4, source_playlist_id = $5, clock_id = $6, avoid_artist_repeat = $7,
             min_song_gap = $8, songs_ahead = $9, song_separation_minutes = $10, artist_separation_minutes = $11,
             album_separation_minutes = $12",
    )
    .bind(station_id)
    .bind(config.enabled)
    .bind(config.mode)
    .bind(config.source_type)
    .bind(config.source_playlist_id)
    .bind(config.clock_id)
    .bind(config.avoid_artist_repeat)
    .bind(config.min_song_gap)
    .bind(config.songs_ahead)
    .bind(config.song_separation_minutes)
    .bind(config.artist_separation_minutes)
    .bind(config.album_separation_minutes)
    .execute(db)
    .await
    .db_error("failed to save AutoDJ settings")?;
    Ok(())
}

pub async fn find_auto_fill_playlists(db: &PgPool, station_id: Uuid) -> Result<Vec<StationAutoFillPlaylist>, AppError> {
    sqlx::query_as::<_, StationAutoFillPlaylist>(
        "SELECT safp.id, safp.station_id, safp.playlist_id, safp.weight FROM station_auto_fill_playlists safp WHERE safp.station_id = $1 ORDER BY safp.weight DESC",
    )
    .bind(station_id)
    .fetch_all(db)
    .await
    .db_error("failed to list weighted playlists")
}

pub async fn find_playlist_name(db: &PgPool, playlist_id: Uuid) -> Result<Option<String>, AppError> {
    let result: Option<String> = sqlx::query_scalar("SELECT name FROM playlists WHERE id = $1")
        .bind(playlist_id)
        .fetch_optional(db)
        .await
        .db_error("failed to get playlist name")?;
    Ok(result)
}

pub async fn find_playlist_name_string(db: &PgPool, playlist_id: Uuid) -> Result<String, AppError> {
    Ok(sqlx::query_scalar::<_, String>("SELECT name FROM playlists WHERE id = $1")
        .bind(playlist_id)
        .fetch_optional(db)
        .await
        .db_error("failed to find playlist name")?
        .unwrap_or_default())
}

pub async fn insert_auto_fill_playlist(
    db: impl sqlx::PgExecutor<'_>,
    station_id: Uuid,
    playlist_id: Uuid,
    weight: i32,
) -> Result<StationAutoFillPlaylist, AppError> {
    sqlx::query_as::<_, StationAutoFillPlaylist>(
        "INSERT INTO station_auto_fill_playlists (station_id, playlist_id, weight) VALUES ($1, $2, $3) ON CONFLICT (station_id, playlist_id) DO UPDATE SET weight = $3 RETURNING id, station_id, playlist_id, weight",
    )
    .bind(station_id)
    .bind(playlist_id)
    .bind(weight)
    .fetch_one(db)
    .await
    .db_error("failed to add weighted playlist")
}

pub async fn update_auto_fill_playlist_weight(db: &PgPool, id: Uuid, weight: i32) -> Result<Option<StationAutoFillPlaylist>, AppError> {
    sqlx::query_as::<_, StationAutoFillPlaylist>(
        "UPDATE station_auto_fill_playlists SET weight = $1 WHERE id = $2 RETURNING id, station_id, playlist_id, weight",
    )
    .bind(weight)
    .bind(id)
    .fetch_optional(db)
    .await
    .db_error("failed to change weighted playlist")
}

pub async fn delete_auto_fill_playlist(db: &PgPool, id: Uuid) -> Result<u64, AppError> {
    let result = sqlx::query("DELETE FROM station_auto_fill_playlists WHERE id = $1")
        .bind(id)
        .execute(db)
        .await
        .db_error("failed to remove weighted playlist")?;
    Ok(result.rows_affected())
}

/// The name of a clock of this station, `None` when there is no such clock.
pub async fn find_clock_name(db: &PgPool, station_id: Uuid, clock_id: Uuid) -> Result<Option<String>, AppError> {
    sqlx::query_scalar("SELECT name FROM station_clocks WHERE id = $1 AND station_id = $2")
        .bind(clock_id)
        .bind(station_id)
        .fetch_optional(db)
        .await
        .db_error("failed to find clock")
}

const CLOCK_COLUMNS: &str = "id, station_id, name, created_at, updated_at";

pub async fn list_clocks(db: &PgPool, station_id: Uuid) -> Result<Vec<Clock>, AppError> {
    let rows: Vec<ClockRow> = sqlx::query_as(&format!(
        "SELECT {CLOCK_COLUMNS} FROM station_clocks WHERE station_id = $1 ORDER BY name"
    ))
    .bind(station_id)
    .fetch_all(db)
    .await
    .db_error("failed to list clocks")?;
    let ids: Vec<Uuid> = rows.iter().map(|clock| clock.id).collect();
    let mut items: HashMap<Uuid, Vec<ClockItem>> = HashMap::new();
    for item in find_clock_items(db, &ids).await? {
        items.entry(item.clock_id).or_default().push(item);
    }
    Ok(rows
        .into_iter()
        .map(|clock| Clock {
            items: items.remove(&clock.id).unwrap_or_default(),
            clock,
        })
        .collect())
}

/// The items of the clocks, each in playing order.
pub async fn find_clock_items(db: impl sqlx::PgExecutor<'_>, clock_ids: &[Uuid]) -> Result<Vec<ClockItem>, AppError> {
    sqlx::query_as(
        "SELECT i.id, i.clock_id, i.source_type, i.playlist_id, p.name AS playlist_name, i.jingle_set_id, js.name AS jingle_set_name,
                i.count, i.mode
         FROM station_clock_items i
         LEFT JOIN playlists p ON p.id = i.playlist_id
         LEFT JOIN station_jingle_sets js ON js.id = i.jingle_set_id
         WHERE i.clock_id = ANY($1)
         ORDER BY i.clock_id, i.position",
    )
    .bind(clock_ids)
    .fetch_all(db)
    .await
    .db_error("failed to load clock items")
}

/// Creates a clock without items. `None` when the name is taken.
pub async fn insert_clock(conn: &mut PgConnection, station_id: Uuid, name: &str) -> Result<Option<ClockRow>, AppError> {
    sqlx::query_as(&format!(
        "INSERT INTO station_clocks (station_id, name) VALUES ($1, $2) ON CONFLICT DO NOTHING RETURNING {CLOCK_COLUMNS}"
    ))
    .bind(station_id)
    .bind(name)
    .fetch_optional(conn)
    .await
    .db_error("failed to create clock")
}

/// Locks the clock of this station against changes and new uses.
pub async fn lock_clock(conn: &mut PgConnection, station_id: Uuid, clock_id: Uuid) -> Result<bool, AppError> {
    let found: Option<Uuid> = sqlx::query_scalar("SELECT id FROM station_clocks WHERE id = $1 AND station_id = $2 FOR UPDATE")
        .bind(clock_id)
        .bind(station_id)
        .fetch_optional(conn)
        .await
        .db_error("failed to find clock")?;
    Ok(found.is_some())
}

/// `None` when another clock of the station has the name.
pub async fn rename_clock(conn: &mut PgConnection, clock_id: Uuid, name: &str) -> Result<Option<ClockRow>, AppError> {
    sqlx::query_as(&format!(
        "UPDATE station_clocks c SET name = $2, updated_at = NOW()
         WHERE id = $1 AND NOT EXISTS (
             SELECT 1 FROM station_clocks other WHERE other.station_id = c.station_id AND other.name = $2 AND other.id <> $1)
         RETURNING {CLOCK_COLUMNS}"
    ))
    .bind(clock_id)
    .bind(name)
    .fetch_optional(conn)
    .await
    .db_error("failed to update clock")
}

pub async fn replace_clock_items(conn: &mut PgConnection, clock_id: Uuid, items: &[SaveClockItem]) -> Result<Vec<ClockItem>, AppError> {
    sqlx::query("DELETE FROM station_clock_items WHERE clock_id = $1")
        .bind(clock_id)
        .execute(&mut *conn)
        .await
        .db_error("failed to clear clock items")?;
    for (position, item) in items.iter().enumerate() {
        sqlx::query(
            "INSERT INTO station_clock_items (clock_id, position, source_type, playlist_id, jingle_set_id, count, mode)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(clock_id)
        .bind(position as i32)
        .bind(item.source_type)
        .bind(item.playlist_id)
        .bind(item.jingle_set_id)
        .bind(item.count)
        .bind(item.mode)
        .execute(&mut *conn)
        .await
        .db_error("failed to add clock item")?;
    }
    find_clock_items(conn, &[clock_id]).await
}

/// Whether every playlist exists and every jingle set belongs to the station.
pub async fn clock_references_exist(
    conn: &mut PgConnection,
    station_id: Uuid,
    playlist_ids: &[Uuid],
    jingle_set_ids: &[Uuid],
) -> Result<bool, AppError> {
    sqlx::query_scalar(
        "SELECT NOT EXISTS (SELECT 1 FROM unnest($2::uuid[]) AS wanted(id) WHERE NOT EXISTS (SELECT 1 FROM playlists p WHERE p.id = wanted.id))
            AND NOT EXISTS (SELECT 1 FROM unnest($3::uuid[]) AS wanted(id)
                            WHERE NOT EXISTS (SELECT 1 FROM station_jingle_sets js
                                              WHERE js.id = wanted.id AND js.station_id = $1 AND js.campaign_id IS NULL))",
    )
    .bind(station_id)
    .bind(playlist_ids)
    .bind(jingle_set_ids)
    .fetch_one(conn)
    .await
    .db_error("failed to check clock items")
}

pub async fn clock_in_use(conn: &mut PgConnection, clock_id: Uuid) -> Result<bool, AppError> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM station_auto_fill WHERE clock_id = $1)
             OR EXISTS (SELECT 1 FROM station_schedules WHERE clock_id = $1)
             OR EXISTS (SELECT 1 FROM station_schedule_events WHERE clock_id = $1)",
    )
    .bind(clock_id)
    .fetch_one(conn)
    .await
    .db_error("failed to check clock usage")
}

pub async fn delete_clock(conn: &mut PgConnection, clock_id: Uuid) -> Result<(), AppError> {
    sqlx::query("DELETE FROM station_clocks WHERE id = $1")
        .bind(clock_id)
        .execute(conn)
        .await
        .db_error("failed to delete clock")?;
    Ok(())
}

const ROTATION_COLUMNS: &str =
    "r.id, r.station_id, r.playlist_id, (SELECT p.name FROM playlists p WHERE p.id = r.playlist_id) AS playlist_name, \
     r.name, r.enabled, r.position, r.pace, r.every, r.minute_of_hour, r.mode, r.days, r.window_start, r.window_end, r.songs_counter, \
     r.last_fired_at, r.created_at, r.updated_at";

pub async fn list_rotations(db: impl sqlx::PgExecutor<'_>, station_id: Uuid) -> Result<Vec<Rotation>, AppError> {
    sqlx::query_as(&format!(
        "SELECT {ROTATION_COLUMNS} FROM station_rotations r WHERE r.station_id = $1 ORDER BY r.position, r.created_at"
    ))
    .bind(station_id)
    .fetch_all(db)
    .await
    .db_error("failed to list rotations")
}

pub async fn insert_rotation(db: impl sqlx::PgExecutor<'_>, station_id: Uuid, request: &SaveRotationRequest) -> Result<Rotation, AppError> {
    sqlx::query_as(&format!(
        "INSERT INTO station_rotations AS r (station_id, playlist_id, name, enabled, position, pace, every, minute_of_hour, mode, days,
                                             window_start, window_end)
         VALUES ($1, $2, $3, $4, (SELECT COALESCE(MAX(position), -1) + 1 FROM station_rotations WHERE station_id = $1),
                 $5, $6, $7, $8, $9, $10, $11)
         RETURNING {ROTATION_COLUMNS}"
    ))
    .bind(station_id)
    .bind(request.playlist_id)
    .bind(&request.name)
    .bind(request.enabled)
    .bind(request.pace)
    .bind(request.every)
    .bind(request.minute_of_hour)
    .bind(request.mode)
    .bind(&request.days)
    .bind(request.window_start)
    .bind(request.window_end)
    .fetch_one(db)
    .await
    .db_error("failed to create rotation")
}

pub async fn update_rotation(
    db: &PgPool,
    station_id: Uuid,
    rotation_id: Uuid,
    request: &SaveRotationRequest,
) -> Result<Option<Rotation>, AppError> {
    sqlx::query_as(&format!(
        "UPDATE station_rotations r
         SET playlist_id = $3, name = $4, enabled = $5, pace = $6, every = $7, minute_of_hour = $8, mode = $9, days = $10,
             window_start = $11, window_end = $12, updated_at = NOW()
         WHERE r.id = $1 AND r.station_id = $2
         RETURNING {ROTATION_COLUMNS}"
    ))
    .bind(rotation_id)
    .bind(station_id)
    .bind(request.playlist_id)
    .bind(&request.name)
    .bind(request.enabled)
    .bind(request.pace)
    .bind(request.every)
    .bind(request.minute_of_hour)
    .bind(request.mode)
    .bind(&request.days)
    .bind(request.window_start)
    .bind(request.window_end)
    .fetch_optional(db)
    .await
    .db_error("failed to update rotation")
}

pub async fn delete_rotation(db: &PgPool, station_id: Uuid, rotation_id: Uuid) -> Result<bool, AppError> {
    let result = sqlx::query("DELETE FROM station_rotations WHERE id = $1 AND station_id = $2")
        .bind(rotation_id)
        .bind(station_id)
        .execute(db)
        .await
        .db_error("failed to delete rotation")?;
    Ok(result.rows_affected() > 0)
}

pub async fn reorder_rotations(conn: &mut PgConnection, rotation_ids: &[Uuid]) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE station_rotations r SET position = item.ord::int - 1, updated_at = NOW()
         FROM unnest($1::uuid[]) WITH ORDINALITY AS item(id, ord) WHERE r.id = item.id",
    )
    .bind(rotation_ids)
    .execute(conn)
    .await
    .db_error("failed to reorder rotations")?;
    Ok(())
}
