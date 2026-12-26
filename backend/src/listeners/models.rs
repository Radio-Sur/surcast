use std::collections::BTreeMap;

use chrono::{DateTime, Datelike, TimeZone, Timelike, Utc};
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::errors::{AppError, DbResult};

/// Listeners of one station at one moment.
#[derive(Debug, Clone, Copy)]
pub struct Sample {
    pub station_id: Uuid,
    /// Concurrent connections.
    pub listeners: i32,
    /// Different listeners among them, if known.
    pub unique: Option<i32>,
}

/// One stored listener sample for a station.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ListenerSample {
    pub listeners: i32,
    pub unique_listeners: Option<i32>,
    pub recorded_at: DateTime<Utc>,
}

/// A single point on a downsampled history chart.
#[derive(Debug, Clone, PartialEq, Serialize, sqlx::FromRow)]
pub struct HistoryPoint {
    pub time: DateTime<Utc>,
    pub listeners: i64,
    /// `None` for samples from before listeners were told apart.
    pub unique: Option<i64>,
}

/// Average listeners for one hour of the day, server time.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HourStat {
    pub hour: u32,
    pub avg_listeners: f64,
}

/// Average listeners for one day of the week (ISO 1=Mon..7=Sun), server time.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WeekdayStat {
    pub weekday: u32,
    pub avg_listeners: f64,
}

/// Inserts a batch of samples sharing a single timestamp. A second sample of
/// a station for the same moment is ignored.
pub async fn insert_samples(db: &PgPool, samples: &[Sample], recorded_at: DateTime<Utc>) -> Result<(), AppError> {
    // The join drops stations deleted since they were counted.
    sqlx::query(
        "INSERT INTO listener_stats (station_id, listeners, unique_listeners, recorded_at) \
         SELECT s.id, c.listeners, c.unique_listeners, $4 \
         FROM UNNEST($1::uuid[], $2::int[], $3::int[]) AS c(station_id, listeners, unique_listeners) \
         JOIN stations s ON s.id = c.station_id \
         ON CONFLICT (station_id, recorded_at) DO NOTHING",
    )
    .bind(samples.iter().map(|sample| sample.station_id).collect::<Vec<_>>())
    .bind(samples.iter().map(|sample| sample.listeners).collect::<Vec<_>>())
    .bind(samples.iter().map(|sample| sample.unique).collect::<Vec<_>>())
    .bind(recorded_at)
    .execute(db)
    .await
    .db_error("failed to insert listener samples")?;
    Ok(())
}

/// Latest raw sample for a station.
pub async fn latest_for_station(db: &PgPool, station_id: Uuid) -> Result<Option<ListenerSample>, AppError> {
    sqlx::query_as::<_, ListenerSample>(
        "SELECT listeners, unique_listeners, recorded_at FROM listener_stats \
         WHERE station_id = $1 ORDER BY recorded_at DESC LIMIT 1",
    )
    .bind(station_id)
    .fetch_optional(db)
    .await
    .db_error("failed to fetch latest listener sample")
}

/// Downsampled history for a single station. The `bucket_seconds` step
/// is aligned to Unix epoch boundaries via `to_timestamp(... * step)`.
pub async fn history_for_station(
    db: &PgPool,
    station_id: Uuid,
    since_days: i64,
    bucket_seconds: i64,
) -> Result<Vec<HistoryPoint>, AppError> {
    sqlx::query_as::<_, HistoryPoint>(
        "SELECT \
           to_timestamp(floor(extract(epoch FROM recorded_at) / $3) * $3)::timestamptz AS time, \
           ROUND(AVG(listeners))::bigint AS listeners, \
           ROUND(AVG(unique_listeners))::bigint AS \"unique\" \
         FROM listener_stats \
         WHERE station_id = $1 AND recorded_at >= NOW() - $2 * INTERVAL '1 day' \
         GROUP BY 1 ORDER BY 1",
    )
    .bind(station_id)
    .bind(since_days)
    .bind(bucket_seconds)
    .fetch_all(db)
    .await
    .db_error("failed to fetch listener history")
}

/// Listeners of several stations together during a quarter of an hour, as
/// sums over the moments sampled in it. Averages over any longer period
/// follow from these; quarters fit the offset of every time zone.
#[derive(Debug, Clone, Default, sqlx::FromRow)]
pub struct Totals {
    pub time: DateTime<Utc>,
    pub listeners: i64,
    pub moments: i64,
    pub unique_listeners: i64,
    /// Moments at which every station knew its different listeners.
    pub unique_moments: i64,
}

/// The stations are summed per moment before anything is averaged: averaging
/// the raw rows would divide the audience by the number of stations.
pub async fn totals(db: &PgPool, stations: &[Uuid], since_days: i64) -> Result<Vec<Totals>, AppError> {
    sqlx::query_as::<_, Totals>(
        "SELECT to_timestamp(floor(extract(epoch FROM recorded_at) / 900) * 900)::timestamptz AS time, \
                SUM(listeners)::bigint AS listeners, COUNT(*) AS moments, \
                COALESCE(SUM(unique_listeners), 0)::bigint AS unique_listeners, COUNT(unique_listeners) AS unique_moments \
         FROM (SELECT recorded_at, SUM(listeners) AS listeners, \
                      CASE WHEN COUNT(*) = COUNT(unique_listeners) THEN SUM(unique_listeners) END AS unique_listeners \
               FROM listener_stats \
               WHERE station_id = ANY($1) AND recorded_at >= NOW() - $2 * INTERVAL '1 day' \
               GROUP BY recorded_at) moment \
         GROUP BY 1 ORDER BY 1",
    )
    .bind(stations)
    .bind(since_days)
    .fetch_all(db)
    .await
    .db_error("failed to aggregate listener stats")
}

fn grouped<K: Ord>(totals: &[Totals], key: impl Fn(&Totals) -> K) -> BTreeMap<K, Totals> {
    let mut groups: BTreeMap<K, Totals> = BTreeMap::new();
    for part in totals {
        let group = groups.entry(key(part)).or_default();
        group.listeners += part.listeners;
        group.moments += part.moments;
        group.unique_listeners += part.unique_listeners;
        group.unique_moments += part.unique_moments;
    }
    groups
}

fn average(sum: i64, moments: i64) -> f64 {
    sum as f64 / moments as f64
}

/// Average total listeners per hour of the day in `zone`.
pub fn by_hour(totals: &[Totals], zone: &impl TimeZone) -> Vec<HourStat> {
    grouped(totals, |part| part.time.with_timezone(zone).hour())
        .into_iter()
        .map(|(hour, group)| HourStat {
            hour,
            avg_listeners: average(group.listeners, group.moments),
        })
        .collect()
}

/// Average total listeners per day of the week in `zone`.
pub fn by_weekday(totals: &[Totals], zone: &impl TimeZone) -> Vec<WeekdayStat> {
    grouped(totals, |part| part.time.with_timezone(zone).weekday().number_from_monday())
        .into_iter()
        .map(|(weekday, group)| WeekdayStat {
            weekday,
            avg_listeners: average(group.listeners, group.moments),
        })
        .collect()
}

/// Average total listeners per bucket, aligned to Unix epoch boundaries.
/// `bucket_seconds` is a multiple of 900.
pub fn series(totals: &[Totals], bucket_seconds: i64) -> Vec<HistoryPoint> {
    grouped(totals, |part| {
        part.time - chrono::TimeDelta::seconds(part.time.timestamp().rem_euclid(bucket_seconds))
    })
    .into_iter()
    .map(|(time, group)| HistoryPoint {
        time,
        listeners: average(group.listeners, group.moments).round() as i64,
        unique: (group.unique_moments > 0).then(|| average(group.unique_listeners, group.unique_moments).round() as i64),
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, TimeDelta};

    async fn stations(db: &PgPool) -> Vec<Uuid> {
        let user: Uuid = sqlx::query_scalar("INSERT INTO users (username, password_hash) VALUES ('agg-test', 'x') RETURNING id")
            .fetch_one(db)
            .await
            .expect("user insert");
        let mut stations = Vec::new();
        for name in ["agg-a", "agg-b", "agg-hidden"] {
            let id = sqlx::query_scalar("INSERT INTO stations (name, created_by) VALUES ($1, $2) RETURNING id")
                .bind(name)
                .bind(user)
                .fetch_one(db)
                .await
                .expect("station insert");
            stations.push(id);
        }
        stations
    }

    fn sample(station_id: Uuid, listeners: i32, unique: Option<i32>) -> Sample {
        Sample {
            station_id,
            listeners,
            unique,
        }
    }

    /// 10 and 30 connections on two stations are an audience of 40 at every
    /// moment: neither the 20 of an average row nor a sum over the samples.
    #[tokio::test]
    async fn averages_are_taken_over_the_sum_of_the_stations() {
        crate::test_db::run_with_test_db(async |db| {
            let ids = stations(&db.pool).await;
            let now = Utc::now();
            for i in 0..120 {
                let samples = [
                    sample(ids[0], 10, Some(8)),
                    sample(ids[1], 30, Some(20)),
                    sample(ids[2], 500, Some(500)),
                ];
                insert_samples(&db.pool, &samples, now - TimeDelta::seconds(i * 30)).await.unwrap();
            }
            // The same moment again, and a station deleted in the meantime.
            let again = [sample(ids[0], 99, None), sample(Uuid::new_v4(), 7, None)];
            insert_samples(&db.pool, &again, now).await.unwrap();

            let totals = totals(&db.pool, &ids[..2], 1).await.unwrap();
            assert_eq!(totals.iter().map(|part| part.moments).sum::<i64>(), 120);
            assert!(by_hour(&totals, &Utc).iter().all(|hour| hour.avg_listeners == 40.0));
            assert!(by_weekday(&totals, &Utc).iter().all(|day| day.avg_listeners == 40.0));
            let series = series(&totals, 3_600);
            assert!((1..=2).contains(&series.len()));
            assert!(series.iter().all(|point| point.listeners == 40 && point.unique == Some(28)));
        })
        .await;
    }

    #[tokio::test]
    async fn old_samples_have_no_unique_listeners() {
        crate::test_db::run_with_test_db(async |db| {
            let ids = stations(&db.pool).await;
            let now = Utc::now();
            for (hours, unique) in [(1, Some(3)), (5, None)] {
                insert_samples(&db.pool, &[sample(ids[0], 4, unique)], now - TimeDelta::hours(hours))
                    .await
                    .unwrap();
            }
            let points = history_for_station(&db.pool, ids[0], 1, 3_600).await.unwrap();
            assert_eq!(
                points.iter().map(|point| (point.listeners, point.unique)).collect::<Vec<_>>(),
                [(4, None), (4, Some(3))]
            );
            let totals = totals(&db.pool, &ids, 1).await.unwrap();
            assert_eq!(
                series(&totals, 3_600).iter().map(|point| point.unique).collect::<Vec<_>>(),
                [None, Some(3)]
            );
        })
        .await;
    }

    #[test]
    fn hours_and_days_follow_the_time_zone() {
        // Sunday 22:30 and 22:45 UTC are Monday 04:15 and 04:30 in Nepal.
        let part = |minute, listeners, moments| Totals {
            time: Utc.with_ymd_and_hms(2026, 3, 1, 22, minute, 0).unwrap(),
            listeners,
            moments,
            ..Totals::default()
        };
        let totals = [part(30, 60, 30), part(45, 40, 10)];
        let nepal = FixedOffset::east_opt(5 * 3_600 + 45 * 60).unwrap();
        assert_eq!(
            by_hour(&totals, &nepal),
            [HourStat {
                hour: 4,
                avg_listeners: 2.5
            }]
        );
        assert_eq!(
            by_weekday(&totals, &nepal),
            [WeekdayStat {
                weekday: 1,
                avg_listeners: 2.5
            }]
        );
        assert_eq!(by_weekday(&totals, &Utc)[0].weekday, 7);
    }
}
