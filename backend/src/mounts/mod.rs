//! Mount points of a station: one program in several formats and bitrates.

pub mod handlers;
pub mod models;
pub mod repository;

use std::sync::Arc;

use sqlx::PgPool;
use uuid::Uuid;

use crate::api::StreamersMap;
use crate::broadcast::output::MountOutput;
use crate::errors::{AppError, DbResult};
use crate::streamer::StationStreamer;

/// What a running station has to broadcast: its enabled mounts with the
/// current Icecast settings.
pub(crate) async fn outputs_for(db: &PgPool, station_id: Uuid) -> Result<Vec<MountOutput>, AppError> {
    let (station_name, description): (String, String) = sqlx::query_as("SELECT name, description FROM stations WHERE id = $1")
        .bind(station_id)
        .fetch_optional(db)
        .await
        .db_error("failed to read the station of the mounts")?
        .ok_or_else(|| AppError::not_found("Station not found".into()))?;
    let icecast = crate::icecast::models::get_connection_config(db).await?;
    let mounts = repository::find_by_station(db, station_id).await?;
    Ok(mounts
        .into_iter()
        .filter(|mount| mount.enabled)
        .map(|mount| MountOutput {
            mount_id: mount.id,
            endpoint: icecast.endpoint.clone(),
            accept_any_certificate: icecast.accept_any_certificate,
            source_password: icecast.source_password.clone(),
            spec: mount.encoder(),
            path: mount.path,
            station_name: station_name.clone(),
            description: description.clone(),
            is_public: mount.is_public,
        })
        .collect())
}

/// Hands the saved mounts to the station's streamer, if it has one. Mounts
/// that did not change keep their connection.
///
/// The caller holds the station's lifecycle lock. Otherwise a streamer
/// starting at the same time could miss the change, and of two changes the
/// older one could be applied last.
pub(crate) async fn sync_outputs(db: &PgPool, streamers: &StreamersMap, station_id: Uuid) -> Result<(), AppError> {
    if let Some(streamer) = running_streamer(streamers, station_id) {
        streamer.configure_outputs(outputs_for(db, station_id).await?);
    }
    Ok(())
}

fn running_streamer(streamers: &StreamersMap, station_id: Uuid) -> Option<Arc<StationStreamer>> {
    let streamers = streamers.lock().unwrap_or_else(|error| error.into_inner());
    streamers.get(&station_id).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broadcast::format::AudioFormat;

    #[tokio::test]
    async fn outputs_are_the_enabled_mounts_with_the_current_server() {
        crate::test_db::run_with_test_db(async |db| {
            let station: Uuid = sqlx::query_scalar(
                "WITH owner AS (INSERT INTO users (username, password_hash, role) VALUES ('owner', 'x', 'admin') RETURNING id)
                 INSERT INTO stations (name, description, created_by) SELECT 'Rock FM', 'Loud', id FROM owner RETURNING id",
            )
            .fetch_one(&db.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO station_mounts (station_id, path, format, bitrate_kbps, sample_rate, channels, enabled, is_default, is_public, position)
                 VALUES ($1, '/hi.ogg', 'opus', 96, 48000, 1, true, false, true, 1),
                        ($1, '/off.mp3', 'mp3', 128, 44100, 2, false, false, false, 2),
                        ($1, '/main.mp3', 'mp3', 192, 44100, 2, true, true, false, 0)",
            )
            .bind(station)
            .execute(&db.pool)
            .await
            .unwrap();
            sqlx::query("UPDATE icecast_settings SET port = 8123, source_password = 'managed-pw'")
                .execute(&db.pool)
                .await
                .unwrap();

            let outputs = outputs_for(&db.pool, station).await.unwrap();
            assert_eq!(outputs.iter().map(|output| output.path.as_str()).collect::<Vec<_>>(), ["/main.mp3", "/hi.ogg"]);
            let opus = &outputs[1];
            assert_eq!((opus.endpoint.as_str(), opus.source_password.as_str()), ("127.0.0.1:8123", "managed-pw"));
            assert_eq!((opus.station_name.as_str(), opus.description.as_str()), ("Rock FM", "Loud"));
            assert_eq!((opus.spec.format, opus.spec.bitrate_kbps, opus.spec.channels), (AudioFormat::Opus, 96, 1));
            assert!(opus.is_public);

            sqlx::query("UPDATE icecast_settings SET mode = 'external', external_url = 'radio.example:9000', external_source_pw = 'external-pw'")
                .execute(&db.pool)
                .await
                .unwrap();
            let outputs = outputs_for(&db.pool, station).await.unwrap();
            assert_eq!(outputs[0].endpoint, "radio.example:9000");
            assert_eq!(outputs[0].source_password, "external-pw");
        })
        .await;
    }
}
