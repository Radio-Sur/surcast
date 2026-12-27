//! Which jingle of a set comes next. All changes of this state happen under
//! `lock_station_queue`.
use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use rand::prelude::IndexedRandom;
use sqlx::PgConnection;
use uuid::Uuid;

use super::models::PlaybackOrder;
use crate::blocks::plan::{Jingle, JinglePools};
use crate::errors::{AppError, DbResult};
use crate::scheduling::validity::Validity;

#[derive(Debug, Clone, sqlx::FromRow)]
struct Entry {
    id: Uuid,
    duration_ms: i32,
    enabled: bool,
    played_in_cycle: bool,
    last_queued_at: Option<DateTime<Utc>>,
    #[sqlx(flatten)]
    validity: Validity,
}

impl Entry {
    fn plays_on(&self, date: NaiveDate) -> bool {
        self.enabled && self.validity.includes(date)
    }
}

/// The jingles of one set.
#[derive(Debug, Clone)]
pub(crate) struct JinglePool {
    order: PlaybackOrder,
    /// By position.
    entries: Vec<Entry>,
    changed: bool,
}

impl JinglePool {
    /// Whether there is a jingle for this date.
    pub fn has_playable(&self, airs_on: NaiveDate) -> bool {
        self.entries.iter().any(|entry| entry.plays_on(airs_on))
    }

    /// Chooses the next jingle and remembers that it was queued. `None` when
    /// no jingle is enabled and valid on the date it will air.
    pub fn next(&mut self, now: DateTime<Utc>, airs_on: NaiveDate) -> Option<Jingle> {
        let index = match self.order {
            PlaybackOrder::Random => self.pick(self.playable(airs_on, |_| true)),
            PlaybackOrder::Shuffle => self
                .pick(self.playable(airs_on, |entry| !entry.played_in_cycle))
                .or_else(|| self.begin_cycle(|pool| pool.pick(pool.playable(airs_on, |_| true)))),
            PlaybackOrder::Sequential => {
                // Behind the last one of this round, wherever others were moved.
                let reached = self.entries.iter().rposition(|entry| entry.played_in_cycle);
                let start = reached.map_or(0, |index| index + 1);
                let following = (start..self.entries.len()).find(|&index| self.entries[index].plays_on(airs_on));
                following.or_else(|| self.begin_cycle(|pool| pool.playable(airs_on, |_| true).first().copied()))
            }
        }?;
        // Several of one tick must still have an order.
        let queued_at = self.last_queued_at().map_or(now, |last| now.max(last + TimeDelta::microseconds(1)));
        let entry = &mut self.entries[index];
        entry.last_queued_at = Some(queued_at);
        entry.played_in_cycle = self.order != PlaybackOrder::Random;
        self.changed = true;
        Some(Jingle {
            id: entry.id,
            duration_ms: entry.duration_ms,
        })
    }

    fn playable(&self, airs_on: NaiveDate, condition: impl Fn(&Entry) -> bool) -> Vec<usize> {
        let matches = |(index, entry): (usize, &Entry)| (entry.plays_on(airs_on) && condition(entry)).then_some(index);
        self.entries.iter().enumerate().filter_map(matches).collect()
    }

    /// A random one of the candidates. `Shuffle` avoids the one queued last
    /// for as long as there is another.
    fn pick(&self, mut candidates: Vec<usize>) -> Option<usize> {
        if self.order == PlaybackOrder::Shuffle && candidates.len() > 1 {
            let last = self.last_queued_at();
            candidates.retain(|&index| last.is_none() || self.entries[index].last_queued_at != last);
        }
        candidates.choose(&mut rand::rng()).copied()
    }

    fn begin_cycle(&mut self, choose: impl FnOnce(&Self) -> Option<usize>) -> Option<usize> {
        for entry in &mut self.entries {
            entry.played_in_cycle = false;
        }
        choose(self)
    }

    fn last_queued_at(&self) -> Option<DateTime<Utc>> {
        self.entries.iter().filter_map(|entry| entry.last_queued_at).max()
    }
}

pub(crate) async fn load(conn: &mut PgConnection, set_ids: &[Uuid]) -> Result<JinglePools, AppError> {
    let mut pools: JinglePools = sqlx::query_as("SELECT id, playback_order FROM station_jingle_sets WHERE id = ANY($1)")
        .bind(set_ids)
        .fetch_all(&mut *conn)
        .await
        .db_error("failed to load jingle sets")?
        .into_iter()
        .map(|(id, order): (Uuid, PlaybackOrder)| {
            let pool = JinglePool {
                order,
                entries: Vec::new(),
                changed: false,
            };
            (id, pool)
        })
        .collect();
    #[derive(sqlx::FromRow)]
    struct Row {
        set_id: Uuid,
        #[sqlx(flatten)]
        entry: Entry,
    }
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT set_id, id, duration_ms, enabled, played_in_cycle, last_queued_at, valid_from, valid_until FROM station_jingles
         WHERE set_id = ANY($1) ORDER BY position, created_at, id",
    )
    .bind(set_ids)
    .fetch_all(conn)
    .await
    .db_error("failed to load jingles")?;
    for row in rows {
        if let Some(pool) = pools.get_mut(&row.set_id) {
            pool.entries.push(row.entry);
        }
    }
    Ok(pools)
}

pub(crate) async fn save(conn: &mut PgConnection, pools: impl IntoIterator<Item = &JinglePool>) -> Result<(), AppError> {
    let entries: Vec<&Entry> = pools
        .into_iter()
        .filter(|pool| pool.changed)
        .flat_map(|pool| &pool.entries)
        .collect();
    if entries.is_empty() {
        return Ok(());
    }
    let ids: Vec<Uuid> = entries.iter().map(|entry| entry.id).collect();
    let played: Vec<bool> = entries.iter().map(|entry| entry.played_in_cycle).collect();
    let queued: Vec<Option<DateTime<Utc>>> = entries.iter().map(|entry| entry.last_queued_at).collect();
    sqlx::query(
        "UPDATE station_jingles j SET played_in_cycle = state.played, last_queued_at = state.queued
         FROM unnest($1::uuid[], $2::bool[], $3::timestamptz[]) AS state(id, played, queued) WHERE j.id = state.id",
    )
    .bind(&ids)
    .bind(&played)
    .bind(&queued)
    .execute(conn)
    .await
    .db_error("failed to save which jingles were queued")?;
    Ok(())
}

/// Chooses the next jingle of one set for this date. `None` when it has
/// nothing to play or is not a set of the station.
pub(crate) async fn take_next(
    conn: &mut PgConnection,
    station_id: Uuid,
    set_id: Uuid,
    airs_on: NaiveDate,
) -> Result<Option<Jingle>, AppError> {
    let is_known: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM station_jingle_sets WHERE id = $1 AND station_id = $2 AND campaign_id IS NULL)")
            .bind(set_id)
            .bind(station_id)
            .fetch_one(&mut *conn)
            .await
            .db_error("failed to find a jingle set")?;
    if !is_known {
        return Ok(None);
    }
    let mut pools: HashMap<Uuid, JinglePool> = load(&mut *conn, &[set_id]).await?;
    let jingle = pools.get_mut(&set_id).and_then(|pool| pool.next(Utc::now(), airs_on));
    save(conn, pools.values()).await?;
    Ok(jingle)
}

#[cfg(test)]
impl JinglePool {
    /// `disabled` of the `count` jingles are the last ones.
    pub fn sample(order: PlaybackOrder, count: usize, disabled: usize) -> Self {
        let entry = |index: usize| Entry {
            id: Uuid::from_u128(index as u128 + 1),
            duration_ms: 4_000,
            enabled: index + disabled < count,
            played_in_cycle: false,
            last_queued_at: None,
            validity: Validity::default(),
        };
        Self {
            order,
            entries: (0..count).map(entry).collect(),
            changed: false,
        }
    }

    pub fn limit(&mut self, index: usize, validity: Validity) {
        self.entries[index].validity = validity;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    const DAY: NaiveDate = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();

    /// The numbers of the next jingles, all chosen at one moment.
    fn take(pool: &mut JinglePool, count: usize) -> Vec<u128> {
        let now = Utc::now();
        (0..count).map(|_| pool.next(now, DAY).unwrap().id.as_u128()).collect()
    }

    #[test]
    fn shuffle_plays_everything_before_repeating_and_nothing_twice_in_a_row() {
        for count in [2, 3, 5] {
            let mut pool = JinglePool::sample(PlaybackOrder::Shuffle, count + 1, 1);
            let order = take(&mut pool, count * 60);
            for cycle in order.chunks(count) {
                assert_eq!(cycle.iter().collect::<HashSet<_>>().len(), count, "{order:?}");
            }
            assert!(order.windows(2).all(|pair| pair[0] != pair[1]), "{order:?}");
            assert!(!order.contains(&(count as u128 + 1)), "a disabled jingle never plays");
        }
        assert_eq!(take(&mut JinglePool::sample(PlaybackOrder::Shuffle, 1, 0), 3), [1, 1, 1]);
    }

    #[test]
    fn sequential_follows_the_positions_whatever_happens_to_the_set() {
        let mut pool = JinglePool::sample(PlaybackOrder::Sequential, 4, 0);
        pool.entries[1].enabled = false;
        assert_eq!(take(&mut pool, 2), [1, 3]);
        // Enabled again behind the place already reached: next round.
        pool.entries[1].enabled = true;
        assert_eq!(take(&mut pool, 5), [4, 1, 2, 3, 4]);
        // The jingle queued last was deleted.
        assert_eq!(take(&mut pool, 3), [1, 2, 3]);
        pool.entries.remove(2);
        assert_eq!(take(&mut pool, 2), [4, 1]);
    }

    #[test]
    fn nothing_enabled_means_nothing_to_play() {
        for order in [PlaybackOrder::Shuffle, PlaybackOrder::Random, PlaybackOrder::Sequential] {
            let mut pool = JinglePool::sample(order, 2, 2);
            assert!(!pool.has_playable(DAY));
            assert!(pool.next(Utc::now(), DAY).is_none());
            assert!(!pool.changed);
        }
    }

    #[test]
    fn random_reaches_every_jingle() {
        let mut pool = JinglePool::sample(PlaybackOrder::Random, 3, 0);
        assert_eq!(take(&mut pool, 200).into_iter().collect::<HashSet<_>>(), HashSet::from([1, 2, 3]));
    }

    #[test]
    fn jingles_play_only_between_their_dates() {
        let new_year = DAY.succ_opt().unwrap();
        for order in [PlaybackOrder::Shuffle, PlaybackOrder::Random, PlaybackOrder::Sequential] {
            let mut pool = JinglePool::sample(order, 2, 0);
            pool.limit(
                0,
                Validity {
                    valid_from: None,
                    valid_until: Some(DAY),
                },
            );
            pool.limit(
                1,
                Validity {
                    valid_from: Some(new_year),
                    valid_until: Some(new_year),
                },
            );
            assert_eq!(take(&mut pool, 3), [1, 1, 1], "{order:?}");
            assert_eq!(pool.next(Utc::now(), new_year).unwrap().id.as_u128(), 2, "{order:?}");
            let later = new_year.succ_opt().unwrap();
            assert!(!pool.has_playable(later));
            assert!(pool.next(Utc::now(), later).is_none());
        }
    }
}
