//! Finds songs that are in the library more than once.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use futures::StreamExt;
use regex::Regex;
use serde::Serialize;
use sqlx::PgPool;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use crate::auth::permissions::Access;
use crate::errors::{AppError, DbResult};
use crate::scheduling::validity::{air_date, Validity};
use crate::songs::details;
use crate::songs::models::Song;

/// Two files of one recording differ by less, in seconds.
const LENGTH_TOLERANCE: i32 = 2;

/// Lengths up to this are what songs get whose real length is unknown.
const UNKNOWN_LENGTH: i32 = 1;

/// Files read at once for their bitrates.
const READERS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DuplicateKind {
    /// Identical audio, whatever the tags say.
    SameAudio,
    /// Same artist and title, and nearly the same length.
    Similar,
}

/// What a song is compared by.
#[derive(Debug, Clone, sqlx::FromRow)]
struct Entry {
    id: Uuid,
    title: String,
    artist: String,
    duration: i32,
    content_hash: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct Group {
    kind: DuplicateKind,
    songs: Vec<Uuid>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NamedRef {
    pub id: Uuid,
    pub name: String,
}

/// A song with everything needed to decide which one to keep.
#[derive(Debug, Serialize)]
pub struct DuplicateCandidate {
    pub id: Uuid,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: i32,
    pub file_path: String,
    /// Extension of the file.
    pub format: Option<String>,
    pub file_size: i64,
    pub bitrate_kbps: Option<u32>,
    pub loudness: Option<f32>,
    pub has_cover: bool,
    pub missing_since: Option<DateTime<Utc>>,
    #[serde(flatten)]
    pub validity: Validity,
    pub created_at: DateTime<Utc>,
    pub playlists: Vec<NamedRef>,
    /// Stations and plays as far as the account may see them.
    pub stations: Vec<NamedRef>,
    pub plays: i64,
}

#[derive(Debug, Serialize)]
pub struct DuplicateGroup {
    pub kind: DuplicateKind,
    /// The song worth keeping: the best quality, then the most used one.
    pub suggested_id: Uuid,
    pub songs: Vec<DuplicateCandidate>,
}

#[derive(Debug, Serialize)]
pub struct DuplicatePage {
    pub groups: Vec<DuplicateGroup>,
    pub total: i64,
    /// Songs whose audio was not compared yet.
    pub unexamined: i64,
    pub page: i64,
    pub per_page: i64,
}

pub(super) async fn list(db: &PgPool, music_dir: &str, access: &Access, page: i64, per_page: i64) -> Result<DuplicatePage, AppError> {
    let songs: Vec<Entry> = sqlx::query_as("SELECT id, title, artist, duration, content_hash FROM songs ORDER BY created_at, id")
        .fetch_all(db)
        .await
        .db_error("failed to load songs to compare")?;
    let dismissals: Vec<(Uuid, Uuid)> = sqlx::query_as("SELECT dismissal_id, song_id FROM duplicate_dismissals")
        .fetch_all(db)
        .await
        .db_error("failed to load dismissed duplicates")?;
    let unexamined = sqlx::query_scalar("SELECT COUNT(*) FROM songs WHERE content_hash IS NULL AND missing_since IS NULL")
        .fetch_one(db)
        .await
        .db_error("failed to count unexamined songs")?;
    let groups = tokio::task::spawn_blocking(move || find_groups(&songs, &dismissals))
        .await
        .map_err(|error| AppError::internal(format!("Comparing songs failed: {error}")))?;

    let total = groups.len() as i64;
    let shown = groups
        .into_iter()
        .skip(((page - 1) * per_page) as usize)
        .take(per_page as usize)
        .collect();
    Ok(DuplicatePage {
        groups: describe(db, music_dir, access, shown).await?,
        total,
        unexamined,
        page,
        per_page,
    })
}

/// Songs that must not be taken for each other are remembered as a set, so
/// that a big group does not need a row for every pair.
pub(super) async fn dismiss(db: &PgPool, song_ids: &[Uuid]) -> Result<(), AppError> {
    let song_ids: HashSet<Uuid> = song_ids.iter().copied().collect();
    if song_ids.len() < 2 {
        return Err(AppError::bad_request("At least two songs are needed".into()));
    }
    let song_ids: Vec<Uuid> = song_ids.into_iter().collect();
    let mut tx = db.begin().await.db_error("failed to begin dismissing duplicates")?;
    let added = sqlx::query("INSERT INTO duplicate_dismissals (dismissal_id, song_id) SELECT $1, id FROM songs WHERE id = ANY($2)")
        .bind(Uuid::new_v4())
        .bind(&song_ids)
        .execute(&mut *tx)
        .await
        .db_error("failed to dismiss duplicates")?;
    if added.rows_affected() != song_ids.len() as u64 {
        return Err(AppError::not_found("Song not found".into()));
    }
    tx.commit().await.db_error("failed to dismiss duplicates")
}

/// Puts every song into one group at most. Songs are compared through keys and
/// neighbours in a sorted list only, never each with each.
fn find_groups(songs: &[Entry], dismissals: &[(Uuid, Uuid)]) -> Vec<Group> {
    let mut dismissed: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (dismissal, song) in dismissals {
        dismissed.entry(*song).or_default().push(*dismissal);
    }

    let mut found: Vec<(DuplicateKind, Vec<usize>)> = Vec::new();
    let mut grouped = vec![false; songs.len()];
    let mut collect = |kind: DuplicateKind, candidates: Vec<usize>, grouped: &mut Vec<bool>| {
        for mut part in split_dismissed(candidates, songs, &dismissed) {
            if part.len() > 1 {
                part.sort_unstable();
                part.iter().for_each(|index| grouped[*index] = true);
                found.push((kind, part));
            }
        }
    };

    let mut by_audio: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, song) in songs.iter().enumerate() {
        if let Some(hash) = song.content_hash.as_deref().filter(|hash| !hash.is_empty()) {
            by_audio.entry(hash).or_default().push(index);
        }
    }
    for same in by_audio.into_values() {
        collect(DuplicateKind::SameAudio, same, &mut grouped);
    }

    let mut by_name: HashMap<(String, String), Vec<usize>> = HashMap::new();
    for (index, song) in songs.iter().enumerate() {
        if grouped[index] || song.duration <= UNKNOWN_LENGTH {
            continue;
        }
        if let Some(key) = name_key(&song.artist, &song.title) {
            by_name.entry(key).or_default().push(index);
        }
    }
    for same in by_name.into_values() {
        for close in by_length(same, songs) {
            collect(DuplicateKind::Similar, close, &mut grouped);
        }
    }

    found.sort_by_cached_key(|(kind, group)| {
        let first = &songs[group[0]];
        (*kind, first.artist.to_lowercase(), first.title.to_lowercase(), first.id)
    });
    found
        .into_iter()
        .map(|(kind, group)| Group {
            kind,
            songs: group.into_iter().map(|index| songs[index].id).collect(),
        })
        .collect()
}

/// Cuts the list wherever a song is too long for the first one of its part.
/// Comparing neighbours instead would let small steps add up.
fn by_length(mut candidates: Vec<usize>, songs: &[Entry]) -> Vec<Vec<usize>> {
    candidates.sort_by_key(|index| (songs[*index].duration, *index));
    let mut parts: Vec<Vec<usize>> = Vec::new();
    for index in candidates {
        match parts.last_mut() {
            Some(part) if songs[index].duration - songs[part[0]].duration <= LENGTH_TOLERANCE => part.push(index),
            _ => parts.push(vec![index]),
        }
    }
    parts
}

/// Parts without two songs of the same dismissal.
fn split_dismissed(candidates: Vec<usize>, songs: &[Entry], dismissed: &HashMap<Uuid, Vec<Uuid>>) -> Vec<Vec<usize>> {
    let mut parts: Vec<Vec<usize>> = Vec::new();
    // The parts that already have a song of a dismissal.
    let mut taken: HashMap<Uuid, HashSet<usize>> = HashMap::new();
    for index in candidates {
        let dismissals = dismissed.get(&songs[index].id).map(Vec::as_slice).unwrap_or_default();
        let is_free = |part: &usize| {
            !dismissals
                .iter()
                .any(|dismissal| taken.get(dismissal).is_some_and(|parts| parts.contains(part)))
        };
        let part = (0..parts.len()).find(is_free).unwrap_or(parts.len());
        if part == parts.len() {
            parts.push(Vec::new());
        }
        parts[part].push(index);
        for dismissal in dismissals {
            taken.entry(*dismissal).or_default().insert(part);
        }
    }
    parts
}

/// Artist and title as they are compared. `None` when one of them says nothing.
fn name_key(artist: &str, title: &str) -> Option<(String, String)> {
    let key = (simplify(&without_guests(artist)), simplify(&without_guests(title)));
    (!key.0.is_empty() && !key.1.is_empty()).then_some(key)
}

/// Letters and digits only, without case and accents.
fn simplify(text: &str) -> String {
    let mut simple = String::with_capacity(text.len());
    let letters = text.nfkd().filter(|letter| !is_combining_mark(*letter));
    for letter in letters.flat_map(char::to_lowercase) {
        match letter {
            // These have no accent that could be taken off.
            'ł' => simple.push('l'),
            'ø' => simple.push('o'),
            'đ' | 'ð' => simple.push('d'),
            'ı' => simple.push('i'),
            'þ' => simple.push_str("th"),
            'ß' => simple.push_str("ss"),
            'æ' => simple.push_str("ae"),
            'œ' => simple.push_str("oe"),
            '&' => simple.push_str("and"),
            letter if letter.is_alphanumeric() => simple.push(letter),
            _ => {}
        }
    }
    simple
}

/// Takes out "feat. somebody": some files name guests with the artist, some in
/// the title and some not at all.
fn without_guests(text: &str) -> String {
    static GUESTS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)[\s(\[]((?:featuring|feat|ft)(?:\.|\s)\s*\S)").expect("the pattern is valid"));
    static END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[()\[\]]|\s[-–—]\s").expect("the pattern is valid"));
    // "Song feat. Somebody Remix" does not tell where the name ends, and must
    // not become the original.
    static OTHER_RECORDING: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)\b(?:remix|rmx|mix|edit|version|live|acoustic|unplugged|instrumental|demo|cover|karaoke|dub|bootleg|mashup|reprise|remaster|remastered)\b",
        )
        .expect("the pattern is valid")
    });

    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(credit) = GUESTS.captures(rest).and_then(|found| found.get(1)) {
        let (before, credit) = rest.split_at(credit.start());
        let (guests, after) = credit.split_at(END.find(credit).map_or(credit.len(), |end| end.start()));
        kept.push_str(before);
        if OTHER_RECORDING.is_match(guests) {
            kept.push_str(guests.trim_start_matches(char::is_alphabetic));
        }
        rest = after;
    }
    kept.push_str(rest);
    kept
}

/// How good a song is, in the order it counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Merits {
    is_present: bool,
    /// Merging into a song outside its dates would take the others off the air.
    airs_today: bool,
    quality: u32,
    /// On all stations, also those the account does not see.
    plays: i64,
    places: usize,
    has_cover: bool,
}

/// Identical audio is equally good; its bitrates only differ by rounding.
fn quality(kind: DuplicateKind, format: Option<&str>, bitrate: Option<u32>) -> u32 {
    match (kind, format) {
        (DuplicateKind::SameAudio, _) => 0,
        (DuplicateKind::Similar, Some("flac" | "wav")) => u32::MAX,
        (DuplicateKind::Similar, _) => bitrate.unwrap_or(0),
    }
}

/// The first of the best ones, which is the oldest.
fn best(merits: &[(Uuid, Merits)]) -> Uuid {
    merits
        .iter()
        .min_by_key(|(_, merits)| Reverse(*merits))
        .map(|(id, _)| *id)
        .unwrap_or_default()
}

async fn describe(db: &PgPool, music_dir: &str, access: &Access, groups: Vec<Group>) -> Result<Vec<DuplicateGroup>, AppError> {
    let ids: Vec<Uuid> = groups.iter().flat_map(|group| group.songs.iter().copied()).collect();
    let songs: Vec<Song> = sqlx::query_as("SELECT * FROM songs WHERE id = ANY($1)")
        .bind(&ids)
        .fetch_all(db)
        .await
        .db_error("failed to load duplicates")?;
    let mut playlists = places(
        db,
        &ids,
        "SELECT ps.song_id, p.id, p.name FROM playlist_songs ps JOIN playlists p ON p.id = ps.playlist_id
         WHERE ps.song_id = ANY($1) ORDER BY p.name, p.id",
    )
    .await?;
    let mut stations = places(
        db,
        &ids,
        "SELECT ss.song_id, st.id, st.name FROM station_songs ss JOIN stations st ON st.id = ss.station_id
         WHERE ss.song_id = ANY($1) ORDER BY st.name, st.id",
    )
    .await?;
    let plays: Vec<(Uuid, Uuid, i64)> =
        sqlx::query_as("SELECT song_id, station_id, COUNT(*) FROM play_history WHERE song_id = ANY($1) GROUP BY song_id, station_id")
            .bind(&ids)
            .fetch_all(db)
            .await
            .db_error("failed to count plays of duplicates")?;
    let count_plays = |song: Uuid, all: bool| -> i64 {
        let counted = plays
            .iter()
            .filter(|(id, station, _)| *id == song && (all || access.sees(*station)));
        counted.map(|(_, _, count)| count).sum()
    };
    let bitrates = read_bitrates(music_dir, &songs).await;

    let mut songs: HashMap<Uuid, Song> = songs.into_iter().map(|song| (song.id, song)).collect();
    let today = air_date(Utc::now());
    let mut described = Vec::with_capacity(groups.len());
    for group in groups {
        let mut merits = Vec::with_capacity(group.songs.len());
        let mut candidates = Vec::with_capacity(group.songs.len());
        // Songs deleted meanwhile are left out.
        for song in group.songs.iter().filter_map(|id| songs.remove(id)) {
            let format = std::path::Path::new(&song.file_path)
                .extension()
                .map(|extension| extension.to_string_lossy().to_lowercase());
            let bitrate_kbps = bitrates.get(&song.id).copied();
            let playlists = playlists.remove(&song.id).unwrap_or_default();
            let mut stations = stations.remove(&song.id).unwrap_or_default();
            merits.push((
                song.id,
                Merits {
                    is_present: song.missing_since.is_none(),
                    airs_today: song.validity.includes(today),
                    quality: quality(group.kind, format.as_deref(), bitrate_kbps),
                    plays: count_plays(song.id, true),
                    places: playlists.len() + stations.len(),
                    has_cover: song.has_cover,
                },
            ));
            stations.retain(|station| access.sees(station.id));
            candidates.push(DuplicateCandidate {
                plays: count_plays(song.id, false),
                id: song.id,
                title: song.title,
                artist: song.artist,
                album: song.album,
                duration: song.duration,
                file_path: song.file_path,
                format,
                file_size: song.file_size,
                bitrate_kbps,
                loudness: song.loudness,
                has_cover: song.has_cover,
                missing_since: song.missing_since,
                validity: song.validity,
                created_at: song.created_at,
                playlists,
                stations,
            });
        }
        if candidates.len() > 1 {
            described.push(DuplicateGroup {
                kind: group.kind,
                suggested_id: best(&merits),
                songs: candidates,
            });
        }
    }
    Ok(described)
}

/// Playlists or stations by song.
async fn places(db: &PgPool, song_ids: &[Uuid], query: &str) -> Result<HashMap<Uuid, Vec<NamedRef>>, AppError> {
    let rows: Vec<(Uuid, Uuid, String)> = sqlx::query_as(query)
        .bind(song_ids)
        .fetch_all(db)
        .await
        .db_error("failed to find where duplicates are used")?;
    let mut places: HashMap<Uuid, Vec<NamedRef>> = HashMap::new();
    for (song, id, name) in rows {
        places.entry(song).or_default().push(NamedRef { id, name });
    }
    Ok(places)
}

async fn read_bitrates(music_dir: &str, songs: &[Song]) -> HashMap<Uuid, u32> {
    async fn read(music_dir: String, song: Uuid, path: String) -> Option<(Uuid, u32)> {
        let track = details::read_track_details(&music_dir, &path).await?;
        track.bitrate_kbps.filter(|bitrate| *bitrate > 0).map(|bitrate| (song, bitrate))
    }
    let present = songs.iter().filter(|song| song.missing_since.is_none());
    let files: Vec<_> = present
        .map(|song| read(music_dir.to_owned(), song.id, song.file_path.clone()))
        .collect();
    let read: Vec<_> = futures::stream::iter(files).buffer_unordered(READERS).collect().await;
    read.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(number: u128, artist: &str, title: &str, duration: i32, audio: Option<&str>) -> Entry {
        Entry {
            id: Uuid::from_u128(number),
            title: title.into(),
            artist: artist.into(),
            duration,
            content_hash: audio.map(str::to_owned),
        }
    }

    /// Kinds and numbers of the songs.
    fn groups(songs: &[Entry], dismissals: &[(u128, u128)]) -> Vec<(DuplicateKind, Vec<u128>)> {
        let dismissals: Vec<_> = dismissals
            .iter()
            .map(|(dismissal, song)| (Uuid::from_u128(*dismissal), Uuid::from_u128(*song)))
            .collect();
        find_groups(songs, &dismissals)
            .into_iter()
            .map(|group| (group.kind, group.songs.iter().map(|id| id.as_u128()).collect()))
            .collect()
    }

    fn are_same(first: (&str, &str), second: (&str, &str)) -> bool {
        let (first, second) = (name_key(first.0, first.1), name_key(second.0, second.1));
        assert!(first.is_some() && second.is_some());
        first == second
    }

    #[test]
    fn spelling_does_not_matter() {
        for (first, second) in [
            (("Queen", "Bohemian Rhapsody"), ("QUEEN", "bohemian  rhapsody ")),
            (("Beyoncé", "Déjà Vu"), ("Beyonce", "Deja vu")),
            // Composed and decomposed letters.
            (("Bj\u{f6}rk", "J\u{f3}ga"), ("Bjo\u{308}rk", "Jo\u{301}ga")),
            (
                ("Myslovitz", "Długość dźwięku samotności"),
                ("myslovitz", "Dlugosc dzwieku samotnosci"),
            ),
            (("AC/DC", "Don't Stop!"), ("ACDC", "Dont stop")),
            (("Simon & Garfunkel", "America"), ("Simon and Garfunkel", "America")),
        ] {
            assert!(are_same(first, second), "{first:?} {second:?}");
        }
    }

    #[test]
    fn guests_do_not_matter_wherever_they_are_named() {
        let plain = ("Santana", "Smooth");
        for (artist, title) in [
            ("Santana feat. Rob Thomas", "Smooth"),
            ("Santana", "Smooth (feat. Rob Thomas)"),
            ("Santana", "Smooth [Ft. Rob Thomas]"),
            ("Santana", "Smooth ft Rob Thomas"),
            ("Santana Featuring Rob Thomas", "Smooth"),
            ("Santana", "Smooth feat.Rob Thomas"),
        ] {
            assert!(are_same(plain, (artist, title)), "{artist} {title}");
        }
        assert!(are_same(
            ("Santana", "Smooth (feat. Rob Thomas) [Live]"),
            ("Santana feat. Rob Thomas", "Smooth - Live")
        ));
        // Words that only look like it.
        assert!(!are_same(("Little Feat", "Dixie Chicken"), ("Little", "Dixie Chicken")));
        assert!(!are_same(("Band", "Feature Film"), ("Band", "Film")));
        assert!(!are_same(("Band", "Left Behind"), ("Band", "Le")));
    }

    #[test]
    fn other_recordings_stay_apart() {
        for title in [
            "Smooth (Remix)",
            "Smooth - Live",
            "Smooth Acoustic",
            "Smooth (Radio Edit)",
            "Smooth (feat. Rob Thomas) (Remix)",
            "Smooth feat. Rob Thomas (Live)",
            "Smooth feat. Rob Thomas - Acoustic",
            "Smooth feat. Rob Thomas Remix",
            "Smooth (feat. Rob Thomas) Instrumental",
        ] {
            assert!(!are_same(("Santana", "Smooth"), ("Santana", title)), "{title}");
        }
        assert!(are_same(
            ("Santana", "Smooth feat. Rob Thomas Remix"),
            ("Santana", "Smooth (Ft. Rob Thomas Remix)")
        ));
    }

    #[test]
    fn songs_without_a_name_are_not_compared() {
        assert_eq!(name_key("", "Track 01"), None);
        assert_eq!(name_key("Artist", "???"), None);
        let nameless = [entry(1, "", "Track 01", 200, None), entry(2, "", "Track 01", 200, None)];
        assert!(groups(&nameless, &[]).is_empty());
    }

    #[test]
    fn every_song_is_in_one_group_only() {
        let songs = [
            entry(1, "Queen", "One Vision", 300, Some("a")),
            entry(2, "Kveen", "Track 7", 300, Some("a")),
            // Similar to the first one, which already has a group.
            entry(3, "queen", "One vision", 301, Some("b")),
            entry(4, "Queen", "One Vision!", 299, None),
            // No audio could be read in these.
            entry(5, "Abba", "SOS", 200, Some("")),
            entry(6, "Blur", "Song 2", 120, Some("")),
        ];
        assert_eq!(
            groups(&songs, &[]),
            [(DuplicateKind::SameAudio, vec![1, 2]), (DuplicateKind::Similar, vec![3, 4])]
        );
    }

    #[test]
    fn lengths_may_differ_by_two_seconds() {
        let songs = |lengths: &[i32]| -> Vec<Entry> {
            let numbered = lengths.iter().zip(1..);
            numbered.map(|(length, number)| entry(number, "A", "B", *length, None)).collect()
        };
        assert_eq!(groups(&songs(&[202, 200]), &[]), [(DuplicateKind::Similar, vec![1, 2])]);
        assert!(groups(&songs(&[203, 200]), &[]).is_empty());
        // Small steps do not add up.
        assert_eq!(
            groups(&songs(&[200, 202, 204, 206]), &[]),
            [(DuplicateKind::Similar, vec![1, 2]), (DuplicateKind::Similar, vec![3, 4])]
        );
        // Nobody knows how long these are.
        assert!(groups(&songs(&[1, 1, 0]), &[]).is_empty());
    }

    #[test]
    fn dismissed_songs_do_not_come_back() {
        let mut songs = vec![
            entry(1, "A", "B", 200, Some("x")),
            entry(2, "A", "B", 200, Some("x")),
            entry(3, "A", "B", 200, Some("y")),
            entry(4, "A", "B", 200, Some("z")),
        ];
        let dismissed = [(100, 1), (100, 2), (101, 1), (101, 3), (101, 4), (102, 2), (102, 3), (102, 4)];
        assert!(groups(&songs, &dismissed).is_empty());
        // A new copy is a duplicate again, but of one of them only.
        songs.push(entry(5, "A", "B", 200, Some("x")));
        assert_eq!(groups(&songs, &dismissed), [(DuplicateKind::SameAudio, vec![1, 5])]);
    }

    #[test]
    fn a_big_library_is_compared_quickly() {
        let songs: Vec<Entry> = (0..50_000)
            .map(|number| {
                let audio = format!("{}", number / 2);
                entry(number, "Artist", "Title", 100 + (number % 400) as i32, Some(&audio))
            })
            .collect();
        let started = std::time::Instant::now();
        assert_eq!(find_groups(&songs, &[]).len(), 25_000);
        let similar: Vec<Entry> = songs
            .into_iter()
            .map(|song| Entry {
                content_hash: None,
                ..song
            })
            .collect();
        assert!(!find_groups(&similar, &[]).is_empty());
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "{:?}", started.elapsed());
    }

    #[test]
    fn the_best_file_is_suggested_then_the_most_used_one() {
        let merits = |quality, plays, places| Merits {
            is_present: true,
            airs_today: true,
            quality,
            plays,
            places,
            has_cover: false,
        };
        let suggested = |merits: &[Merits]| {
            let numbered: Vec<_> = merits.iter().zip(0..).map(|(m, n)| (Uuid::from_u128(n), *m)).collect();
            best(&numbered).as_u128()
        };
        let similar = |format, bitrate| quality(DuplicateKind::Similar, Some(format), bitrate);
        let (low, high) = (similar("mp3", Some(128)), similar("mp3", Some(320)));
        assert!(similar("flac", Some(700)) > high && high > low && low > similar("mp3", None));
        assert_eq!(quality(DuplicateKind::SameAudio, Some("mp3"), Some(320)), 0);

        assert_eq!(suggested(&[merits(low, 900, 5), merits(high, 0, 0)]), 1);
        assert_eq!(suggested(&[merits(high, 1, 5), merits(high, 2, 0)]), 1);
        assert_eq!(suggested(&[merits(high, 1, 1), merits(high, 1, 2)]), 1);
        assert_eq!(suggested(&[merits(high, 1, 1), merits(high, 1, 1)]), 0);
        let missing = Merits {
            is_present: false,
            ..merits(high, 9, 9)
        };
        assert_eq!(suggested(&[missing, merits(low, 0, 0)]), 1);
        let expired = Merits {
            airs_today: false,
            ..merits(similar("flac", None), 9, 9)
        };
        assert_eq!(suggested(&[expired, merits(low, 0, 0)]), 1);
        assert_eq!(suggested(&[missing, expired]), 1);
    }
}
