//! The jingle deck: buttons that play a jingle at once over whatever is on
//! air, a DJ included. Such a jingle is never part of the queue.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use super::repository::jingle_not_found;
use crate::api::AppState;
use crate::blocks::models::PlaySettings;
use crate::broadcast::clip::ClipSource;
use crate::errors::{AppError, DbResult};
use crate::scheduling::validity::{air_date, valid_on};
use crate::stations::handlers::stream::find_streamer;
use crate::streamer::pipeline::LoudnessConfig;
use crate::streamer::StationStreamer;

#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct DeckSet {
    pub id: Uuid,
    pub name: String,
    /// By position.
    pub jingles: Vec<DeckJingle>,
}

#[derive(Debug, PartialEq, Serialize, sqlx::FromRow)]
pub(crate) struct DeckJingle {
    pub id: Uuid,
    pub name: String,
    pub duration_ms: i32,
}

#[derive(Debug, Deserialize)]
pub(crate) struct PlayJingle {
    pub jingle_id: Uuid,
    /// Whether everything else is turned down meanwhile, which is the default.
    pub duck: Option<bool>,
    /// By how much.
    pub duck_db: Option<f32>,
}

/// The jingles that [`play`] accepts, by set. Leaves out sets without any.
pub(crate) async fn list(db: &PgPool, station_id: Uuid) -> Result<Vec<DeckSet>, AppError> {
    #[derive(sqlx::FromRow)]
    struct Row {
        set_id: Uuid,
        set_name: String,
        #[sqlx(flatten)]
        jingle: DeckJingle,
    }
    let rows: Vec<Row> = sqlx::query_as(&format!(
        "SELECT s.id AS set_id, s.name AS set_name, j.id, j.name, j.duration_ms
         FROM station_jingles j JOIN station_jingle_sets s ON s.id = j.set_id
         WHERE s.station_id = $1 AND s.campaign_id IS NULL AND j.enabled AND {}
         ORDER BY LOWER(s.name), s.id, j.position, j.created_at, j.id",
        valid_on("j", "$2")
    ))
    .bind(station_id)
    .bind(air_date(Utc::now()))
    .fetch_all(db)
    .await
    .db_error("failed to list the jingles of the deck")?;
    let mut sets: Vec<DeckSet> = Vec::new();
    for row in rows {
        match sets.last_mut().filter(|set| set.id == row.set_id) {
            Some(set) => set.jingles.push(row.jingle),
            None => sets.push(DeckSet {
                id: row.set_id,
                name: row.set_name,
                jingles: vec![row.jingle],
            }),
        }
    }
    Ok(sets)
}

/// Starts a jingle. It replaces the one started before.
pub(crate) async fn play(state: &AppState, station_id: Uuid, request: PlayJingle) -> Result<(), AppError> {
    let standard = PlaySettings::default();
    let settings = PlaySettings {
        duck: request.duck.unwrap_or(standard.duck),
        duck_db: request.duck_db.unwrap_or(standard.duck_db),
        ..standard
    };
    settings.check().map_err(AppError::bad_request)?;
    let (title, source, keep) = find(&state.db, station_id, request.jingle_id).await?;
    // Otherwise the decoder would fail later, when nobody is told.
    let is_file = tokio::fs::metadata(&source.path).await.is_ok_and(|file| file.is_file());
    if !is_file {
        tracing::warn!(path = %source.path.display(), "the file of a jingle is missing");
        return Err(jingle_not_found());
    }
    running(state, station_id)?
        .play_on_deck(title, source, settings.duck_gain(), keep)
        .map_err(|error| AppError::internal(format!("cannot start to decode a jingle: {error}")))
}

/// Fades out the jingle of [`play`]. Nothing happens when it is over already.
pub(crate) async fn stop(state: &AppState, station_id: Uuid) -> Result<(), AppError> {
    running(state, station_id)?.stop_deck();
    Ok(())
}

fn running(state: &AppState, station_id: Uuid) -> Result<Arc<StationStreamer>, AppError> {
    find_streamer(&state.streamers, station_id)
        .ok_or_else(|| AppError::conflict("The station is not started".into()).with_code("STREAM_NOT_PLAYING"))
}

/// The name of a jingle, what to play of its file, as loud as everything else
/// on the station, and whether it stays in recordings without jingles.
async fn find(db: &PgPool, station_id: Uuid, jingle_id: Uuid) -> Result<(String, ClipSource, bool), AppError> {
    #[derive(sqlx::FromRow)]
    struct Row {
        name: String,
        file_path: String,
        cue_in: f64,
        ends_at: f64,
        loudness: Option<f32>,
        true_peak_db: Option<f32>,
        loudness_enabled: bool,
        loudness_target: f32,
        keep_in_recordings: bool,
    }
    let row: Row = sqlx::query_as(&format!(
        "SELECT j.name, j.file_path, j.cue_in, COALESCE(NULLIF(j.cue_out, 0), j.duration_ms / 1000.0::float8) AS ends_at,
                j.loudness, j.true_peak_db, st.loudness_enabled, st.loudness_target, s.keep_in_recordings
         FROM station_jingles j JOIN station_jingle_sets s ON s.id = j.set_id JOIN stations st ON st.id = s.station_id
         WHERE j.id = $1 AND s.station_id = $2 AND s.campaign_id IS NULL AND j.enabled AND {}",
        valid_on("j", "$3")
    ))
    .bind(jingle_id)
    .bind(station_id)
    .bind(air_date(Utc::now()))
    .fetch_optional(db)
    .await
    .db_error("failed to find a jingle of the deck")?
    .ok_or_else(jingle_not_found)?;
    let loudness = LoudnessConfig {
        enabled: row.loudness_enabled,
        target: row.loudness_target,
    };
    let source = ClipSource {
        path: row.file_path.into(),
        start: Duration::from_secs_f64(row.cue_in.max(0.0)),
        length: Duration::from_secs_f64((row.ends_at - row.cue_in).max(0.0)),
        gain: loudness.gain(row.loudness, row.true_peak_db).factor,
    };
    Ok((row.name, source, row.keep_in_recordings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_db::run_with_test_db;

    async fn station(db: &PgPool) -> Uuid {
        sqlx::query_scalar(
            "WITH u AS (INSERT INTO users (username, password_hash) VALUES ('deck', 'x') RETURNING id) \
             INSERT INTO stations (name, created_by, loudness_target) SELECT 'Deck', id, -16 FROM u RETURNING id",
        )
        .fetch_one(db)
        .await
        .unwrap()
    }

    async fn set(db: &PgPool, station: Uuid, name: &str) -> Uuid {
        sqlx::query_scalar("INSERT INTO station_jingle_sets (station_id, name) VALUES ($1, $2) RETURNING id")
            .bind(station)
            .bind(name)
            .fetch_one(db)
            .await
            .unwrap()
    }

    async fn jingle(db: &PgPool, set: Uuid, name: &str, position: i32, enabled: bool) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO station_jingles (set_id, name, position, enabled, file_path, duration_ms, loudness, true_peak_db) \
             VALUES ($1, $2, $3, $4, '/jingles/' || $2, 4200, -22, -10) RETURNING id",
        )
        .bind(set)
        .bind(name)
        .bind(position)
        .bind(enabled)
        .fetch_one(db)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn the_deck_lists_what_can_be_played_by_set() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let station = station(db).await;
            let news = set(db, station, "News").await;
            let idents = set(db, station, "idents").await;
            let silent = set(db, station, "Silent").await;
            let second = jingle(db, idents, "Second", 1, true).await;
            let first = jingle(db, idents, "First", 0, true).await;
            let disabled = jingle(db, idents, "Off", 2, false).await;
            let opener = jingle(db, news, "Opener", 0, true).await;
            jingle(db, silent, "Off", 0, false).await;
            let expired = jingle(db, idents, "Expired", 3, true).await;
            sqlx::query("UPDATE station_jingles SET valid_until = '2020-01-01' WHERE id = $1")
                .bind(expired)
                .execute(db)
                .await
                .unwrap();
            // The spots of a campaign are no jingles.
            let campaign = set(db, station, "Advert").await;
            let spot = jingle(db, campaign, "Spot", 0, true).await;
            sqlx::query(
                "WITH c AS (INSERT INTO station_campaigns (station_id, name, advertiser, starts_on, ends_on, plays_per_day) \
                            VALUES ($1, 'Advert', 'Shop', '2020-01-01', '2099-01-01', 5) RETURNING id) \
                 UPDATE station_jingle_sets SET campaign_id = c.id FROM c WHERE station_jingle_sets.id = $2",
            )
            .bind(station)
            .bind(campaign)
            .execute(db)
            .await
            .unwrap();

            let entry = |id, name: &str| DeckJingle {
                id,
                name: name.into(),
                duration_ms: 4_200,
            };
            assert_eq!(
                list(db, station).await.unwrap(),
                [
                    DeckSet {
                        id: idents,
                        name: "idents".into(),
                        jingles: vec![entry(first, "First"), entry(second, "Second")],
                    },
                    DeckSet {
                        id: news,
                        name: "News".into(),
                        jingles: vec![entry(opener, "Opener")],
                    },
                ]
            );
            assert_eq!(list(db, Uuid::new_v4()).await.unwrap(), []);

            for (station, jingle) in [(station, disabled), (station, expired), (station, spot), (Uuid::new_v4(), first)] {
                assert_eq!(find(db, station, jingle).await.unwrap_err().code(), "NOT_FOUND");
            }
        })
        .await;
    }

    #[tokio::test]
    async fn a_jingle_is_cut_and_leveled_like_in_the_queue() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let station = station(db).await;
            let set = set(db, station, "Idents").await;
            let id = jingle(db, set, "Morning", 0, true).await;
            let (title, source, keep) = find(db, station, id).await.unwrap();
            assert_eq!((title.as_str(), source.path.to_str()), ("Morning", Some("/jingles/Morning")));
            assert_eq!((source.start, source.length), (Duration::ZERO, Duration::from_millis(4_200)));
            // 6 dB, from -22 to -16 LUFS.
            assert!((source.gain - 1.995).abs() < 0.001, "{}", source.gain);
            assert!(!keep);

            sqlx::query("UPDATE station_jingles SET cue_in = 0.5, cue_out = 3")
                .execute(db)
                .await
                .unwrap();
            sqlx::query("UPDATE stations SET loudness_enabled = false")
                .execute(db)
                .await
                .unwrap();
            sqlx::query("UPDATE station_jingle_sets SET keep_in_recordings = true")
                .execute(db)
                .await
                .unwrap();
            let (_, source, keep) = find(db, station, id).await.unwrap();
            assert_eq!(
                (source.start, source.length),
                (Duration::from_millis(500), Duration::from_millis(2_500))
            );
            assert_eq!(source.gain, 1.0);
            assert!(keep, "the mark of its set counts");
        })
        .await;
    }
}
