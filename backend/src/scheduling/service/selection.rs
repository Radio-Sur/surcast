//! Chooses the next song out of a source. No I/O.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use chrono::{DateTime, TimeDelta, Utc};
use rand::{Rng, RngExt};
use uuid::Uuid;

use crate::scheduling::models::AutoDjMode;

/// A song that may be chosen. Its texts are only ever compared, so they are
/// kept as hashes: a library of 50 000 songs needs no strings.
#[derive(Clone, Copy, Debug, sqlx::FromRow)]
pub(super) struct Candidate {
    pub id: Uuid,
    /// Artist and title: the same for every file of one song.
    pub song_key: Option<i64>,
    pub artist_key: Option<i64>,
    /// The title only, as the songs of a compilation have different artists.
    pub album_key: Option<i64>,
    pub seconds: i32,
}

/// Select list for the keys of a [`Candidate`]. Empty texts have no key.
pub(super) fn key_columns(table: &str) -> String {
    let text = |column: &str| format!("lower(btrim({table}.{column}))");
    format!(
        "CASE WHEN {table}.artist <> '' AND {table}.title <> ''
              THEN hashtextextended({artist} || E'\\n' || {title}, 0) END AS song_key,
         CASE WHEN {table}.artist <> '' THEN hashtextextended({artist}, 0) END AS artist_key,
         CASE WHEN {table}.album <> '' THEN hashtextextended({album}, 0) END AS album_key",
        artist = text("artist"),
        title = text("title"),
        album = text("album"),
    )
}

/// The rules against repeats. Zero switches one off.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Rules {
    pub song: TimeDelta,
    pub artist: TimeDelta,
    pub album: TimeDelta,
    /// Different artists that have to come before one is repeated.
    pub artist_gap: usize,
}

/// The most important rule a song would break. Rules are given up in this
/// order when nothing keeps them all.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Breach {
    None,
    Album,
    Artist,
    Song,
}

/// What was on air and what is queued, with the time it starts at.
#[derive(Default)]
pub(super) struct Airings {
    songs: HashMap<Uuid, DateTime<Utc>>,
    titles: HashMap<i64, DateTime<Utc>>,
    artists: HashMap<i64, DateTime<Utc>>,
    albums: HashMap<i64, DateTime<Utc>>,
    /// On air, still to come, or the last one before them.
    queued: HashSet<Uuid>,
    /// Artists of the queue in its order.
    queue_artists: Vec<i64>,
}

impl Airings {
    pub fn record(&mut self, song_id: Option<Uuid>, song: Option<i64>, artist: Option<i64>, album: Option<i64>, at: DateTime<Utc>) {
        fn keep_latest<K: std::hash::Hash + Eq>(times: &mut HashMap<K, DateTime<Utc>>, key: Option<K>, at: DateTime<Utc>) {
            if let Some(key) = key {
                let latest = times.entry(key).or_insert(at);
                *latest = at.max(*latest);
            }
        }
        keep_latest(&mut self.songs, song_id, at);
        keep_latest(&mut self.titles, song, at);
        keep_latest(&mut self.artists, artist, at);
        keep_latest(&mut self.albums, album, at);
    }

    /// A song of the queue. Songs come in the order of the queue.
    pub fn queue(&mut self, song: &Candidate, at: DateTime<Utc>) {
        self.record(Some(song.id), song.song_key, song.artist_key, song.album_key, at);
        self.queued.insert(song.id);
        self.queue_artists.extend(song.artist_key);
    }

    /// A song of the queue that has already played.
    pub fn played(&mut self, song: &Candidate) {
        self.queue_artists.extend(song.artist_key);
    }

    /// Keeps a song from being chosen while there are others.
    pub fn exclude(&mut self, song_id: Uuid) {
        self.queued.insert(song_id);
    }

    fn last(&self, song: &Candidate) -> Option<DateTime<Utc>> {
        let by_title = song.song_key.and_then(|key| self.titles.get(&key));
        self.songs.get(&song.id).max(by_title).copied()
    }

    fn recent_artists(&self, count: usize) -> Vec<i64> {
        let mut recent = Vec::with_capacity(count);
        for artist in self.queue_artists.iter().rev() {
            if recent.len() == count {
                break;
            }
            if !recent.contains(artist) {
                recent.push(*artist);
            }
        }
        recent
    }

    fn breach(&self, song: &Candidate, rules: &Rules, recent_artists: &[i64], airs_at: DateTime<Utc>) -> Breach {
        let too_soon = |last: Option<&DateTime<Utc>>, separation: TimeDelta| {
            separation > TimeDelta::zero() && last.is_some_and(|last| airs_at - *last < separation)
        };
        if self.queued.contains(&song.id) || too_soon(self.last(song).as_ref(), rules.song) {
            Breach::Song
        } else if song
            .artist_key
            .is_some_and(|key| recent_artists.contains(&key) || too_soon(self.artists.get(&key), rules.artist))
        {
            Breach::Artist
        } else if song.album_key.is_some_and(|key| too_soon(self.albums.get(&key), rules.album)) {
            Breach::Album
        } else {
            Breach::None
        }
    }

    /// The rule one given song would break at `airs_at`.
    pub fn check(&self, song: &Candidate, rules: &Rules, airs_at: DateTime<Utc>) -> Breach {
        self.breach(song, rules, &self.recent_artists(rules.artist_gap), airs_at)
    }

    /// The song of `pool` that breaks the least important rule, by `mode`
    /// among equal ones. When even the song itself has to be repeated too
    /// soon, it is the one that was on air longest ago. For the modes with an
    /// order the pool is in that order.
    pub fn select<'a>(
        &self,
        pool: impl IntoIterator<Item = &'a Candidate>,
        mode: AutoDjMode,
        rules: &Rules,
        airs_at: DateTime<Utc>,
        rng: &mut impl Rng,
    ) -> Option<(Breach, Candidate)> {
        let recent_artists = self.recent_artists(rules.artist_gap);
        let first_wins = matches!(mode, AutoDjMode::Sequential | AutoDjMode::Reverse);
        let mut best: Option<((Breach, Option<DateTime<Utc>>), &Candidate)> = None;
        let mut equal = 0u32;
        for song in pool {
            let breach = self.breach(song, rules, &recent_artists, airs_at);
            let last = (breach == Breach::Song || mode == AutoDjMode::Oldest)
                .then(|| self.last(song))
                .flatten();
            let rank = (breach, last);
            match best.as_ref().map_or(Ordering::Less, |(best, _)| rank.cmp(best)) {
                Ordering::Greater => {}
                Ordering::Less => {
                    best = Some((rank, song));
                    equal = 1;
                    if first_wins && breach == Breach::None {
                        break;
                    }
                }
                Ordering::Equal => {
                    equal += 1;
                    if !first_wins && rng.random_range(0..equal) == 0 {
                        best = Some((rank, song));
                    }
                }
            }
        }
        best.map(|((breach, _), song)| (breach, *song))
    }
}

#[cfg(test)]
mod tests {
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    use super::*;

    const NOON: i64 = 1_767_787_200;

    fn at(minutes: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(NOON + minutes * 60, 0).unwrap()
    }

    fn song(id: u128, title: i64, artist: i64, album: i64) -> Candidate {
        Candidate {
            id: Uuid::from_u128(id),
            song_key: Some(title),
            artist_key: Some(artist),
            album_key: Some(album),
            seconds: 180,
        }
    }

    fn on_air(airings: &mut Airings, song: &Candidate, minutes: i64) {
        airings.record(Some(song.id), song.song_key, song.artist_key, song.album_key, at(minutes));
    }

    fn minutes(song: i64, artist: i64, album: i64) -> Rules {
        Rules {
            song: TimeDelta::minutes(song),
            artist: TimeDelta::minutes(artist),
            album: TimeDelta::minutes(album),
            artist_gap: 0,
        }
    }

    /// Everything `mode` may choose at noon.
    fn choices(airings: &Airings, pool: &[Candidate], mode: AutoDjMode, rules: &Rules) -> Vec<u128> {
        let mut chosen: Vec<u128> = (0..200)
            .filter_map(|seed| airings.select(pool, mode, rules, at(0), &mut StdRng::seed_from_u64(seed)))
            .map(|(_, song)| song.id.as_u128())
            .collect();
        chosen.sort_unstable();
        chosen.dedup();
        chosen
    }

    #[test]
    fn separation_is_given_up_from_the_album_to_the_song() {
        let rules = minutes(120, 60, 30);
        let mut airings = Airings::default();
        for (last, minutes) in [
            (song(1, 1, 1, 1), -100),
            (song(2, 2, 2, 2), -90),
            (song(3, 9, 3, 9), -50),
            (song(4, 8, 8, 4), -20),
        ] {
            on_air(&mut airings, &last, minutes);
        }
        let same_song = song(1, 1, 1, 1);
        let same_song_other_file = song(20, 2, 2, 7);
        let same_artist = song(30, 30, 3, 30);
        let same_album = song(40, 40, 40, 4);
        let fresh = song(50, 50, 50, 50);
        let mut pool = vec![same_song_other_file, same_song, same_artist, same_album, fresh];
        for expected in [50, 40, 30, 1] {
            assert_eq!(choices(&airings, &pool, AutoDjMode::Random, &rules), [expected]);
            pool.retain(|song| song.id.as_u128() != expected);
        }
        // Not silence, although only a song from 90 minutes ago is left.
        assert_eq!(choices(&airings, &pool, AutoDjMode::Random, &rules), [20]);
    }

    #[test]
    fn a_rule_ends_exactly_after_its_time() {
        let pool = [song(1, 1, 1, 1), song(2, 2, 2, 2)];
        for (last, allowed) in [(-59, vec![2]), (-60, vec![1, 2])] {
            let mut airings = Airings::default();
            on_air(&mut airings, &song(9, 9, 1, 9), last);
            assert_eq!(choices(&airings, &pool, AutoDjMode::Random, &minutes(0, 60, 0)), allowed);
        }
    }

    #[test]
    fn queued_songs_count_with_the_time_they_will_air() {
        let mut airings = Airings::default();
        // On air again in ten minutes, long after the last time.
        on_air(&mut airings, &song(9, 9, 1, 9), -500);
        airings.queue(&song(9, 9, 1, 9), at(-10));
        let pool = [song(1, 1, 1, 1), song(2, 2, 2, 2)];
        assert_eq!(choices(&airings, &pool, AutoDjMode::Random, &minutes(0, 60, 0)), [2]);
    }

    #[test]
    fn oldest_prefers_what_never_played_and_knows_other_files_of_a_song() {
        let mut airings = Airings::default();
        on_air(&mut airings, &song(1, 1, 1, 1), -300);
        on_air(&mut airings, &song(2, 2, 2, 2), -200);
        on_air(&mut airings, &song(30, 3, 3, 3), -100);
        let off = Rules::default();
        let mut pool = vec![
            song(3, 3, 3, 3),
            song(2, 2, 2, 2),
            song(1, 1, 1, 1),
            song(4, 4, 4, 4),
            song(5, 5, 5, 5),
        ];
        assert_eq!(choices(&airings, &pool, AutoDjMode::Oldest, &off), [4, 5]);
        pool.truncate(3);
        for expected in [1, 2, 3] {
            assert_eq!(choices(&airings, &pool, AutoDjMode::Oldest, &off), [expected]);
            pool.retain(|song| song.id.as_u128() != expected);
        }
    }

    #[test]
    fn ordered_modes_take_the_first_song_that_keeps_the_rules() {
        let mut airings = Airings::default();
        on_air(&mut airings, &song(1, 1, 1, 1), -10);
        let pool = [song(1, 1, 1, 1), song(2, 2, 1, 2), song(3, 3, 3, 3), song(4, 4, 4, 4)];
        assert_eq!(choices(&airings, &pool, AutoDjMode::Sequential, &minutes(0, 60, 0)), [3]);
        assert_eq!(choices(&airings, &pool, AutoDjMode::Sequential, &Rules::default()), [1]);
    }

    #[test]
    fn artist_gap_counts_different_artists() {
        let mut airings = Airings::default();
        for artist in [1, 2, 3, 3, 3] {
            airings.played(&song(artist as u128 + 100, artist + 100, artist, 0));
        }
        let pool = [song(1, 1, 1, 0), song(2, 2, 2, 0), song(3, 3, 3, 0)];
        let gap = |artist_gap| Rules {
            artist_gap,
            ..Rules::default()
        };
        assert_eq!(choices(&airings, &pool, AutoDjMode::Random, &gap(1)), [1, 2]);
        assert_eq!(choices(&airings, &pool, AutoDjMode::Random, &gap(2)), [1]);
        // One artist more than the source has: the rule cannot be kept.
        assert_eq!(choices(&airings, &pool, AutoDjMode::Random, &gap(3)), [1, 2, 3]);
    }

    #[test]
    fn a_short_source_repeats_in_the_order_it_was_queued() {
        let pool = [song(1, 1, 1, 1), song(2, 2, 2, 2), song(3, 3, 3, 3)];
        for mode in [AutoDjMode::Random, AutoDjMode::Shuffle, AutoDjMode::Sequential, AutoDjMode::Oldest] {
            let mut airings = Airings::default();
            for (index, minutes) in [(2, -6), (0, -3), (1, -1)] {
                airings.queue(&pool[index], at(minutes));
            }
            assert_eq!(choices(&airings, &pool, mode, &Rules::default()), [3], "{mode}");
        }
    }
}
