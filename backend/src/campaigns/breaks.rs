//! Breaks in the queue: putting them behind the song on air and keeping their
//! rows together.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Local, TimeDelta, Utc};
use rand::RngExt;
use sqlx::PgConnection;
use uuid::Uuid;

use super::models::AdBreak;
use super::{pacing, repository};
use crate::blocks::models::Placement;
use crate::blocks::plan::{current_end, Block, Content, Item, Jingle, JinglePools, Kind, Playback, Queue};
use crate::blocks::queue::NOT_STARTED;
use crate::errors::{AppError, DbResult};
use crate::jingles::pool;
use crate::scheduling::validity::air_date;

/// How late a row may be on air, for example because of a DJ, a pause or a
/// restart. After that it is taken out, and its spot goes into a later break.
const LATE: TimeDelta = TimeDelta::minutes(15);

/// What makes a jingle in the queue a part of a break.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AdRow {
    /// `None` once the break is deleted.
    pub break_id: Option<Uuid>,
    /// One occurrence of the break.
    pub group: Uuid,
    /// The place in it.
    pub order: i16,
    /// When it was expected on air.
    pub airs_at: DateTime<Utc>,
    /// `None` for the opening and the closing.
    pub campaign_id: Option<Uuid>,
}

impl Item {
    fn ad(&self) -> Option<&AdRow> {
        self.block()?.ad.as_ref()
    }
}

impl Queue {
    fn has_begun(&self, item: &Item) -> bool {
        Some(item.id) == self.current || self.consumed.contains(&item.id)
    }

    /// Puts the rows of every break back together, behind the first of them
    /// and in their order: others may have been moved or glued in between.
    pub(crate) fn gather_breaks(&mut self) {
        let mut first_rows: HashMap<Uuid, usize> = HashMap::new();
        for (index, item) in self.items.iter().enumerate() {
            if let Some(ad) = item.ad() {
                first_rows.entry(ad.group).or_insert(index);
            }
        }
        if first_rows.is_empty() {
            return;
        }
        let places: HashMap<Uuid, (usize, bool, i16)> = self
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let place = match item.ad() {
                    // What has begun keeps its place in the history.
                    Some(ad) => (first_rows[&ad.group], !self.has_begun(item), ad.order),
                    None => (index, false, 0),
                };
                (item.id, place)
            })
            .collect();
        self.items.sort_by_key(|item| places[&item.id]);
    }

    /// Takes out what is too late, and the opening and closing of a break that
    /// has lost its spots.
    pub(crate) fn take_late_breaks(&mut self, now: DateTime<Local>) -> Vec<Item> {
        if self.items.iter().all(|item| item.ad().is_none()) {
            return Vec::new();
        }
        let is_late = |item: &Item| item.ad().is_some_and(|ad| ad.airs_at + LATE < now.to_utc());
        let mut removed = self.take_waiting(is_late);
        let with_spots: HashSet<Uuid> = self
            .items
            .iter()
            .filter_map(Item::ad)
            .filter(|ad| ad.campaign_id.is_some())
            .map(|ad| ad.group)
            .collect();
        removed.extend(self.take_waiting(|item| item.ad().is_some_and(|ad| !with_spots.contains(&ad.group))));
        removed
    }

    fn take_waiting(&mut self, condition: impl Fn(&Item) -> bool) -> Vec<Item> {
        let items = std::mem::take(&mut self.items);
        let (taken, kept) = items.into_iter().partition(|item| condition(item) && !self.has_begun(item));
        self.items = kept;
        taken
    }

    /// The spots that are on air or still to come, as (campaign, queue item).
    fn waiting_spots(&self) -> Vec<(Uuid, Uuid)> {
        let waiting = self.items.iter().filter(|item| !self.consumed.contains(&item.id));
        waiting.filter_map(|item| Some((item.ad()?.campaign_id?, item.id))).collect()
    }

    fn has_waiting_break(&self) -> bool {
        self.items
            .iter()
            .any(|item| item.ad().is_some() && !self.consumed.contains(&item.id))
    }

    /// Whether what plays belongs to the song behind it.
    fn plays_intro(&self) -> bool {
        let current = self.current_index().map(|index| &self.items[index]);
        matches!(current.and_then(Item::anchor), Some((_, Placement::Before)))
    }

    /// Whether what plays is over and the next item waits for a voice.
    fn has_played_out(&self, playback: Playback) -> bool {
        // One that is cut is over as well, but nothing waits then.
        let current = self.current_index().map(|index| &self.items[index]);
        let Some(item) = current.filter(|item| !self.consumed.contains(&item.id)) else {
            return false;
        };
        // Without a known length nobody can tell.
        playback.duration > TimeDelta::zero()
            && match item.kind {
                Kind::Song(_) => playback.elapsed >= playback.duration,
                // A cut block is not marked and has exactly its length.
                Kind::Block(_) => playback.elapsed > playback.duration,
            }
    }

    /// The row a break goes behind, and when that ends: what plays, or the
    /// next song if that has played out. `None` when a break has to wait.
    fn place_for_break(&self, now: DateTime<Local>, playback: Playback) -> Option<(Option<usize>, DateTime<Local>)> {
        if !self.has_played_out(playback) {
            return (!self.plays_intro()).then(|| (self.current_index(), current_end(now, playback)));
        }
        let (index, song) = self.ahead().find(|(_, item)| item.song().is_some_and(|song| !song.missing))?;
        let starts_at = self.air_times(now, Some(playback))[index];
        Some((Some(index), starts_at + song.duration()))
    }

    /// Puts a break behind a row, on the side of its song like the block of a
    /// `schedule` rule. Expects [`Self::glue`] afterwards.
    fn insert_break(&mut self, break_id: Uuid, rows: Vec<(Jingle, Option<Uuid>)>, behind: Option<usize>, airs_at: DateTime<Utc>) {
        let at = behind.map_or_else(|| self.start(), |index| index + 1);
        let neighbour = behind
            .and_then(|index| self.items.get(index))
            .or_else(|| self.items.get(at))
            .or_else(|| self.items.last());
        let anchor_item_id = behind.and_then(|index| {
            let item = &self.items[index];
            match item.kind {
                Kind::Song(_) => Some(item.id),
                Kind::Block(_) => item.anchor().map(|(anchor, _)| anchor),
            }
        });
        let group = Uuid::new_v4();
        let mut starts_at = airs_at;
        let items: Vec<Item> = rows
            .into_iter()
            .zip(0i16..)
            .map(|((jingle, campaign_id), order)| {
                let ad = AdRow {
                    break_id: Some(break_id),
                    group,
                    order,
                    airs_at: starts_at,
                    campaign_id,
                };
                starts_at += TimeDelta::milliseconds(jingle.duration_ms.into());
                let block = Block {
                    anchor_item_id,
                    placement: Placement::After,
                    ad: Some(ad),
                    ..Block::manual(Content::Jingle(jingle))
                };
                Item::new_block(block, neighbour)
            })
            .collect();
        self.items.splice(at..at, items);
    }
}

/// Adds the break that is due by the end of the item on air, not yet in its
/// final place. There is at most one behind a song: when several are due, the
/// longest stands for all of them. Expects `lock_station_queue`.
pub(crate) async fn plan(
    conn: &mut PgConnection,
    station_id: Uuid,
    queue: &mut Queue,
    jingles: &mut JinglePools,
    now: DateTime<Local>,
    playback: Option<Playback>,
) -> Result<(), AppError> {
    let Some((behind, airs_at)) = playback.and_then(|playback| queue.place_for_break(now, playback)) else {
        return Ok(());
    };
    let breaks = repository::enabled_breaks(&mut *conn, station_id).await?;
    let due: Vec<(&AdBreak, DateTime<Utc>)> = breaks
        .iter()
        .filter_map(|ad_break| Some((ad_break, ad_break.due(now, airs_at)?)))
        .collect();
    let Some(&(chosen, _)) = due.iter().min_by_key(|(ad_break, _)| Reverse(ad_break.settings.max_seconds)) else {
        return Ok(());
    };
    repository::mark_fired(&mut *conn, &due).await?;
    if queue.has_waiting_break() {
        return Ok(());
    }

    // The jingles count as played only if there is something between them.
    let settings = &chosen.settings;
    let set_ids: Vec<Uuid> = settings.opening_set_id.into_iter().chain(settings.closing_set_id).collect();
    let unknown: Vec<Uuid> = set_ids.iter().copied().filter(|id| !jingles.contains_key(id)).collect();
    if !unknown.is_empty() {
        jingles.extend(pool::load(&mut *conn, &unknown).await?);
    }
    let mut pools: JinglePools = set_ids.iter().filter_map(|id| Some((*id, jingles.get(id)?.clone()))).collect();
    let mut next = |set_id: Option<Uuid>| pools.get_mut(&set_id?)?.next(now.to_utc(), air_date(airs_at));
    let opening = next(settings.opening_set_id);
    let closing = next(settings.closing_set_id);

    let around: i64 = [opening, closing]
        .iter()
        .flatten()
        .map(|jingle| i64::from(jingle.duration_ms))
        .sum();
    let budget_ms = i64::from(settings.max_seconds) * 1000 - around;
    let later: Vec<_> = breaks.iter().flat_map(|ad_break| ad_break.later(airs_at)).collect();
    let contenders = repository::contenders(&mut *conn, station_id, airs_at, &queue.waiting_spots()).await?;
    let picks = pacing::fill(&contenders, airs_at.time(), &later, budget_ms, |n| rand::rng().random_range(0..n));
    if picks.is_empty() {
        return Ok(());
    }

    jingles.extend(pools);
    let spot_ids: Vec<Uuid> = picks.iter().map(|pick| pick.spot_id).collect();
    repository::mark_queued(conn, station_id, &spot_ids).await?;
    let spots = picks.iter().map(|pick| {
        let spot = Jingle {
            id: pick.spot_id,
            duration_ms: pick.duration_ms,
        };
        (spot, Some(pick.campaign_id))
    });
    let rows = opening
        .map(|jingle| (jingle, None))
        .into_iter()
        .chain(spots)
        .chain(closing.map(|jingle| (jingle, None)))
        .collect();
    queue.insert_break(chosen.id, rows, behind, airs_at.to_utc());
    Ok(())
}

/// Stores what makes a row a part of a break.
pub(crate) async fn save_row(conn: &mut PgConnection, item_id: Uuid, ad: &AdRow) -> Result<(), AppError> {
    sqlx::query("UPDATE jingle_blocks SET ad_break_id = $2, ad_group = $3, ad_order = $4, ad_airs_at = $5 WHERE queue_item_id = $1")
        .bind(item_id)
        .bind(ad.break_id)
        .bind(ad.group)
        .bind(ad.order)
        .bind(ad.airs_at)
        .execute(conn)
        .await
        .db_error("failed to queue a break")?;
    Ok(())
}

/// The part of [`crate::blocks::queue::before_cut`] for breaks: one at a time
/// of day that is still to come waits for that time.
pub(crate) async fn before_cut(conn: &mut PgConnection, station_id: Uuid, now: DateTime<Utc>) -> Result<(), AppError> {
    sqlx::query(&format!(
        "WITH early AS (
             UPDATE station_ad_breaks SET last_fired_at = $2 WHERE station_id = $1 AND last_fired_at > $2 RETURNING id, every_minutes
         )
         DELETE FROM station_queue sq USING jingle_blocks b, early, stations st
         WHERE b.queue_item_id = sq.id AND b.ad_break_id = early.id AND early.every_minutes IS NULL
           AND st.id = sq.station_id AND {NOT_STARTED}"
    ))
    .bind(station_id)
    .bind(now)
    .execute(conn)
    .await
    .db_error("failed to put off a break")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::plan::Song;
    use chrono::TimeZone;

    fn at(hour: u32, minute: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, 26, hour, minute, 0).unwrap()
    }

    fn song(title: &str, position: i32) -> Item {
        let jingle = Jingle {
            id: Uuid::nil(),
            duration_ms: 0,
        };
        Item {
            position,
            stored_position: Some(position),
            kind: Kind::Song(Song {
                id: Uuid::new_v4(),
                title: title.into(),
                artist: String::new(),
                album: String::new(),
                duration: 180,
                file_path: String::new(),
                missing: false,
            }),
            ..Item::new_block(Block::manual(Content::Jingle(jingle)), None)
        }
    }

    /// Songs named after the letters; the first one is current.
    fn queue(titles: &str) -> Queue {
        let items: Vec<Item> = titles
            .chars()
            .zip(0..)
            .map(|(title, position)| song(&title.to_string(), position))
            .collect();
        Queue {
            current: items.first().map(|item| item.id),
            items,
            consumed: HashSet::new(),
        }
    }

    /// An opening `(`, two spots and a closing `)`, 30 seconds each.
    fn insert(queue: &mut Queue, airs_at: DateTime<Local>) {
        let campaign = Some(Uuid::from_u128(7));
        let rows = [None, campaign, campaign, None].map(|campaign| {
            let jingle = Jingle {
                id: Uuid::new_v4(),
                duration_ms: 30_000,
            };
            (jingle, campaign)
        });
        queue.insert_break(Uuid::new_v4(), rows.into(), queue.current_index(), airs_at.to_utc());
        settle(queue);
    }

    fn settle(queue: &mut Queue) -> usize {
        let orphans = queue.glue().len();
        queue.renumber();
        orphans
    }

    /// Songs by title, rows of a break by their place, others as `m`.
    fn layout(queue: &Queue) -> String {
        let name = |item: &Item| match (item.song(), item.ad()) {
            (Some(song), _) => song.title.clone(),
            (None, Some(ad)) => ad.order.to_string(),
            (None, None) => "m".into(),
        };
        queue.items.iter().map(name).collect()
    }

    fn advance(queue: &mut Queue) {
        let index = queue.current_index().unwrap();
        queue.consumed.insert(queue.items[index].id);
        queue.current = Some(queue.items[index + 1].id);
    }

    fn manual() -> Item {
        let jingle = Jingle {
            id: Uuid::new_v4(),
            duration_ms: 4_000,
        };
        Item::new_block(Block::manual(Content::Jingle(jingle)), None)
    }

    #[test]
    fn a_break_stands_behind_the_song_on_air() {
        let mut queue = queue("abc");
        insert(&mut queue, at(12, 0));
        assert_eq!(layout(&queue), "a0123bc");
        let air_times: Vec<_> = queue.items[1..5].iter().map(|item| item.ad().unwrap().airs_at).collect();
        assert_eq!(air_times[3], at(12, 1).to_utc() + TimeDelta::seconds(30));
        assert_eq!(queue.waiting_spots().len(), 2);
        assert!(queue.has_waiting_break());
    }

    #[test]
    fn a_break_stays_together_when_the_queue_changes_around_it() {
        let mut queue = queue("abcd");
        insert(&mut queue, at(12, 0));
        // Somebody drags songs and jingles into it, and one of its rows away.
        let d = queue.items.pop().unwrap();
        queue.items.insert(2, d);
        queue.items.insert(4, manual());
        let spot = queue.items.remove(5);
        queue.items.push(spot);
        assert_eq!(layout(&queue), "a0d1m3bc2");
        assert_eq!(settle(&mut queue), 0);
        assert_eq!(layout(&queue), "a0123dmbc");

        // The same while it plays, also once its song has left the queue.
        advance(&mut queue);
        advance(&mut queue);
        queue.items.remove(0);
        let b = queue.items.remove(6);
        queue.items.insert(2, b);
        queue.items.insert(3, manual());
        assert_eq!(layout(&queue), "01bm23dmc");
        settle(&mut queue);
        assert_eq!(layout(&queue), "0123bmdmc");
        assert_eq!(queue.current_index(), Some(1));
    }

    #[test]
    fn a_break_that_missed_its_time_is_taken_out() {
        let mut queue = queue("ab");
        insert(&mut queue, at(12, 0));
        assert!(queue.take_late_breaks(at(12, 14)).is_empty());
        advance(&mut queue);
        // The row on air stays; the ones behind it are half a minute apart.
        assert_eq!(queue.take_late_breaks(at(12, 16)).len(), 1);
        assert_eq!(layout(&queue), "a023b");
        // The closing is not late yet, but has nothing to close.
        assert_eq!(queue.take_late_breaks(at(12, 16) + TimeDelta::seconds(1)).len(), 2);
        assert_eq!(layout(&queue), "a0b");
        assert!(queue.waiting_spots().is_empty());
    }

    #[test]
    fn jingles_do_not_play_without_their_spots() {
        let mut queue = queue("ab");
        insert(&mut queue, at(12, 0));
        queue.items.retain(|item| item.ad().is_none_or(|ad| ad.campaign_id.is_none()));
        assert_eq!(layout(&queue), "a03b");
        assert_eq!(queue.take_late_breaks(at(12, 0)).len(), 2);
        assert_eq!(layout(&queue), "ab");
    }

    #[test]
    fn the_closing_plays_after_the_last_spot() {
        let mut queue = queue("ab");
        insert(&mut queue, at(12, 0));
        for _ in 0..4 {
            advance(&mut queue);
            queue.take_passed_blocks(at(12, 1));
            queue.take_late_breaks(at(12, 1));
        }
        assert_eq!(layout(&queue), "a3b");
    }
}
