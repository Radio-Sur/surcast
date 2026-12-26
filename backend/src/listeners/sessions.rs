//! Who is connected to which mount, and the history of these connections.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, TimeDelta, Utc};
use jsonwebtoken::{Algorithm, EncodingKey};
use sqlx::PgPool;
use uuid::Uuid;

use super::xml::Client;
use crate::errors::{AppError, DbResult};

/// Connections are kept that long while Icecast does not answer.
const OUTAGE_GRACE: TimeDelta = TimeDelta::minutes(1);
/// Icecast reports connection times in whole seconds; two readings of the
/// same connection differ by less than this.
const START_TOLERANCE: TimeDelta = TimeDelta::seconds(3);
const MAX_USER_AGENT: usize = 500;

/// Identifies a listener without revealing the address: an HMAC-SHA256 of the
/// address and the player.
pub(super) fn listener_hash(key: &EncodingKey, address: &str, user_agent: &str) -> String {
    // Dual-stack sockets report IPv4 listeners as mapped IPv6 addresses.
    let address = address.strip_prefix("::ffff:").unwrap_or(address);
    jsonwebtoken::crypto::sign(format!("listener\n{address}\n{user_agent}").as_bytes(), key, Algorithm::HS256)
        .expect("HMAC-SHA256 accepts keys of any length")
}

struct Session {
    row: i64,
    hash: String,
    /// As last reported.
    seconds: i64,
}

#[derive(Default)]
struct MountSessions {
    /// By Icecast client id.
    sessions: HashMap<u64, Session>,
    /// When the clients were last asked for, successfully or not.
    listed_at: Option<DateTime<Utc>>,
    /// Whether that worked.
    known: bool,
}

/// Mirrors the open connections of `listener_sessions`. Changes are written to
/// the database first, so a failed write is repeated with the next reading.
pub(super) struct SessionTracker {
    db: PgPool,
    key: EncodingKey,
    mounts: HashMap<Uuid, MountSessions>,
    /// When Icecast last answered.
    answered_at: Option<DateTime<Utc>>,
}

impl SessionTracker {
    pub fn new(db: PgPool, secret: &str) -> Self {
        Self {
            db,
            key: EncodingKey::from_secret(secret.as_bytes()),
            mounts: HashMap::new(),
            answered_at: None,
        }
    }

    /// Ends the sessions a previous run left open, at the last moment their
    /// station is known to have had listeners. Connections that survived the
    /// restart are resumed by `update`.
    pub async fn close_abandoned(&self) -> Result<(), AppError> {
        sqlx::query(
            "UPDATE listener_sessions s SET disconnected_at = GREATEST(s.connected_at, last.seen) \
             FROM (SELECT o.station_id, \
                          (SELECT l.recorded_at FROM listener_stats l WHERE l.station_id = o.station_id AND l.listeners > 0 \
                           ORDER BY l.recorded_at DESC LIMIT 1) AS seen \
                   FROM (SELECT DISTINCT station_id FROM listener_sessions WHERE disconnected_at IS NULL) o) last \
             WHERE s.station_id = last.station_id AND s.disconnected_at IS NULL",
        )
        .execute(&self.db)
        .await
        .db_error("failed to close abandoned listener sessions")?;
        Ok(())
    }

    /// Icecast answered at `now`. `connected` are the mounts that have
    /// listeners; everybody else's sessions are over.
    pub async fn answered(&mut self, connected: &HashSet<Uuid>, now: DateTime<Utc>) -> Result<(), AppError> {
        self.answered_at = Some(now);
        self.close_mounts(|mount| !connected.contains(mount), now).await
    }

    /// Icecast did not answer. A short outage does not end any session.
    pub async fn unanswered(&mut self, now: DateTime<Utc>) -> Result<(), AppError> {
        match self.answered_at {
            Some(last) if now - last > OUTAGE_GRACE => self.close_mounts(|_| true, last).await,
            _ => Ok(()),
        }
    }

    /// Whether the clients of a mount were not read for `interval`.
    pub fn is_due(&self, mount: Uuid, interval: TimeDelta, now: DateTime<Utc>) -> bool {
        self.mounts
            .get(&mount)
            .and_then(|mount| mount.listed_at)
            .is_none_or(|listed| now - listed >= interval)
    }

    /// The clients of a mount could not be read.
    pub fn listing_failed(&mut self, mount: Uuid, now: DateTime<Utc>) {
        let mount = self.mounts.entry(mount).or_default();
        mount.listed_at = Some(now);
        mount.known = false;
    }

    /// Brings the sessions of a mount in line with its connected clients.
    pub async fn update(&mut self, station: Uuid, mount_id: Uuid, clients: Vec<Client>, now: DateTime<Utc>) -> Result<(), AppError> {
        let mount = self.mounts.entry(mount_id).or_default();
        mount.listed_at = Some(now);
        mount.known = false;

        let mut kept = HashSet::with_capacity(clients.len());
        let mut joined = Vec::new();
        for client in clients {
            let hash = listener_hash(&self.key, &client.address, &client.user_agent);
            match mount.sessions.get_mut(&client.id) {
                // Client ids start over when Icecast restarts.
                Some(session) if session.hash == hash && session.seconds <= client.seconds => {
                    session.seconds = client.seconds;
                    kept.insert(client.id);
                }
                _ => joined.push((client, hash)),
            }
        }
        let gone: Vec<i64> = mount
            .sessions
            .iter()
            .filter(|(id, _)| !kept.contains(id))
            .map(|(_, session)| session.row)
            .collect();
        if !gone.is_empty() {
            close(&self.db, &gone, now).await?;
            mount.sessions.retain(|id, _| kept.contains(id));
        }
        if !joined.is_empty() {
            let rows = open(&self.db, station, mount_id, &joined, now).await?;
            for ((client, hash), row) in joined.into_iter().zip(rows) {
                let seconds = client.seconds;
                mount.sessions.insert(client.id, Session { row, hash, seconds });
            }
        }
        mount.known = true;
        Ok(())
    }

    /// Different listeners among the connections to these mounts. `None`
    /// while the clients of one of them are unknown.
    pub fn unique<'a>(&self, mounts: impl IntoIterator<Item = &'a Uuid>) -> Option<i32> {
        let mut hashes = HashSet::new();
        for mount in mounts {
            let mount = self.mounts.get(mount).filter(|mount| mount.known)?;
            hashes.extend(mount.sessions.values().map(|session| session.hash.as_str()));
        }
        Some(hashes.len() as i32)
    }

    async fn close_mounts(&mut self, ended: impl Fn(&Uuid) -> bool, at: DateTime<Utc>) -> Result<(), AppError> {
        let rows: Vec<i64> = self
            .mounts
            .iter()
            .filter(|(mount, _)| ended(mount))
            .flat_map(|(_, mount)| mount.sessions.values().map(|session| session.row))
            .collect();
        if !rows.is_empty() {
            close(&self.db, &rows, at).await?;
        }
        for (mount, state) in &mut self.mounts {
            if ended(mount) {
                state.sessions.clear();
                state.known = false;
            }
        }
        Ok(())
    }
}

async fn close(db: &PgPool, rows: &[i64], at: DateTime<Utc>) -> Result<(), AppError> {
    sqlx::query("UPDATE listener_sessions SET disconnected_at = GREATEST(connected_at, $2) WHERE id = ANY($1)")
        .bind(rows)
        .bind(at)
        .execute(db)
        .await
        .db_error("failed to close listener sessions")?;
    Ok(())
}

/// Returns the row of every client, in order. A connection that was already
/// known before a restart or an outage continues its session.
async fn open(db: &PgPool, station: Uuid, mount: Uuid, clients: &[(Client, String)], now: DateTime<Utc>) -> Result<Vec<i64>, AppError> {
    let starts: Vec<DateTime<Utc>> = clients
        .iter()
        .map(|(client, _)| now - TimeDelta::try_seconds(client.seconds).unwrap_or_default())
        .collect();
    let hashes: Vec<&str> = clients.iter().map(|(_, hash)| hash.as_str()).collect();
    let mut transaction = db.begin().await.db_error("failed to open listener sessions")?;

    let earliest = starts.iter().min().copied().unwrap_or(now) - START_TOLERANCE;
    let mut known: Vec<(i64, String, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT id, listener_hash, connected_at, disconnected_at FROM listener_sessions \
         WHERE station_id = $1 AND mount_id = $2 AND connected_at >= $3 AND disconnected_at IS NOT NULL AND listener_hash = ANY($4)",
    )
    .bind(station)
    .bind(mount)
    .bind(earliest)
    .bind(&hashes)
    .fetch_all(&mut *transaction)
    .await
    .db_error("failed to look up earlier listener sessions")?;

    let mut rows: Vec<Option<i64>> = Vec::with_capacity(clients.len());
    for ((_, hash), start) in clients.iter().zip(&starts) {
        let session = known.iter().position(|(_, known_hash, connected, disconnected)| {
            known_hash == hash && (*connected - *start).abs() <= START_TOLERANCE && *disconnected >= *start
        });
        rows.push(session.map(|index| known.swap_remove(index).0));
    }

    let resumed: Vec<i64> = rows.iter().copied().flatten().collect();
    if !resumed.is_empty() {
        sqlx::query("UPDATE listener_sessions SET disconnected_at = NULL WHERE id = ANY($1)")
            .bind(&resumed)
            .execute(&mut *transaction)
            .await
            .db_error("failed to resume listener sessions")?;
    }

    let new: Vec<usize> = (0..clients.len()).filter(|index| rows[*index].is_none()).collect();
    if !new.is_empty() {
        let agents: Vec<String> = new
            .iter()
            .map(|index| clients[*index].0.user_agent.chars().take(MAX_USER_AGENT).collect())
            .collect();
        let inserted: Vec<i64> = sqlx::query_scalar(
            "INSERT INTO listener_sessions (station_id, mount_id, listener_hash, user_agent, connected_at) \
             SELECT $1, $2, c.hash, c.agent, c.start \
             FROM UNNEST($3::text[], $4::text[], $5::timestamptz[]) WITH ORDINALITY AS c(hash, agent, start, n) ORDER BY c.n \
             RETURNING id",
        )
        .bind(station)
        .bind(mount)
        .bind(new.iter().map(|index| hashes[*index]).collect::<Vec<_>>())
        .bind(&agents)
        .bind(new.iter().map(|index| starts[*index]).collect::<Vec<_>>())
        .fetch_all(&mut *transaction)
        .await
        .db_error("failed to store listener sessions")?;
        for (index, row) in new.into_iter().zip(inserted) {
            rows[index] = Some(row);
        }
    }
    transaction.commit().await.db_error("failed to open listener sessions")?;
    Ok(rows.into_iter().flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_db::run_with_test_db;

    const SECRET: &str = "a secret of the test";

    fn client(id: u64, address: &str, user_agent: &str, seconds: i64) -> Client {
        Client {
            id,
            address: address.into(),
            user_agent: user_agent.into(),
            seconds,
        }
    }

    async fn station(db: &PgPool) -> (Uuid, Uuid) {
        let user: Uuid = sqlx::query_scalar("INSERT INTO users (username, password_hash) VALUES ('sessions', 'x') RETURNING id")
            .fetch_one(db)
            .await
            .unwrap();
        let station: Uuid = sqlx::query_scalar("INSERT INTO stations (name, created_by) VALUES ('Sessions', $1) RETURNING id")
            .bind(user)
            .fetch_one(db)
            .await
            .unwrap();
        let mount =
            sqlx::query_scalar("INSERT INTO station_mounts (station_id, path, is_default) VALUES ($1, '/s.mp3', true) RETURNING id")
                .bind(station)
                .fetch_one(db)
                .await
                .unwrap();
        (station, mount)
    }

    type Row = (String, DateTime<Utc>, Option<DateTime<Utc>>);

    async fn rows(db: &PgPool) -> Vec<Row> {
        sqlx::query_as("SELECT user_agent, connected_at, disconnected_at FROM listener_sessions ORDER BY id")
            .fetch_all(db)
            .await
            .unwrap()
    }

    /// Whole seconds: PostgreSQL would cut nanoseconds off.
    fn moment() -> DateTime<Utc> {
        DateTime::from_timestamp(Utc::now().timestamp(), 0).unwrap()
    }

    fn at(start: DateTime<Utc>, seconds: i64) -> DateTime<Utc> {
        start + TimeDelta::seconds(seconds)
    }

    #[test]
    fn the_hash_depends_on_address_player_and_secret_and_hides_the_address() {
        let (key, other) = (EncodingKey::from_secret(b"one"), EncodingKey::from_secret(b"two"));
        let hash = listener_hash(&key, "192.0.2.7", "VLC");
        assert_eq!(hash, listener_hash(&key, "::ffff:192.0.2.7", "VLC"));
        assert_ne!(hash, listener_hash(&key, "192.0.2.8", "VLC"));
        assert_ne!(hash, listener_hash(&key, "192.0.2.7", "Firefox"));
        assert_ne!(hash, listener_hash(&other, "192.0.2.7", "VLC"));
        assert!(!hash.contains("192"));
    }

    #[tokio::test]
    async fn listeners_join_leave_and_reconnect() {
        run_with_test_db(async |db| {
            let (station, mount) = station(&db.pool).await;
            let mut tracker = SessionTracker::new(db.pool.clone(), SECRET);
            let start = moment();

            let both = vec![client(1, "192.0.2.1", "VLC", 40), client(2, "192.0.2.2", "Firefox", 5)];
            tracker.update(station, mount, both, start).await.unwrap();
            assert_eq!(tracker.unique([&mount]), Some(2));
            let vlc = vec![client(1, "192.0.2.1", "VLC", 50)];
            tracker.update(station, mount, vlc, at(start, 10)).await.unwrap();
            assert_eq!(tracker.unique([&mount]), Some(1));
            // Firefox comes back on a new connection.
            let again = vec![client(1, "192.0.2.1", "VLC", 70), client(3, "192.0.2.2", "Firefox", 8)];
            tracker.update(station, mount, again, at(start, 30)).await.unwrap();

            assert_eq!(
                rows(&db.pool).await,
                [
                    ("VLC".into(), at(start, -40), None),
                    ("Firefox".into(), at(start, -5), Some(at(start, 10))),
                    ("Firefox".into(), at(start, 22), None),
                ]
            );
        })
        .await;
    }

    #[tokio::test]
    async fn two_connections_of_one_listener_are_two_sessions_and_one_person() {
        run_with_test_db(async |db| {
            let (station, mount) = station(&db.pool).await;
            let second: Uuid = sqlx::query_scalar("INSERT INTO station_mounts (station_id, path) VALUES ($1, '/t.mp3') RETURNING id")
                .bind(station)
                .fetch_one(&db.pool)
                .await
                .unwrap();
            let mut tracker = SessionTracker::new(db.pool.clone(), SECRET);
            let start = moment();
            let twice = vec![client(1, "192.0.2.1", "VLC", 4), client(2, "192.0.2.1", "VLC", 4)];
            tracker.update(station, mount, twice, start).await.unwrap();
            assert_eq!(tracker.unique([&mount]), Some(1));
            assert_eq!(tracker.unique([&mount, &second]), None, "nobody asked the second mount yet");
            tracker
                .update(station, second, vec![client(3, "192.0.2.1", "VLC", 1)], start)
                .await
                .unwrap();
            assert_eq!(tracker.unique([&mount, &second]), Some(1));
            assert_eq!(rows(&db.pool).await.len(), 3);
        })
        .await;
    }

    #[tokio::test]
    async fn a_restart_continues_sessions_and_ends_the_abandoned_ones() {
        run_with_test_db(async |db| {
            let (station, mount) = station(&db.pool).await;
            let start = moment();
            let mut before = SessionTracker::new(db.pool.clone(), SECRET);
            let clients = vec![
                client(1, "192.0.2.1", "VLC", 100),
                client(2, "192.0.2.1", "VLC", 100),
                client(3, "192.0.2.2", "Firefox", 100),
            ];
            before.update(station, mount, clients, start).await.unwrap();
            for (seconds, listeners) in [(0, 3), (30, 2), (60, 0)] {
                sqlx::query("INSERT INTO listener_stats (station_id, listeners, recorded_at) VALUES ($1, $2, $3)")
                    .bind(station)
                    .bind(listeners)
                    .bind(at(start, seconds))
                    .execute(&db.pool)
                    .await
                    .unwrap();
            }

            // Icecast kept running and still serves both VLC connections.
            let mut after = SessionTracker::new(db.pool.clone(), SECRET);
            after.close_abandoned().await.unwrap();
            assert!(rows(&db.pool).await.iter().all(|row| row.2 == Some(at(start, 30))));
            let clients = vec![client(1, "192.0.2.1", "VLC", 401), client(2, "192.0.2.1", "VLC", 399)];
            after.update(station, mount, clients, at(start, 300)).await.unwrap();

            assert_eq!(
                rows(&db.pool).await,
                [
                    ("VLC".into(), at(start, -100), None),
                    ("VLC".into(), at(start, -100), None),
                    ("Firefox".into(), at(start, -100), Some(at(start, 30))),
                ]
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_reused_client_id_is_another_connection() {
        run_with_test_db(async |db| {
            let (station, mount) = station(&db.pool).await;
            let mut tracker = SessionTracker::new(db.pool.clone(), SECRET);
            let start = moment();
            tracker
                .update(station, mount, vec![client(1, "192.0.2.1", "VLC", 500)], start)
                .await
                .unwrap();
            // Icecast restarted in between.
            tracker
                .update(station, mount, vec![client(1, "192.0.2.1", "VLC", 3)], at(start, 20))
                .await
                .unwrap();
            assert_eq!(
                rows(&db.pool).await,
                [
                    ("VLC".into(), at(start, -500), Some(at(start, 20))),
                    ("VLC".into(), at(start, 17), None)
                ]
            );
        })
        .await;
    }

    #[tokio::test]
    async fn sessions_end_with_their_source() {
        run_with_test_db(async |db| {
            let (station, mount) = station(&db.pool).await;
            let mut tracker = SessionTracker::new(db.pool.clone(), SECRET);
            let start = moment();
            tracker
                .update(station, mount, vec![client(1, "192.0.2.1", "VLC", 10)], start)
                .await
                .unwrap();
            tracker.answered(&HashSet::from([mount]), at(start, 2)).await.unwrap();
            assert_eq!(rows(&db.pool).await[0].2, None);
            tracker.answered(&HashSet::new(), at(start, 4)).await.unwrap();
            assert_eq!(rows(&db.pool).await[0].2, Some(at(start, 4)));
        })
        .await;
    }

    #[tokio::test]
    async fn an_outage_ends_sessions_only_when_it_lasts() {
        run_with_test_db(async |db| {
            let (station, mount) = station(&db.pool).await;
            let mut tracker = SessionTracker::new(db.pool.clone(), SECRET);
            let start = moment();
            tracker.answered(&HashSet::from([mount]), start).await.unwrap();
            tracker
                .update(station, mount, vec![client(1, "192.0.2.1", "VLC", 10)], start)
                .await
                .unwrap();
            tracker.unanswered(at(start, 30)).await.unwrap();
            assert_eq!(rows(&db.pool).await[0].2, None);
            tracker.unanswered(at(start, 90)).await.unwrap();
            assert_eq!(rows(&db.pool).await[0].2, Some(start), "ends when Icecast was last heard of");

            // Only the way to Icecast was broken; the listener never left.
            tracker.answered(&HashSet::from([mount]), at(start, 120)).await.unwrap();
            tracker
                .update(station, mount, vec![client(1, "192.0.2.1", "VLC", 130)], at(start, 120))
                .await
                .unwrap();
            assert_eq!(rows(&db.pool).await, [("VLC".into(), at(start, -10), None)]);
        })
        .await;
    }
}
