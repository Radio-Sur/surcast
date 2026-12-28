//! Chooses the next song out of a source. No I/O.

use std::cmp::{Ordering, Reverse};
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;

use chrono::{DateTime, TimeDelta, Utc};
use rand::{Rng, RngExt};
use uuid::Uuid;

use crate::scheduling::models::AutoDjMode;
use crate::songs::artists::artists_sql;

/// The texts of a song as hashes, because they are only ever compared: a
/// library of 50 000 songs needs no strings.
#[derive(Debug, sqlx::FromRow)]
pub(super) struct SongKeys {
    title_key: Option<i64>,
    /// In the order of the list, the main artist first.
    artist_keys: Vec<i64>,
    /// The title only, as the songs of a compilation have different artists.
    pub album_key: Option<i64>,
}

impl SongKeys {
    /// Everyone once.
    pub fn artists(&self) -> impl Iterator<Item = i64> + '_ {
        let keys = self.artist_keys.as_slice();
        keys.iter()
            .enumerate()
            .filter(move |(place, key)| !keys[..*place].contains(*key))
            .map(|(_, key)| *key)
    }

    /// The same for every file of one song: its title and its artists, in
    /// whatever order. Songs without artists have none.
    pub fn song_key(&self) -> Option<i64> {
        let title = self.title_key.filter(|_| !self.artist_keys.is_empty())?;
        // A sum does not depend on the order.
        let artists = self.artists().fold(0, i64::wrapping_add);
        let mut hasher = DefaultHasher::new();
        (title, artists).hash(&mut hasher);
        Some(hasher.finish() as i64)
    }
}

#[derive(Debug, sqlx::FromRow)]
pub(super) struct SongRow {
    pub id: Uuid,
    #[sqlx(flatten)]
    pub keys: SongKeys,
    pub seconds: i32,
}

/// Select list for [`SongKeys`], the one place that says when two texts are the
/// same. Empty texts have no key.
pub(super) fn key_columns(table: &str) -> String {
    let key = |text: &str| format!("hashtextextended(lower(btrim({text})), 0)");
    let artists = artists_sql(table);
    // Most songs have one artist, and a subquery for each of them would take
    // most of the time a large library needs.
    format!(
        "CASE WHEN {table}.title <> '' THEN {title} END AS title_key,
         CASE WHEN cardinality({artists}) > 1
              THEN ARRAY(SELECT {name} FROM unnest({artists}) WITH ORDINALITY AS credited(name, place) ORDER BY credited.place)
              ELSE array_remove(ARRAY[{only}], NULL) END AS artist_keys,
         CASE WHEN {table}.album <> '' THEN {album} END AS album_key",
        title = key(&format!("{table}.title")),
        name = key("credited.name"),
        only = key(&format!("({artists})[1]")),
        album = key(&format!("{table}.album")),
    )
}

/// A song that may be chosen, made by [`Airings::candidate`].
#[derive(Clone, Copy, Debug)]
pub(super) struct Candidate {
    pub id: Uuid,
    pub song_key: Option<i64>,
    /// The main artist.
    pub artist_key: Option<i64>,
    /// Everyone behind the main artist.
    pub guests: Guests,
    pub album_key: Option<i64>,
    pub seconds: i32,
}

/// Where the other artists of a song are in [`Airings::guests`].
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Guests {
    start: u32,
    end: u32,
}

impl Guests {
    fn range(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }
}

/// The rules against repeats. Zero switches one off.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Rules {
    pub song: TimeDelta,
    pub artist: TimeDelta,
    pub album: TimeDelta,
    /// A song must not share any artist with an earlier one until songs with
    /// this many different main artists came between them.
    pub artist_gap: usize,
}

/// The most important rule a song would break. Rules are given up in this
/// order when nothing keeps them all.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Breach {
    None,
    Album,
    /// The further back in the list, the sooner it is given up.
    Artist {
        /// Place in the list of the first artist who comes too soon.
        first: Reverse<usize>,
        /// Artists who come too soon.
        count: usize,
        /// The nearest of them.
        heard: Heard,
    },
    Song,
}

impl Breach {
    fn at_any_distance(self) -> Self {
        match self {
            Self::Artist { first, count, .. } => Self::Artist {
                first,
                count,
                heard: Heard::LONG_AGO,
            },
            other => other,
        }
    }

    /// To compare songs of several playlists: how near an artist is heard only
    /// counts for direct neighbours, or it would decide instead of the weights.
    fn between_playlists(self) -> impl Ord {
        let is_neighbour = matches!(self, Self::Artist { heard, .. } if heard.songs_between == Reverse(0));
        (self == Self::Song, is_neighbour, self.at_any_distance())
    }
}

/// Where an artist is heard: the greater, the nearer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Heard {
    /// `usize::MAX` for songs that are not in the queue.
    songs_between: Reverse<usize>,
    /// Only for those.
    at: Option<DateTime<Utc>>,
}

impl Heard {
    const LONG_AGO: Self = Self {
        songs_between: Reverse(usize::MAX),
        at: None,
    };
}

/// The breach of a song, and when it was on air if that counts.
type Rank = (Breach, Option<DateTime<Utc>>);

/// Draws by weight among the proposals that break the least important rule.
/// Weights are positive.
pub(super) fn draw<T>(mut proposals: Vec<(i32, Breach, T)>, rng: &mut impl Rng) -> Option<T> {
    let least = proposals.iter().map(|(_, breach, _)| breach.between_playlists()).min()?;
    proposals.retain(|(_, breach, _)| breach.between_playlists() == least);
    let total: i32 = proposals.iter().map(|(weight, ..)| *weight).sum();
    let mut draw = rng.random_range(0..total);
    proposals.into_iter().find_map(|(weight, _, proposal)| {
        draw -= weight;
        (draw < 0).then_some(proposal)
    })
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
    /// Songs of the queue in its order.
    queue: Vec<Candidate>,
    /// Songs that will follow the next one, in their order.
    waiting: Vec<Candidate>,
    /// The artists behind the main one of every candidate, in one place
    /// because most songs have none.
    guests: Vec<i64>,
}

fn keep_latest<K: Hash + Eq>(times: &mut HashMap<K, DateTime<Utc>>, key: Option<K>, at: DateTime<Utc>) {
    if let Some(key) = key {
        let latest = times.entry(key).or_insert(at);
        *latest = at.max(*latest);
    }
}

impl Airings {
    /// The result is only valid together with these airings.
    pub fn candidate(&mut self, id: Uuid, keys: &SongKeys, seconds: i32) -> Candidate {
        let mut artists = keys.artists();
        let artist_key = artists.next();
        let start = self.guests.len() as u32;
        self.guests.extend(artists);
        Candidate {
            id,
            song_key: keys.song_key(),
            artist_key,
            guests: Guests {
                start,
                end: self.guests.len() as u32,
            },
            album_key: keys.album_key,
            seconds,
        }
    }

    pub fn record(
        &mut self,
        song_id: Option<Uuid>,
        song: Option<i64>,
        artists: impl IntoIterator<Item = i64>,
        album: Option<i64>,
        at: DateTime<Utc>,
    ) {
        keep_latest(&mut self.songs, song_id, at);
        keep_latest(&mut self.titles, song, at);
        for artist in artists {
            keep_latest(&mut self.artists, Some(artist), at);
        }
        keep_latest(&mut self.albums, album, at);
    }

    /// A song of the queue. Songs come in the order of the queue.
    pub fn queue(&mut self, song: &Candidate, at: DateTime<Utc>) {
        self.record(Some(song.id), song.song_key, song.artist_key, song.album_key, at);
        for guest in &self.guests[song.guests.range()] {
            keep_latest(&mut self.artists, Some(*guest), at);
        }
        self.queued.insert(song.id);
        self.queue.push(*song);
    }

    /// A song of the queue that has already played.
    pub fn played(&mut self, song: &Candidate) {
        self.queue.push(*song);
    }

    /// A song that will follow the next one, `after` the time that one starts.
    /// To be queued once the next one is.
    pub fn wait(&mut self, song: &Candidate, after: TimeDelta, rules: &Rules, at: DateTime<Utc>) {
        let artists: Vec<i64> = if after < rules.artist {
            self.artists_of(song).collect()
        } else {
            Vec::new()
        };
        let album = song.album_key.filter(|_| after < rules.album);
        self.record(Some(song.id), song.song_key, artists, album, at);
        self.exclude(song.id);
        self.waiting.push(*song);
    }

    pub fn stop_waiting(&mut self) {
        self.waiting.clear();
    }

    /// Keeps a song from being chosen while there are others.
    pub fn exclude(&mut self, song_id: Uuid) {
        self.queued.insert(song_id);
    }

    fn last(&self, song: &Candidate) -> Option<DateTime<Utc>> {
        let by_title = song.song_key.and_then(|key| self.titles.get(&key));
        self.songs.get(&song.id).max(by_title).copied()
    }

    /// The main artist first.
    fn artists_of(&self, song: &Candidate) -> impl Iterator<Item = i64> + '_ {
        let guests = &self.guests[song.guests.range()];
        song.artist_key.into_iter().chain(guests.iter().copied())
    }

    /// Everyone who would come too soon at `airs_at`.
    fn blocked_artists(&self, rules: &Rules, airs_at: DateTime<Utc>) -> HashMap<i64, Heard> {
        let mut blocked = HashMap::new();
        if rules.artist > TimeDelta::zero() {
            for (artist, last) in &self.artists {
                if airs_at - *last < rules.artist {
                    let heard = Heard {
                        at: Some(*last),
                        ..Heard::LONG_AGO
                    };
                    blocked.insert(*artist, heard);
                }
            }
        }
        self.block_nearest(self.queue.iter().rev(), rules.artist_gap, &mut blocked);
        self.block_nearest(self.waiting.iter(), rules.artist_gap, &mut blocked);
        blocked
    }

    /// Adds who is heard within the gap, and how near everyone blocked is.
    /// `songs` begin with the neighbour of the next one.
    fn block_nearest<'a>(&self, songs: impl Iterator<Item = &'a Candidate>, gap: usize, blocked: &mut HashMap<i64, Heard>) {
        let mut between: Vec<i64> = Vec::new();
        for (songs_between, song) in songs.enumerate() {
            let heard = Heard {
                songs_between: Reverse(songs_between),
                at: None,
            };
            let in_gap = between.len() < gap;
            for artist in self.artists_of(song) {
                if let Some(nearest) = blocked.get_mut(&artist) {
                    *nearest = heard.max(*nearest);
                } else if in_gap {
                    blocked.insert(artist, heard);
                }
            }
            if let Some(main) = song.artist_key.filter(|artist| !between.contains(artist)) {
                between.push(main);
            }
        }
    }

    /// `best` is the breach to beat: a song that cannot is not looked at to
    /// the end.
    fn breach(
        &self,
        song: &Candidate,
        rules: &Rules,
        blocked: &HashMap<i64, Heard>,
        airs_at: DateTime<Utc>,
        best: Option<Breach>,
    ) -> Breach {
        let too_soon = |last: Option<&DateTime<Utc>>, separation: TimeDelta| {
            separation > TimeDelta::zero() && last.is_some_and(|last| airs_at - *last < separation)
        };
        if self.queued.contains(&song.id) || too_soon(self.last(song).as_ref(), rules.song) {
            return Breach::Song;
        }
        let artists = self.artists_of(song).enumerate();
        let mut conflicts = artists.filter_map(|(place, artist)| blocked.get(&artist).map(|heard| (place, *heard)));
        if let Some((place, heard)) = conflicts.next() {
            let breach = |count, heard| Breach::Artist {
                first: Reverse(place),
                count,
                heard,
            };
            if best.is_some_and(|best| best < breach(1, Heard::LONG_AGO)) {
                return breach(1, heard);
            }
            let (count, nearest) = conflicts.fold((1, heard), |(count, nearest), (_, heard)| (count + 1, nearest.max(heard)));
            return breach(count, nearest);
        }
        if song.album_key.is_some_and(|key| too_soon(self.albums.get(&key), rules.album)) {
            Breach::Album
        } else {
            Breach::None
        }
    }

    /// The rule one given song would break at `airs_at`.
    pub fn check(&self, song: &Candidate, rules: &Rules, airs_at: DateTime<Utc>) -> Breach {
        self.breach(song, rules, &self.blocked_artists(rules, airs_at), airs_at, None)
    }

    /// The song of `pool` that breaks the least important rule, by `mode`
    /// among equal ones. When even the song itself has to be repeated too
    /// soon, it is the one that was on air longest ago. The modes with an
    /// order, for which the pool is in that order, do not ask how near an artist
    /// is heard.
    pub fn select<'a>(
        &self,
        pool: impl IntoIterator<Item = &'a Candidate>,
        mode: AutoDjMode,
        rules: &Rules,
        airs_at: DateTime<Utc>,
        rng: &mut impl Rng,
    ) -> Option<(Breach, Candidate)> {
        let blocked = self.blocked_artists(rules, airs_at);
        let first_wins = matches!(mode, AutoDjMode::Sequential | AutoDjMode::Reverse);
        let mut best: Option<(Rank, Breach, &Candidate)> = None;
        let mut equal = 0u32;
        for song in pool {
            let to_beat = best.map(|((breach, _), ..)| breach);
            let breach = self.breach(song, rules, &blocked, airs_at, to_beat);
            let last = (breach == Breach::Song || mode == AutoDjMode::Oldest)
                .then(|| self.last(song))
                .flatten();
            let rank = (if first_wins { breach.at_any_distance() } else { breach }, last);
            match best.as_ref().map_or(Ordering::Less, |(best, ..)| rank.cmp(best)) {
                Ordering::Greater => {}
                Ordering::Less => {
                    best = Some((rank, breach, song));
                    equal = 1;
                    if first_wins && breach == Breach::None {
                        break;
                    }
                }
                Ordering::Equal => {
                    equal += 1;
                    if !first_wins && rng.random_range(0..equal) == 0 {
                        best = Some((rank, breach, song));
                    }
                }
            }
        }
        best.map(|(_, breach, song)| (breach, *song))
    }
}

#[cfg(test)]
mod tests {
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    use super::*;

    const MODES: [AutoDjMode; 5] = [
        AutoDjMode::Random,
        AutoDjMode::Shuffle,
        AutoDjMode::Oldest,
        AutoDjMode::Sequential,
        AutoDjMode::Reverse,
    ];

    const NOON: i64 = 1_767_787_200;

    fn at(minutes: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(NOON + minutes * 60, 0).unwrap()
    }

    fn song(id: u128, title: i64, artist: i64, album: i64) -> Candidate {
        Candidate {
            id: Uuid::from_u128(id),
            song_key: Some(title),
            artist_key: Some(artist),
            guests: Guests::default(),
            album_key: Some(album),
            seconds: 180,
        }
    }

    fn keys(title: i64, artists: &[i64]) -> SongKeys {
        SongKeys {
            title_key: Some(title),
            artist_keys: artists.to_vec(),
            album_key: None,
        }
    }

    /// A song with a title of its own.
    fn credited(airings: &mut Airings, id: u128, artists: &[i64]) -> Candidate {
        airings.candidate(Uuid::from_u128(id), &keys(id as i64, artists), 180)
    }

    fn artists_on_air(airings: &mut Airings, artists: &[i64], minutes: i64) {
        airings.record(None, None, artists.iter().copied(), None, at(minutes));
    }

    fn gap(artist_gap: usize) -> Rules {
        Rules {
            artist_gap,
            ..Rules::default()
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
        assert_eq!(choices(&airings, &pool, AutoDjMode::Random, &gap(1)), [1, 2]);
        assert_eq!(choices(&airings, &pool, AutoDjMode::Random, &gap(2)), [1]);
        // One artist more than the source has: the rule cannot be kept, so it
        // is the one from longest ago.
        assert_eq!(choices(&airings, &pool, AutoDjMode::Random, &gap(3)), [1]);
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

    #[test]
    fn a_song_shares_an_artist_whatever_their_places() {
        for (before, after) in [(vec![1], vec![2, 1]), (vec![2, 1], vec![1]), (vec![2, 3, 1], vec![4, 1])] {
            for rules in [minutes(0, 60, 0), gap(1)] {
                let mut airings = Airings::default();
                let queued = credited(&mut airings, 9, &before);
                airings.queue(&queued, at(-3));
                let pool = [credited(&mut airings, 1, &after), credited(&mut airings, 2, &[8, 7])];
                for mode in MODES {
                    assert_eq!(choices(&airings, &pool, mode, &rules), [2], "{before:?} {after:?} {mode}");
                }
            }
        }
    }

    #[test]
    fn the_main_artist_is_kept_apart_longest() {
        for rules in [minutes(0, 60, 0), gap(1)] {
            for mode in MODES {
                let mut airings = Airings::default();
                let queued = credited(&mut airings, 9, &[1]);
                airings.queue(&queued, at(-3));
                let mut pool = vec![
                    credited(&mut airings, 1, &[1, 5, 6]),
                    credited(&mut airings, 2, &[5, 1, 6]),
                    credited(&mut airings, 3, &[5, 6, 1]),
                ];
                for expected in [3, 2, 1] {
                    assert_eq!(choices(&airings, &pool, mode, &rules), [expected], "{mode}");
                    pool.retain(|song| song.id.as_u128() != expected);
                }
            }
        }
    }

    #[test]
    fn two_artists_alternate_when_the_rule_cannot_be_kept() {
        for rules in [minutes(0, 600, 0), gap(5)] {
            for mode in [AutoDjMode::Random, AutoDjMode::Shuffle, AutoDjMode::Oldest] {
                for seed in 0..50 {
                    let mut rng = StdRng::seed_from_u64(seed);
                    let mut airings = Airings::default();
                    let pool: Vec<Candidate> = (0..12).map(|id| credited(&mut airings, id, &[id as i64 % 2])).collect();
                    let mut artists = Vec::new();
                    for turn in 0..12 {
                        let (_, song) = airings.select(&pool, mode, &rules, at(turn * 3), &mut rng).unwrap();
                        airings.queue(&song, at(turn * 3));
                        artists.push(song.artist_key);
                    }
                    assert!(artists.windows(2).all(|pair| pair[0] != pair[1]), "{mode}: {artists:?}");
                }
            }
        }
    }

    #[test]
    fn ordered_modes_keep_their_order_when_the_rule_cannot_be_kept() {
        for rules in [minutes(0, 600, 0), gap(5)] {
            let mut airings = Airings::default();
            for (id, artist, minutes) in [(8, 2, -6), (9, 1, -3)] {
                let song = credited(&mut airings, id, &[artist]);
                airings.queue(&song, at(minutes));
            }
            let pool = [credited(&mut airings, 1, &[1]), credited(&mut airings, 2, &[2])];
            for mode in MODES {
                let expected = if matches!(mode, AutoDjMode::Sequential | AutoDjMode::Reverse) {
                    1
                } else {
                    2
                };
                assert_eq!(choices(&airings, &pool, mode, &rules), [expected], "{mode}");
            }
        }
    }

    #[test]
    fn the_nearest_of_several_conflicts_decides_after_place_and_number() {
        let rules = minutes(0, 60, 0);
        let mut airings = Airings::default();
        for (artist, minutes) in [(1, -50), (2, -40), (3, -30), (4, -5)] {
            artists_on_air(&mut airings, &[artist], minutes);
        }
        let pool = [credited(&mut airings, 1, &[1, 4]), credited(&mut airings, 2, &[2, 3])];
        assert_eq!(choices(&airings, &pool, AutoDjMode::Random, &rules), [2]);
        // Fewer conflicts win, however near.
        let pool = [credited(&mut airings, 3, &[4]), credited(&mut airings, 4, &[1, 2])];
        assert_eq!(choices(&airings, &pool, AutoDjMode::Random, &rules), [3]);
    }

    #[test]
    fn a_song_put_before_waiting_ones_fits_between_its_neighbours() {
        for (rules, after, expected) in [
            (gap(1), 0, vec![3]),
            (minutes(0, 60, 0), 0, vec![3]),
            // By then the hour is over.
            (minutes(0, 60, 0), 60, vec![2, 3]),
        ] {
            let mut airings = Airings::default();
            let on_air = credited(&mut airings, 8, &[1]);
            airings.queue(&on_air, at(-3));
            let waiting = credited(&mut airings, 9, &[2]);
            airings.wait(&waiting, TimeDelta::minutes(after), &rules, at(after));
            let pool = [
                credited(&mut airings, 1, &[1]),
                credited(&mut airings, 2, &[2]),
                credited(&mut airings, 3, &[3]),
            ];
            assert_eq!(choices(&airings, &pool, AutoDjMode::Random, &rules), expected);
        }
    }

    /// Which of two playlists each of `turns` songs came from. `artists` are
    /// those of a playlist, one song each. No rule can be kept for long.
    fn mixed(weights: [i32; 2], artists: [&[i64]; 2], mode: AutoDjMode, rules: &Rules, turns: i64) -> Vec<usize> {
        let mut rng = StdRng::seed_from_u64(7);
        let mut airings = Airings::default();
        let mut playlists = artists.map(|artists| -> Vec<Candidate> {
            artists
                .iter()
                .map(|artist| credited(&mut airings, *artist as u128, &[*artist]))
                .collect()
        });
        let mut chosen = Vec::new();
        for turn in 0..turns {
            let now = at(turn * 3);
            let mut proposals = Vec::new();
            for (index, playlist) in playlists.iter().enumerate() {
                let (breach, song) = airings.select(playlist, mode, rules, now, &mut rng).unwrap();
                proposals.push((weights[index], breach, (index, song)));
            }
            let (index, song) = draw(proposals, &mut rng).unwrap();
            airings.record(None, None, song.artist_key, None, now);
            airings.played(&song);
            // An ordered playlist goes on behind its song.
            let place = playlists[index].iter().position(|other| other.id == song.id).unwrap();
            playlists[index].rotate_left(place + 1);
            chosen.push(index);
        }
        chosen
    }

    #[test]
    fn weights_decide_while_every_playlist_breaks_the_rule() {
        for rules in [minutes(0, 100_000, 0), gap(1000)] {
            for mode in [AutoDjMode::Random, AutoDjMode::Sequential] {
                let chosen = mixed([9, 1], [&[1, 2, 3, 4, 5], &[6, 7, 8, 9, 10]], mode, &rules, 610);
                // Until then there were artists nobody had heard.
                let heavy = chosen[10..].iter().filter(|index| **index == 0).count();
                assert!((480..=580).contains(&heavy), "{mode}: {heavy} of 600");
            }
        }
    }

    #[test]
    fn weights_never_put_an_artist_next_to_itself() {
        for rules in [minutes(0, 100_000, 0), gap(1000)] {
            for mode in [AutoDjMode::Random, AutoDjMode::Sequential] {
                let chosen = mixed([9, 1], [&[1], &[2]], mode, &rules, 50);
                assert!(chosen.windows(2).all(|pair| pair[0] != pair[1]), "{mode}: {chosen:?}");
            }
        }
    }

    #[test]
    fn a_neighbour_loses_whatever_its_place_but_not_against_the_same_song() {
        let artist = |place, songs_between| Breach::Artist {
            first: Reverse(place),
            count: 1,
            heard: Heard {
                songs_between: Reverse(songs_between),
                at: None,
            },
        };
        for (worse, better) in [
            (artist(2, 0), artist(0, 1)),
            (artist(0, 5), artist(1, 1)),
            (Breach::Song, artist(0, 0)),
            (artist(1, 9), Breach::Album),
        ] {
            for seed in 0..50 {
                let proposals = vec![(1000, worse, "worse"), (1, better, "better")];
                assert_eq!(
                    draw(proposals, &mut StdRng::seed_from_u64(seed)),
                    Some("better"),
                    "{worse:?} {better:?}"
                );
            }
        }
        assert_eq!(draw::<()>(Vec::new(), &mut StdRng::seed_from_u64(0)), None);
    }

    #[test]
    fn fewer_conflicts_win_at_the_same_place_only() {
        let rules = minutes(0, 60, 0);
        let mut airings = Airings::default();
        artists_on_air(&mut airings, &[1, 2], -10);
        for (worse, better) in [
            (vec![1, 2], vec![1, 9]),
            (vec![8, 1, 2], vec![8, 1, 9]),
            // The place counts more than the number.
            (vec![1, 9], vec![9, 1, 2]),
        ] {
            let mut pool = [credited(&mut airings, 1, &worse), credited(&mut airings, 2, &better)];
            for _ in 0..2 {
                for mode in MODES {
                    assert_eq!(choices(&airings, &pool, mode, &rules), [2], "{worse:?} {better:?} {mode}");
                }
                pool.reverse();
            }
        }
        // Nothing is left to tell them apart but the mode.
        let pool = [credited(&mut airings, 1, &[1, 8]), credited(&mut airings, 2, &[2, 9, 7])];
        assert_eq!(choices(&airings, &pool, AutoDjMode::Random, &rules), [1, 2]);
        assert_eq!(choices(&airings, &pool, AutoDjMode::Sequential, &rules), [1]);
    }

    #[test]
    fn any_artist_counts_more_than_the_album_and_less_than_the_song() {
        let rules = minutes(60, 60, 60);
        let mut airings = Airings::default();
        on_air(&mut airings, &song(9, 9, 1, 4), -10);
        let same_song = song(9, 9, 1, 4);
        let guest = credited(&mut airings, 2, &[7, 8, 1]);
        let same_album = song(3, 3, 3, 4);
        assert_eq!(choices(&airings, &[same_song, guest, same_album], AutoDjMode::Random, &rules), [3]);
        assert_eq!(choices(&airings, &[same_song, guest], AutoDjMode::Random, &rules), [2]);
        assert_eq!(
            airings.check(&guest, &rules, at(0)),
            Breach::Artist {
                first: Reverse(2),
                count: 1,
                heard: Heard {
                    at: Some(at(-10)),
                    ..Heard::LONG_AGO
                },
            }
        );
    }

    #[test]
    fn artist_gap_counts_main_artists_and_compares_all() {
        let mut airings = Airings::default();
        for (id, artists) in [(101, vec![1, 9]), (102, vec![1]), (103, vec![2, 3, 4, 5, 6]), (104, vec![])] {
            let song = credited(&mut airings, id, &artists);
            airings.played(&song);
        }
        let pool = [
            credited(&mut airings, 1, &[1]),
            credited(&mut airings, 2, &[8, 6]),
            credited(&mut airings, 3, &[9]),
            credited(&mut airings, 4, &[7]),
        ];
        // Five artists are one step, and a song without artists is none.
        assert_eq!(choices(&airings, &pool, AutoDjMode::Random, &gap(1)), [1, 3, 4]);
        // Two main artists came after the first song, so its guest is free.
        assert_eq!(choices(&airings, &pool, AutoDjMode::Random, &gap(2)), [3, 4]);
        assert_eq!(choices(&airings, &pool, AutoDjMode::Random, &gap(3)), [4]);
    }

    #[test]
    fn a_song_is_its_title_and_its_artists_in_any_order() {
        let key = keys(1, &[10, 20]).song_key();
        assert!(key.is_some());
        assert_eq!(key, keys(1, &[20, 10]).song_key());
        assert_eq!(key, keys(1, &[20, 10, 20]).song_key());
        for other in [keys(2, &[10, 20]), keys(1, &[10]), keys(1, &[20]), keys(1, &[10, 30])] {
            assert_ne!(key, other.song_key());
        }

        let mut airings = Airings::default();
        airings.record(None, key, None, None, at(-50));
        let pool = [
            airings.candidate(Uuid::from_u128(1), &keys(1, &[20, 10]), 180),
            airings.candidate(Uuid::from_u128(2), &keys(2, &[20, 10]), 180),
        ];
        for mode in MODES {
            assert_eq!(choices(&airings, &pool, mode, &minutes(60, 0, 0)), [2], "{mode}");
        }
    }

    #[test]
    fn an_artist_listed_twice_counts_once() {
        let rules = minutes(0, 60, 0);
        let mut airings = Airings::default();
        artists_on_air(&mut airings, &[1], -10);
        let pool = [credited(&mut airings, 1, &[5, 1, 1]), credited(&mut airings, 2, &[5, 1, 8])];
        assert_eq!(choices(&airings, &pool, AutoDjMode::Random, &rules), [1, 2]);
        // The second mention does not push others back either.
        let pool = [credited(&mut airings, 3, &[5, 5, 1]), credited(&mut airings, 4, &[5, 6, 1])];
        assert_eq!(choices(&airings, &pool, AutoDjMode::Random, &rules), [4]);
    }

    #[test]
    fn songs_without_artists_have_nothing_in_common() {
        assert_eq!(keys(1, &[]).song_key(), None);
        let mut airings = Airings::default();
        let queued = airings.candidate(Uuid::from_u128(9), &keys(1, &[]), 180);
        airings.queue(&queued, at(-3));
        let same_title = airings.candidate(Uuid::from_u128(1), &keys(1, &[]), 180);
        let rules = Rules {
            artist_gap: 5,
            ..minutes(60, 60, 60)
        };
        assert_eq!(airings.check(&same_title, &rules, at(0)), Breach::None);
    }

    #[test]
    fn a_large_pool_is_compared_with_a_long_history() {
        const ON_AIR: i64 = 20_000;
        let rules = Rules {
            artist_gap: 1000,
            ..minutes(60, 60, 0)
        };
        let mut airings = Airings::default();
        for artist in 0..ON_AIR {
            artists_on_air(&mut airings, &[artist], -10);
        }
        // The main artist of all of them was on air.
        let mut pool: Vec<Candidate> = (0..50_000)
            .map(|id| credited(&mut airings, id as u128, &[id % ON_AIR, id * 7 % ON_AIR, ON_AIR + id]))
            .collect();
        // One each that is free, and that repeats its second artist.
        pool[30_000] = credited(&mut airings, 100_000, &[100_000, 100_001]);
        pool[20_000] = credited(&mut airings, 100_002, &[100_002, 5]);
        for mode in MODES {
            let mut pool = pool.clone();
            for expected in [100_000, 100_002] {
                let mut rng = StdRng::seed_from_u64(1);
                let (_, song) = airings.select(&pool, mode, &rules, at(0), &mut rng).unwrap();
                assert_eq!(song.id.as_u128(), expected, "{mode}");
                pool.retain(|song| song.id.as_u128() != expected);
            }
        }
    }
}
