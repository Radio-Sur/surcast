//! Chooses the songs for an emergency. Works from memory: when they are
//! needed, neither the database nor the playout pipeline may be there.

use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Local, NaiveDate};
use rand::seq::SliceRandom;
use sqlx::PgPool;
use tokio::sync::{mpsc, watch, Notify};
use tokio::task::AbortHandle;
use tokio::time::Instant;
use uuid::Uuid;

use super::models::EmergencySong;
use super::repository;
use crate::broadcast::emergency::Demand;
use crate::broadcast::engine::ProgramEngine;
use crate::scheduling::validity::air_date;

/// How often the songs are read again: playlists, files and cue points change.
const REFRESH: Duration = Duration::from_secs(5 * 60);
/// The same after a failure. What is known stays in use.
const REFRESH_AGAIN: Duration = Duration::from_secs(30);
/// How much later than expected a song may begin: it is asked for a little
/// ahead, and decoders can be behind.
const DELAY: Duration = Duration::from_secs(10);

struct Pace {
    /// At least this long from one song to the next, so that broken and very
    /// short files do not keep the server busy.
    between: Duration,
    /// How long to wait once every song has turned out to be broken, or while
    /// none is valid.
    after_all_failed: Duration,
}

const PACE: Pace = Pace {
    between: Duration::from_secs(1),
    after_all_failed: Duration::from_secs(30),
};

type Songs = Arc<Vec<EmergencySong>>;

/// The part of [`ProgramEngine`] needed here.
trait Deck: Sync {
    /// Whether the song could be handed over.
    fn supply(&self, song: EmergencySong) -> bool;
}

impl Deck for ProgramEngine {
    fn supply(&self, song: EmergencySong) -> bool {
        let supplied = self.supply_emergency(song.track, song.source);
        if let Err(error) = &supplied {
            tracing::error!(%error, "cannot start to decode a song for an emergency");
        }
        supplied.is_ok()
    }
}

/// Keeps one started station supplied, until it is stopped or dropped.
pub(crate) struct Supply {
    changed: Arc<Notify>,
    task: AbortHandle,
}

impl Supply {
    pub fn start(engine: Arc<ProgramEngine>, db: PgPool, station_id: Uuid, music_dir: String) -> Self {
        let changed = Arc::new(Notify::new());
        let (demands, demanded) = mpsc::unbounded_channel();
        engine.attach_emergency(demands);
        let task = tokio::spawn({
            let changed = changed.clone();
            async move {
                let (sender, songs) = watch::channel(Songs::default());
                tokio::join!(
                    refresh(&engine, &db, station_id, &music_dir, &changed, sender),
                    serve(&*engine, demanded, songs, PACE, Local::now),
                );
            }
        });
        Self {
            changed,
            task: task.abort_handle(),
        }
    }

    /// Reads the setting and the songs again.
    pub fn refresh(&self) {
        self.changed.notify_one();
    }

    pub fn stop(&self) {
        self.task.abort();
    }
}

impl Drop for Supply {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn refresh(engine: &ProgramEngine, db: &PgPool, station_id: Uuid, music_dir: &str, changed: &Notify, known: watch::Sender<Songs>) {
    loop {
        let wait = match repository::find_standby(db, station_id, music_dir).await {
            Ok(standby) => {
                known.send_if_modified(|known| {
                    let is_new = **known != standby.songs;
                    if is_new {
                        *known = Arc::new(standby.songs);
                    }
                    is_new
                });
                engine.configure_emergency(standby.after);
                REFRESH
            }
            Err(error) => {
                tracing::warn!(%station_id, %error, "could not refresh the songs for an emergency");
                REFRESH_AGAIN
            }
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = changed.notified() => {}
        }
    }
}

/// Answers every demand with one song that is valid when it is heard. Files that
/// are missing are passed over here; the mixer reports those that cannot be
/// decoded.
async fn serve(
    deck: &dyn Deck,
    mut demands: mpsc::UnboundedReceiver<Demand>,
    mut songs: watch::Receiver<Songs>,
    pace: Pace,
    clock: impl Fn() -> DateTime<Local>,
) {
    let mut shuffle = Shuffle::default();
    // In a row.
    let mut failures = 0;
    let mut not_before = Instant::now();
    // How long the song supplied last is heard.
    let mut length = Duration::ZERO;
    let mut free_at = clock();
    while let Some(demand) = demands.recv().await {
        match demand {
            Demand::Song => {
                failures = 0;
                // The next song is asked for when the one before begins. If that
                // one was cut short, this one is heard earlier.
                free_at = clock() + length;
            }
            Demand::Replacement => failures += 1,
        }
        loop {
            let known = songs.borrow_and_update().clone();
            let now = clock();
            // It must be valid whenever it begins, now or after the one before.
            let days = air_date(now)..=air_date(now.max(free_at) + DELAY);
            let valid = known.iter().filter(|song| song.is_valid_on(&days)).count();
            if failures >= valid {
                if valid > 0 {
                    tracing::error!("none of the songs for an emergency can be played");
                }
                failures = 0;
                tokio::select! {
                    () = tokio::time::sleep(pace.after_all_failed) => {}
                    changed = songs.changed() => if changed.is_err() {
                        return;
                    },
                }
                continue;
            }
            let Some(song) = shuffle.next(&known, &days) else { continue };
            if !is_there(&song.source.path).await {
                tracing::warn!(path = %song.source.path.display(), "a song for an emergency is missing");
                failures += 1;
                continue;
            }
            tokio::time::sleep_until(not_before).await;
            not_before = Instant::now() + pace.between;
            let song_length = song.length();
            if deck.supply(song) {
                length = song_length;
                break;
            }
            failures += 1;
        }
    }
}

async fn is_there(path: &Path) -> bool {
    tokio::fs::try_exists(path).await.unwrap_or(false)
}

/// Plays every valid song once before any is repeated, in a new order every time.
#[derive(Default)]
struct Shuffle {
    songs: Songs,
    /// Indexes of those that are still to come, the next one last.
    left: Vec<usize>,
    last: Option<Uuid>,
}

impl Shuffle {
    /// `None` when no song is valid on these days.
    fn next(&mut self, songs: &Songs, days: &RangeInclusive<NaiveDate>) -> Option<EmergencySong> {
        if !Arc::ptr_eq(&self.songs, songs) {
            self.songs = songs.clone();
            self.left.clear();
        }
        let is_valid = |index: &usize| songs[*index].is_valid_on(days);
        // The days may have changed since the round began.
        self.left.retain(is_valid);
        if self.left.is_empty() {
            self.left.extend((0..songs.len()).filter(is_valid));
            self.left.shuffle(&mut rand::rng());
            // Not the same song twice in a row.
            if self.left.last().is_some_and(|index| Some(songs[*index].track.song_id) == self.last) {
                let last = self.left.len() - 1;
                self.left.swap(0, last);
            }
        }
        let song = songs[self.left.pop()?].clone();
        self.last = Some(song.track.song_id);
        Some(song)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::sync::Mutex;

    use chrono::TimeZone;

    use super::*;
    use crate::broadcast::clip::ClipSource;
    use crate::broadcast::emergency::EmergencyTrack;
    use crate::scheduling::validity::Validity;

    fn day(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 6, day).unwrap()
    }

    fn on(date: u32) -> RangeInclusive<NaiveDate> {
        day(date)..=day(date)
    }

    fn at(date: u32, hour: u32, minute: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 6, date, hour, minute, 0).unwrap()
    }

    fn noon(date: u32) -> DateTime<Local> {
        at(date, 12, 0)
    }

    fn song(path: PathBuf) -> EmergencySong {
        EmergencySong {
            track: Arc::new(EmergencyTrack {
                song_id: Uuid::new_v4(),
                title: path.to_string_lossy().into_owned(),
                artist: String::new(),
                artists: Vec::new(),
                album: String::new(),
                duration: 1,
                has_cover: false,
            }),
            source: ClipSource {
                path,
                start: Duration::ZERO,
                length: Duration::from_secs(1),
                gain: 1.0,
            },
            validity: Validity::default(),
        }
    }

    /// Valid until the first of the month.
    fn ending_song(path: PathBuf) -> EmergencySong {
        EmergencySong {
            validity: Validity {
                valid_from: None,
                valid_until: Some(day(1)),
            },
            ..song(path)
        }
    }

    fn songs(count: usize) -> Songs {
        Arc::new((0..count).map(|index| song(PathBuf::from(index.to_string()))).collect())
    }

    #[test]
    fn every_song_plays_once_before_any_is_repeated() {
        let known = songs(5);
        let mut shuffle = Shuffle::default();
        let mut previous = None;
        for _ in 0..50 {
            let round: Vec<Uuid> = (0..5).map(|_| shuffle.next(&known, &on(1)).unwrap().track.song_id).collect();
            assert_eq!(round.iter().collect::<HashSet<_>>().len(), 5);
            assert_ne!(previous, round.first().copied(), "twice in a row");
            previous = round.last().copied();
        }
    }

    #[test]
    fn one_song_repeats_and_none_gives_nothing() {
        let mut shuffle = Shuffle::default();
        assert!(shuffle.next(&songs(0), &on(1)).is_none());
        let only = songs(1);
        for _ in 0..3 {
            assert_eq!(shuffle.next(&only, &on(1)).as_ref(), only.first());
        }
        // The playlist changed.
        let other = songs(1);
        assert_eq!(shuffle.next(&other, &on(1)).as_ref(), other.first());
    }

    #[test]
    fn a_song_that_expires_in_memory_is_passed_over_from_the_next_day_on() {
        let ending = ending_song("ending".into());
        let known = Arc::new(vec![ending.clone(), song("a".into()), song("b".into())]);
        // The order is random.
        for _ in 0..20 {
            let mut shuffle = Shuffle::default();
            let mut next = |date| shuffle.next(&known, &on(date)).unwrap().track.song_id;
            let round: HashSet<Uuid> = (0..3).map(|_| next(1)).collect();
            assert!(round.contains(&ending.track.song_id), "its last day");
            // Midnight comes in the middle of a round.
            next(1);
            for _ in 0..6 {
                assert_ne!(next(2), ending.track.song_id);
            }
        }

        let only = Arc::new(vec![ending]);
        let mut shuffle = Shuffle::default();
        assert!(shuffle.next(&only, &on(1)).is_some());
        assert!(shuffle.next(&only, &on(2)).is_none());
    }

    /// Answers every song with the same demand.
    struct FakeDeck {
        supplied: Mutex<Vec<PathBuf>>,
        demands: mpsc::UnboundedSender<Demand>,
        answer: Demand,
    }

    impl Deck for FakeDeck {
        fn supply(&self, song: EmergencySong) -> bool {
            self.supplied.lock().unwrap().push(song.source.path);
            self.demands.send(self.answer).unwrap();
            true
        }
    }

    impl FakeDeck {
        /// What is tried in this time when every song is broken.
        async fn tried(songs: watch::Receiver<Songs>, pace: Pace, during: Duration, clock: impl Fn() -> DateTime<Local>) -> Vec<PathBuf> {
            Self::supplied(Demand::Replacement, songs, pace, during, clock).await
        }

        /// What is supplied in this time, with a demand at its beginning.
        async fn supplied(
            answer: Demand,
            songs: watch::Receiver<Songs>,
            pace: Pace,
            during: Duration,
            clock: impl Fn() -> DateTime<Local>,
        ) -> Vec<PathBuf> {
            let (demands, demanded) = mpsc::unbounded_channel();
            demands.send(Demand::Song).unwrap();
            let deck = Self {
                supplied: Mutex::default(),
                demands,
                answer,
            };
            let _ = tokio::time::timeout(during, serve(&deck, demanded, songs, pace, clock)).await;
            deck.supplied.into_inner().unwrap()
        }
    }

    #[tokio::test]
    async fn broken_songs_are_tried_at_a_steady_pace_and_then_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut known: Vec<_> = (0..3).map(|index| song(dir.path().join(index.to_string()))).collect();
        for song in &known {
            std::fs::write(&song.source.path, "not audio").unwrap();
        }
        // Never gets to the decoder.
        let missing = song(dir.path().join("missing"));
        known.push(missing.clone());
        let (_sender, songs) = watch::channel(Arc::new(known));

        let slow = || Pace {
            between: Duration::from_millis(100),
            after_all_failed: Duration::from_secs(60),
        };
        let started = Instant::now();
        let tried = FakeDeck::tried(songs.clone(), slow(), Duration::from_millis(150), || noon(1)).await;
        assert!((1..=2).contains(&tried.len()), "one after the other: {tried:?}");
        let tried = FakeDeck::tried(songs.clone(), slow(), Duration::from_secs(1), || noon(1)).await;
        assert!(started.elapsed() >= Duration::from_secs(1));
        assert_eq!(tried.iter().collect::<HashSet<_>>().len(), 3, "each one: {tried:?}");
        assert!(tried.len() <= 4 && !tried.contains(&missing.source.path), "{tried:?}");

        // It never gives up for good.
        let quick = Pace {
            between: Duration::from_millis(10),
            after_all_failed: Duration::from_millis(50),
        };
        let tried = FakeDeck::tried(songs, quick, Duration::from_secs(1), || noon(1)).await;
        assert!((6..=60).contains(&tried.len()), "{} attempts", tried.len());
    }

    #[tokio::test]
    async fn an_empty_playlist_is_waited_for() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let (sender, songs) = watch::channel(Songs::default());
        let pace = Pace {
            between: Duration::ZERO,
            after_all_failed: Duration::from_secs(60),
        };
        let added = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            sender.send_replace(Arc::new(vec![song(file.path().into())]));
        };
        let (tried, ()) = tokio::join!(FakeDeck::tried(songs, pace, Duration::from_millis(500), || noon(1)), added);
        assert_eq!(tried, [file.path()], "as soon as there is a song, and not again and again");
    }

    #[tokio::test]
    async fn an_expired_song_is_passed_over() {
        let (expired, valid) = (tempfile::NamedTempFile::new().unwrap(), tempfile::NamedTempFile::new().unwrap());
        let known = vec![ending_song(expired.path().into()), song(valid.path().into())];
        let (_sender, songs) = watch::channel(Arc::new(known));
        let pace = Pace {
            between: Duration::ZERO,
            after_all_failed: Duration::from_secs(60),
        };
        let tried = FakeDeck::tried(songs, pace, Duration::from_millis(500), || noon(2)).await;
        assert_eq!(tried, [valid.path()], "the expired one does not count as one that is left to try");
    }

    #[tokio::test]
    async fn a_song_chosen_before_midnight_is_valid_when_it_is_heard_after_it() {
        let files = [(); 3].map(|()| tempfile::NamedTempFile::new().unwrap());
        let [mut ending, mut always, mut coming] = [0, 1, 2].map(|index: usize| song(files[index].path().into()));
        ending.validity.valid_until = Some(day(1));
        coming.validity.valid_from = Some(day(2));
        for song in [&mut ending, &mut always, &mut coming] {
            song.source.length = Duration::from_secs(4 * 60);
        }
        let supplied = async |known: Vec<EmergencySong>, minute| {
            let (_sender, songs) = watch::channel(Arc::new(known));
            let pace = Pace {
                between: Duration::from_millis(5),
                after_all_failed: Duration::from_secs(60),
            };
            // Every song begins at once, and the next one is asked for.
            FakeDeck::supplied(Demand::Song, songs, pace, Duration::from_millis(500), || at(1, 23, minute)).await
        };

        let heard = supplied(vec![ending.clone(), always.clone()], 58).await;
        assert!(heard.len() >= 4, "{heard:?}");
        assert!(heard[1..].iter().all(|path| *path == always.source.path), "{heard:?}");
        let heard = supplied(vec![ending.clone(), always], 50).await;
        assert!(heard[1..].contains(&ending.source.path), "it still fits in: {heard:?}");

        // The first one is heard at once.
        let heard = supplied(vec![ending.clone(), coming], 58).await;
        assert_eq!(heard, [ending.source.path]);
    }

    #[tokio::test]
    async fn a_playlist_without_a_valid_song_is_waited_for() {
        let (expired, coming) = (tempfile::NamedTempFile::new().unwrap(), tempfile::NamedTempFile::new().unwrap());
        let pace = || Pace {
            between: Duration::ZERO,
            after_all_failed: Duration::from_millis(50),
        };
        let mut known = vec![ending_song(expired.path().into())];
        let (_sender, songs) = watch::channel(Arc::new(known.clone()));
        let looked = Cell::new(0);
        let clock = || {
            looked.set(looked.get() + 1);
            noon(2)
        };
        let tried = FakeDeck::tried(songs, pace(), Duration::from_millis(500), clock).await;
        assert!(tried.is_empty(), "{tried:?}");
        assert!((1..=30).contains(&looked.get()), "looked {} times", looked.get());

        // The next day brings one, without the songs being loaded again.
        known.push(EmergencySong {
            validity: Validity {
                valid_from: Some(day(3)),
                valid_until: None,
            },
            ..song(coming.path().into())
        });
        let (_sender, songs) = watch::channel(Arc::new(known));
        let started = Instant::now();
        let clock = || noon(if started.elapsed() < Duration::from_millis(200) { 2 } else { 3 });
        let tried = FakeDeck::tried(songs, pace(), Duration::from_secs(1), clock).await;
        assert!(!tried.is_empty() && tried.iter().all(|path| path == coming.path()), "{tried:?}");
    }
}
