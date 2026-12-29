//! Unpacks music, jingles and recordings in one pass over the archive, and
//! finds songs that the library has already.
//!
//! A repeated import finds what it added before: by the hash of the file, or,
//! when a cover was written into that file since, by its path and its audio.
//! Songs whose cover was not written before an import stopped get it from the
//! next one ([`Journal`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Local, TimeDelta, Utc};
use futures::TryStreamExt;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::runtime::Handle;
use uuid::Uuid;

use super::archive::{self, Entry};
use super::error::{blocking, ImportError};
use super::inventory::folder_of;
use super::job::{FileNotice, Files, Job, Monitor};
use super::models::{MediaChoice, NoticeCode, Phase, StationSelection};
use super::source::{Broadcast, Media, Playlist, PlaylistSource, Station};
use crate::backups::{free_bytes, RESERVED_BYTES};
use crate::blocks::models::MAX_NAME_CHARS;
use crate::broadcast::format::AudioFormat;
use crate::config::Config;
use crate::jingles::{delete_station_jingles, NewJingle};
use crate::live::recorder::file_name_part;
use crate::live::recordings::delete_station_recordings;
use crate::live::repository::StoredRecording;
use crate::settings;
use crate::songs::analysis::{analyze_clip, audio_duration_seconds, content_hash_blocking, ClipAnalysis, DiscoveredMedia};
use crate::songs::artist_lists;
use crate::songs::cover::read_embedded_cover;
use crate::songs::files::resolve_library_path;
use crate::songs::handlers::{is_audio_file, mime_from_ext, resolve_audio_path};
use crate::songs::import::{sanitize_relative_path, suffixed_name, FILES_OF_SONGS};
use crate::songs::models::SongOrigin;
use crate::songs::repository::{insert_song_record, upsert_library_file, InsertSongParams};
use crate::songs::scan::unix_mtime;
use crate::songs::tagging::{rewrite, Beside, Change, Cover, LIBRARY_FILES, MAX_COVER_BYTES};
use crate::songs::upload::resolve_song_metadata;

const BUFFER: usize = 256 * 1024;
/// Of title, artist and album.
const MAX_TEXT_CHARS: usize = 255;
const MAX_SAME_NAMES: u32 = 10_000;
/// Below BACKUP_DIR.
const WORK: &str = "azuracast/.work";

/// Bytes that unpacking will need at most, by directory: these can be on
/// different disks. Songs that seem to be there already are left out.
pub(super) async fn needed_bytes(db: &PgPool, job: &Arc<Job>) -> Result<[(PathBuf, u64); 4], ImportError> {
    let (job, kept_since) = (job.clone(), recordings_kept_since(db).await?);
    blocking(move || Ok(Plan::new(&job, kept_since).needed_bytes(&job.config))).await
}

/// Songs that were added stay, whatever happens afterwards.
pub(super) async fn import(db: &PgPool, job: &Arc<Job>) -> Result<Files, ImportError> {
    let kept_since = recordings_kept_since(db).await?;
    let (db, job, runtime) = (db.clone(), job.clone(), Handle::current());
    blocking(move || {
        let plan = Plan::new(&job, kept_since);
        Unpacker::new(&db, &job, &plan, runtime).run()
    })
    .await
}

/// Recordings of shows that ended earlier are deleted every hour. `None` when
/// all are kept.
async fn recordings_kept_since(db: &PgPool) -> Result<Option<DateTime<Utc>>, ImportError> {
    let days = settings::load(db).await?.recordings_days;
    Ok((days > 0).then(|| Utc::now() - TimeDelta::days(days.into())))
}

/// Deletes jingles and recordings unpacked for stations that were not saved.
pub(super) async fn discard(config: &Config, station_ids: &[Uuid]) {
    for station_id in station_ids {
        delete_station_jingles(Path::new(&config.jingles_dir), *station_id).await;
        delete_station_recordings(Path::new(&config.recordings_dir), *station_id).await;
    }
}

/// What the files of the archive are wanted for.
#[derive(Default)]
struct Plan<'a> {
    /// By path in the archive.
    files: HashMap<String, Uses<'a>>,
    /// Songs that can only be found in the library.
    absent_songs: Vec<(&'a Station, &'a Media)>,
    absent_jingles: Vec<JingleUse<'a>>,
    /// Every song and jingle.
    media: HashMap<i64, &'a Media>,
    jingle_playlists: Vec<i64>,
    /// Station, code and name. Each stands for one file.
    notices: Vec<(i64, NoticeCode, Option<&'a str>)>,
    /// To read.
    bytes: u64,
}

/// What one file is wanted for, which can be several things.
#[derive(Default)]
struct Uses<'a> {
    bytes: u64,
    song: Option<SongUse<'a>>,
    jingles: Vec<JingleUse<'a>>,
    recordings: Vec<RecordingUse<'a>>,
    cover: Option<CoverUse>,
}

struct SongUse<'a> {
    /// The first chosen one that wants the song.
    station: &'a Station,
    media: &'a Media,
    /// Other media numbers for the same file.
    others: Vec<i64>,
    /// Below the music directory, unless the name is taken.
    place: String,
    /// The size of its cover in the archive.
    cover: Option<u64>,
}

impl SongUse<'_> {
    /// Covers that are too large are not written.
    fn cover_bytes(&self) -> u64 {
        self.cover.filter(|bytes| *bytes <= MAX_COVER_BYTES as u64).unwrap_or(0)
    }

    /// Whether an earlier import seems to have added it. Only an estimate,
    /// because reading 100 000 files takes too long.
    fn seems_added(&self, music_dir: &Path, bytes: u64) -> bool {
        /// Tags are written with some space around them.
        const PADDING: u64 = 64 * 1024;
        let tolerance = self.cover.map_or(0, |_| 2 * self.cover_bytes() + PADDING);
        fs::metadata(music_dir.join(&self.place)).is_ok_and(|file| file.is_file() && file.len().abs_diff(bytes) <= tolerance)
    }
}

struct JingleUse<'a> {
    station: &'a Station,
    station_id: Uuid,
    playlist: &'a Playlist,
    position: usize,
    media: &'a Media,
}

struct RecordingUse<'a> {
    station: &'a Station,
    station_id: Uuid,
    broadcast: &'a Broadcast,
    format: AudioFormat,
}

#[derive(Clone, Copy)]
struct CoverUse {
    station: i64,
    media: i64,
}

impl<'a> Plan<'a> {
    fn new(job: &'a Job, recordings_kept_since: Option<DateTime<Utc>>) -> Self {
        let mut plan = Self::default();
        plan.add_songs(job);
        for (station, choice, station_id) in job.stations() {
            for playlist in &station.playlists {
                if is_jingle_set(playlist) && choice.playlists.contains(&playlist.id) {
                    plan.add_jingles(job, station, station_id, playlist);
                }
            }
            if choice.recordings {
                plan.add_recordings(job, station, station_id, recordings_kept_since);
            }
        }
        plan.bytes = plan.files.values().map(|uses| uses.bytes).sum();
        plan
    }

    fn needed_bytes(&self, config: &Config) -> [(PathBuf, u64); 4] {
        let (mut music, mut jingles, mut recordings, mut covers) = (0, 0, 0, 0);
        let music_dir = PathBuf::from(&config.music_dir);
        for uses in self.files.values() {
            if let Some(song) = &uses.song {
                covers += song.cover_bytes();
                if !song.seems_added(&music_dir, uses.bytes) {
                    music += uses.bytes + song.cover_bytes();
                }
            }
            jingles += uses.bytes * uses.jingles.len() as u64;
            recordings += uses.bytes * uses.recordings.len() as u64;
        }
        [
            (music_dir, music),
            (PathBuf::from(&config.jingles_dir), jingles),
            (PathBuf::from(&config.recordings_dir), recordings),
            // All of them can come before their songs.
            (Path::new(&config.backup_dir).join(WORK), covers),
        ]
    }

    fn uses(&mut self, path: String, bytes: u64) -> &mut Uses<'a> {
        self.files.entry(path).or_insert_with(|| Uses { bytes, ..Uses::default() })
    }

    fn add_songs(&mut self, job: &'a Job) {
        // The folder in the library is named after the first station that has
        // the storage.
        let mut folders: HashMap<i64, &'a str> = HashMap::new();
        // The first station that wants a song, and whether any wants its file.
        let mut songs: BTreeMap<i64, (&'a Station, &'a Media, bool)> = BTreeMap::new();
        for (station, choice, _) in job.stations() {
            if let Some(storage) = station.media_storage {
                folders.entry(storage).or_insert(&station.short_name);
            }
            for media in chosen_songs(job, station, choice) {
                songs.entry(media.id).or_insert((station, media, false)).2 |= choice.media != MediaChoice::None;
            }
        }
        for (station, media, is_unpacked) in songs.into_values() {
            self.media.insert(media.id, media);
            if media.has_manual_cues {
                self.notices.push((station.id, NoticeCode::ManualCuePoints, None));
            }
            let archived = is_unpacked.then(|| archived(job, job.source.archive_path(media))).flatten();
            let Some((path, bytes)) = archived else {
                self.absent_songs.push((station, media));
                continue;
            };
            let folder = folders.get(&media.storage_id).copied().unwrap_or(&station.short_name);
            let Some(place) = safe_path(&format!("{}/{}", folder.trim_matches('/'), media.path.trim_start_matches('/'))) else {
                self.notices.push((station.id, NoticeCode::MediaUnusable, None));
                continue;
            };
            let uses = self.uses(path, bytes);
            if let Some(song) = &mut uses.song {
                song.others.push(media.id);
                continue;
            }
            let cover = format!(".albumart/{}.jpg", media.unique_id);
            let cover = archived_cover(job, media.storage_id, &cover);
            uses.song = Some(SongUse {
                station,
                media,
                others: Vec::new(),
                place,
                cover: cover.as_ref().map(|(_, bytes)| *bytes),
            });
            if let Some((path, bytes)) = cover {
                self.uses(path, bytes).cover = Some(CoverUse {
                    station: station.id,
                    media: media.id,
                });
            }
        }
    }

    fn add_jingles(&mut self, job: &'a Job, station: &'a Station, station_id: Uuid, playlist: &'a Playlist) {
        self.jingle_playlists.push(playlist.id);
        for (position, number) in playlist.media.iter().enumerate() {
            let Some(media) = job.source.media.get(number) else { continue };
            self.media.insert(media.id, media);
            let jingle = JingleUse {
                station,
                station_id,
                playlist,
                position,
                media,
            };
            match archived(job, job.source.archive_path(media)) {
                None => self.absent_jingles.push(jingle),
                Some((path, bytes)) if is_audio_file(&path) => self.uses(path, bytes).jingles.push(jingle),
                Some(_) => self.notices.push((station.id, NoticeCode::JinglesUnplayable, Some(&playlist.name))),
            }
        }
    }

    fn add_recordings(&mut self, job: &'a Job, station: &'a Station, station_id: Uuid, kept_since: Option<DateTime<Utc>>) {
        for broadcast in &station.broadcasts {
            let Some(path) = &broadcast.recording_path else { continue };
            let path = station.recordings_storage.and_then(|storage| job.source.path_in(storage, path));
            let Some((path, bytes)) = archived(job, path) else {
                self.notices.push((station.id, NoticeCode::RecordingsMissing, None));
                continue;
            };
            // As the show is saved, see `stations::save`.
            let ended_at = broadcast.ended_at.unwrap_or(broadcast.started_at).max(broadcast.started_at);
            if kept_since.is_some_and(|since| ended_at < since) {
                self.notices.push((station.id, NoticeCode::RecordingsExpired, None));
                continue;
            }
            let extension = path.rsplit('.').next().unwrap_or_default().to_lowercase();
            let format = AudioFormat::ALL.into_iter().find(|format| format.extension() == extension);
            let Some(format) = format else {
                self.notices.push((station.id, NoticeCode::MediaUnusable, None));
                continue;
            };
            self.uses(path, bytes).recordings.push(RecordingUse {
                station,
                station_id,
                broadcast,
                format,
            });
        }
    }
}

/// Whether its files become jingles and not songs.
fn is_jingle_set(playlist: &Playlist) -> bool {
    playlist.is_jingle && playlist.source == PlaylistSource::Songs
}

fn chosen_songs<'a>(job: &'a Job, station: &'a Station, choice: &StationSelection) -> Vec<&'a Media> {
    let media = &job.source.media;
    let stored = media.values().filter(|media| Some(media.storage_id) == station.media_storage);
    match &choice.media {
        MediaChoice::All => stored.collect(),
        MediaChoice::Folders { folders } => stored
            .filter(|media| folders.iter().any(|folder| folder == folder_of(&media.path)))
            .collect(),
        // Without files these are looked for in the library.
        MediaChoice::Playlists | MediaChoice::None => station
            .playlists
            .iter()
            .filter(|playlist| !is_jingle_set(playlist) && choice.playlists.contains(&playlist.id))
            .flat_map(|playlist| &playlist.media)
            .filter_map(|number| media.get(number))
            .collect(),
    }
}

/// The path and the size of a file that is in the archive.
fn archived(job: &Job, path: Option<String>) -> Option<(String, u64)> {
    let path = path?;
    let bytes = job.contents.size(&path)?;
    Some((path, bytes))
}

fn archived_cover(job: &Job, storage: i64, cover: &str) -> Option<(String, u64)> {
    archived(job, job.source.path_in(storage, cover))
}

/// The path as uploads would get it. `None` when it is not one of an audio
/// file, or leads elsewhere.
fn safe_path(path: &str) -> Option<String> {
    if !is_audio_file(path) {
        return None;
    }
    // The library does not take backslashes.
    let path = path.replace('\\', "_");
    let safe = sanitize_relative_path(&path).ok()?;
    if is_audio_file(&safe) {
        return Some(safe);
    }
    // A long name was cut together with its ending.
    let extension = path.rsplit('.').next()?;
    Some(format!("{safe}.{extension}"))
}

/// One line that fits into a column.
fn clean(text: &str, max_chars: usize) -> String {
    let text: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let text: String = text.trim().chars().take(max_chars).collect();
    text.trim_end().to_owned()
}

fn jingle_name(media: &Media) -> String {
    let (title, artist) = (clean(&media.title, MAX_NAME_CHARS), clean(&media.artist, MAX_NAME_CHARS));
    let title = if title.is_empty() {
        let file_name = media.path.rsplit('/').next().unwrap_or_default();
        clean(file_name.rsplit_once('.').map_or(file_name, |(stem, _)| stem), MAX_NAME_CHARS)
    } else {
        title
    };
    let name = if artist.is_empty() { title } else { format!("{artist} - {title}") };
    match clean(&name, MAX_NAME_CHARS) {
        name if name.is_empty() => "Jingle".into(),
        name => name,
    }
}

/// A song that can be the one of a media number by the end of its path.
#[derive(Clone, sqlx::FromRow)]
struct LibrarySong {
    id: Uuid,
    title: String,
    file_path: String,
    content_hash: Option<String>,
}

/// Compares the paths of the whole library with those of `media`, by number.
async fn find_by_path(db: &PgPool, media: &HashMap<i64, &Media>) -> Result<HashMap<i64, Vec<LibrarySong>>, ImportError> {
    let mut found: HashMap<i64, Vec<LibrarySong>> = HashMap::new();
    let mut wanted: HashMap<String, Vec<i64>> = HashMap::new();
    for media in media.values() {
        let path = media.path.trim_start_matches('/');
        // An earlier import may have had to change it.
        if let Some(safe) = safe_path(path).filter(|safe| safe != path) {
            wanted.entry(safe).or_default().push(media.id);
        }
        wanted.entry(path.to_owned()).or_default().push(media.id);
    }
    if wanted.is_empty() {
        return Ok(found);
    }
    let mut songs = sqlx::query_as::<_, LibrarySong>(
        "SELECT id, title, file_path, content_hash FROM songs WHERE missing_since IS NULL ORDER BY created_at, id",
    )
    .fetch(db);
    while let Some(song) = songs.try_next().await? {
        let starts = std::iter::once(0).chain(song.file_path.match_indices('/').map(|(slash, _)| slash + 1));
        for start in starts {
            for media in wanted.get(&song.file_path[start..]).into_iter().flatten() {
                found.entry(*media).or_default().push(song.clone());
            }
        }
    }
    Ok(found)
}

/// The only song, or the first one with the title.
fn choose<'s>(songs: &'s [LibrarySong], media: &Media) -> Option<&'s LibrarySong> {
    if let [song] = songs {
        return Some(song);
    }
    let title = clean(&media.title, MAX_TEXT_CHARS);
    songs.iter().find(|song| clean(&song.title, MAX_TEXT_CHARS) == title)
}

/// What ends the work on a file.
enum Stop {
    /// Something is strange about this file only.
    File(String),
    Import(ImportError),
}

impl From<ImportError> for Stop {
    fn from(error: ImportError) -> Self {
        Self::Import(error)
    }
}

/// `None` when only this file has to be left out.
fn usable<T>(file: &str, result: Result<T, Stop>) -> Result<Option<T>, ImportError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(Stop::File(reason)) => {
            tracing::warn!(file, reason, "a file of an AzuraCast backup was left out");
            Ok(None)
        }
        Err(Stop::Import(error)) => Err(error),
    }
}

/// The content of a file in the archive. Counts what is read.
struct Content<'a> {
    source: &'a mut dyn Read,
    monitor: &'a Monitor,
    read: u64,
}

impl Content<'_> {
    /// Returns 0 at the end.
    fn read(&mut self, buffer: &mut [u8]) -> Result<usize, ImportError> {
        self.monitor.check()?;
        loop {
            match self.source.read(buffer) {
                Ok(count) => {
                    self.read += count as u64;
                    self.monitor.advance(count as u64);
                    return Ok(count);
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(ImportError::Invalid(error.to_string())),
            }
        }
    }
}

/// A hidden file, deleted unless it is moved to its place.
struct Unpacked {
    file: Beside,
    bytes: u64,
    /// Empty unless it is a song.
    hash: String,
}

struct StoredSong {
    id: Uuid,
    is_new: bool,
    /// Whether it gets the cover of the archive.
    wants_cover: bool,
}

/// Names the songs that were added before their cover was written, one in each
/// line. Survives an import that stops, whatever stopped it, and lets the next
/// one tell them from songs it must not change.
struct Journal(PathBuf);

impl Journal {
    fn read(&self) -> HashSet<Uuid> {
        let text = fs::read_to_string(&self.0).unwrap_or_default();
        text.lines().filter_map(|line| line.parse().ok()).collect()
    }

    fn add(&self, song: Uuid) -> io::Result<()> {
        if let Some(folder) = self.0.parent() {
            fs::create_dir_all(folder)?;
        }
        let mut file = OpenOptions::new().append(true).create(true).open(&self.0)?;
        // The line before may be incomplete.
        file.write_all(format!("\n{song}\n").as_bytes())
    }

    /// Keeps the songs of other imports that did not finish.
    fn remove(&self, songs: &HashSet<Uuid>) -> io::Result<()> {
        let left: String = self.read().difference(songs).map(|song| format!("{song}\n")).collect();
        if left.is_empty() {
            return match fs::remove_file(&self.0) {
                Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        }
        let temporary = self.0.with_extension("tmp");
        fs::write(&temporary, left)?;
        fs::rename(&temporary, &self.0)
    }
}

/// Covers can come before their songs or after them.
struct Covers {
    folder: PathBuf,
    /// Those that wait for their song, by media number.
    files: HashMap<i64, PathBuf>,
    /// Media that had their turn, with the song if it waits for its cover.
    songs: HashMap<i64, Option<Uuid>>,
    journal: Journal,
    /// Songs of earlier imports that still wait.
    unfinished: HashSet<Uuid>,
    /// Songs of this import whose cover is in the archive.
    settled: HashSet<Uuid>,
}

impl Covers {
    fn new(config: &Config) -> Self {
        let work = Path::new(&config.backup_dir).join(WORK);
        let folder = work.join("covers");
        // One import runs at a time, so this was left by a kill.
        let _ = fs::remove_dir_all(&folder);
        let journal = Journal(work.join("songs-without-cover"));
        Self {
            folder,
            files: HashMap::new(),
            songs: HashMap::new(),
            unfinished: journal.read(),
            journal,
            settled: HashSet::new(),
        }
    }
}

impl Drop for Covers {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// Works through the archive in a thread that may block.
struct Unpacker<'a> {
    db: &'a PgPool,
    job: &'a Job,
    plan: &'a Plan<'a>,
    runtime: Handle,
    /// By media number.
    similar: HashMap<i64, Vec<LibrarySong>>,
    files: Files,
    /// By playlist, with the position in it.
    jingles: HashMap<i64, Vec<(usize, NewJingle)>>,
    covers: Covers,
    /// Songs of this import by the hash their file had in the archive, which a
    /// cover changes.
    added: HashMap<String, Uuid>,
    /// Media that are nowhere, each to be counted once.
    missing: HashSet<i64>,
    notices: BTreeMap<(i64, NoticeCode, Option<String>), u64>,
    buffer: Vec<u8>,
}

impl<'a> Unpacker<'a> {
    fn new(db: &'a PgPool, job: &'a Job, plan: &'a Plan<'a>, runtime: Handle) -> Self {
        Self {
            db,
            job,
            plan,
            runtime,
            similar: HashMap::new(),
            files: Files::default(),
            jingles: HashMap::new(),
            covers: Covers::new(&job.config),
            added: HashMap::new(),
            missing: HashSet::new(),
            notices: BTreeMap::new(),
            buffer: vec![0; BUFFER],
        }
    }

    fn run(mut self) -> Result<Files, ImportError> {
        let plan = self.plan;
        if let Err(error) = self.work_through() {
            // The songs added so far stay. Their stations do not, so these
            // are about the server.
            for ((_, code, _), count) in &self.notices {
                if matches!(code, NoticeCode::MediaUnusable | NoticeCode::CoversFailed) {
                    self.job.monitor.notice_count(None, *code, None, *count);
                }
            }
            return Err(error);
        }
        for (station, code, name) in &plan.notices {
            self.note(*station, *code, *name);
        }

        let mut files = self.files;
        for playlist in &plan.jingle_playlists {
            let mut jingles = self.jingles.remove(playlist).unwrap_or_default();
            jingles.sort_by_key(|(position, _)| *position);
            files
                .jingles
                .insert(*playlist, jingles.into_iter().map(|(_, jingle)| jingle).collect());
        }
        files.notices = self
            .notices
            .into_iter()
            .map(|((station, code, name), count)| FileNotice {
                station,
                code,
                name,
                count: (code != NoticeCode::MediaRemoteStorage).then_some(count),
            })
            .collect();
        Ok(files)
    }

    /// Notes only what it finds out itself, and not what the plan knew before.
    fn work_through(&mut self) -> Result<(), ImportError> {
        let (job, plan) = (self.job, self.plan);
        job.monitor.begin(Phase::Files, plan.bytes);
        self.similar = self.runtime.block_on(find_by_path(self.db, &plan.media))?;
        if plan.files.values().any(|uses| uses.song.is_some()) {
            let music_dir = Path::new(&job.config.music_dir);
            fs::create_dir_all(music_dir).map_err(|error| self.disk_error(music_dir, error))?;
        }
        let mut left = plan.files.len();
        if left > 0 {
            archive::for_each_file(
                &job.archive,
                &mut |path| {
                    job.monitor.check()?;
                    Ok(plan.files.contains_key(path))
                },
                &mut |entry, content| {
                    self.take(&entry, content)?;
                    left -= 1;
                    Ok(if left == 0 {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    })
                },
            )?;
        }
        // Every cover had its turn.
        if !self.covers.settled.is_empty() {
            if let Err(error) = self.covers.journal.remove(&self.covers.settled) {
                tracing::warn!(%error, "the next import from AzuraCast looks for covers again");
            }
        }
        self.use_library()?;
        self.forget_deleted_songs()
    }

    fn note(&mut self, station: i64, code: NoticeCode, name: Option<&str>) {
        *self.notices.entry((station, code, name.map(str::to_owned))).or_insert(0) += 1;
    }

    fn take(&mut self, entry: &Entry<'_>, source: &mut dyn Read) -> Result<(), ImportError> {
        let (job, plan) = (self.job, self.plan);
        job.monitor.check()?;
        let Some(uses) = plan.files.get(entry.path) else {
            return Ok(());
        };
        job.monitor.show(entry.path);
        let mut content = Content {
            source,
            monitor: &job.monitor,
            read: 0,
        };
        let result = match uses.cover {
            Some(cover) => self.take_cover(cover, entry, &mut content),
            None => self.take_audio(uses, entry, &mut content),
        };
        job.monitor.advance(entry.bytes.saturating_sub(content.read));
        result
    }

    fn take_audio(&mut self, uses: &Uses<'_>, entry: &Entry<'_>, content: &mut Content<'_>) -> Result<(), ImportError> {
        // For as long as the hidden file exists, as `Beside` demands.
        let turn = uses.song.is_some().then(|| LIBRARY_FILES.blocking_lock());
        let unpacked = self.unpack(uses, entry, content);
        let Some(unpacked) = usable(entry.path, unpacked)? else {
            for jingle in &uses.jingles {
                self.note(jingle.station.id, NoticeCode::JinglesUnplayable, Some(&jingle.playlist.name));
            }
            for recording in &uses.recordings {
                self.note(recording.station.id, NoticeCode::MediaUnusable, None);
            }
            drop(turn);
            if let Some(song) = &uses.song {
                self.finish_song(song, None)?;
            }
            return Ok(());
        };
        self.make_jingles(&uses.jingles, &unpacked.file.0, unpacked.bytes)?;
        self.keep_recordings(uses, &unpacked, entry.path)?;
        if let Some(song) = &uses.song {
            let stored = self.runtime.block_on(self.add_song(song, &unpacked));
            let stored = usable(entry.path, stored)?;
            if let Some(stored) = stored.as_ref().filter(|stored| stored.is_new) {
                self.added.insert(unpacked.hash.clone(), stored.id);
            }
            drop(unpacked);
            // Writing the cover takes it again.
            drop(turn);
            self.finish_song(song, stored)?;
        }
        Ok(())
    }

    /// Writes the content to a hidden file on the disk where it is needed.
    fn unpack(&mut self, uses: &Uses<'_>, entry: &Entry<'_>, content: &mut Content<'_>) -> Result<Unpacked, Stop> {
        let folder = self.folder_for(uses)?;
        check_space(&folder, entry.bytes)?;
        let file = Beside::of(&folder.join(entry.path.rsplit('/').next().unwrap_or_default()));
        let mut output = File::create_new(&file.0).map_err(|error| self.stop(&file.0, error))?;
        let mut hasher = uses.song.is_some().then(Sha256::new);
        let mut bytes = 0;
        loop {
            let count = content.read(&mut self.buffer)?;
            if count == 0 {
                break;
            }
            let piece = &self.buffer[..count];
            output.write_all(piece).map_err(|error| self.stop(&file.0, error))?;
            if let Some(hasher) = &mut hasher {
                hasher.update(piece);
            }
            bytes += count as u64;
        }
        if bytes == 0 {
            return Err(Stop::File("it is empty".into()));
        }
        if let Some(modified) = entry.modified {
            // Not every file system knows every time.
            let _ = output.set_modified(modified);
        }
        Ok(Unpacked {
            file,
            bytes,
            hash: hasher.map(|hasher| hex::encode(hasher.finalize())).unwrap_or_default(),
        })
    }

    fn folder_for(&self, uses: &Uses<'_>) -> Result<PathBuf, Stop> {
        let config = &self.job.config;
        if let Some(song) = &uses.song {
            let place = library_path(&config.music_dir, &song.place)?;
            // Folders are only made for songs that stay.
            let existing = place.ancestors().skip(1).find(|folder| folder.is_dir());
            return Ok(existing.unwrap_or(Path::new(&config.music_dir)).to_owned());
        }
        let recording = uses
            .recordings
            .first()
            .map(|recording| (&config.recordings_dir, recording.station_id));
        let jingle = uses.jingles.first().map(|jingle| (&config.jingles_dir, jingle.station_id));
        let Some((directory, station_id)) = recording.or(jingle) else {
            return Err(Stop::File("nothing needs it".into()));
        };
        self.station_folder(directory, station_id)
    }

    fn station_folder(&self, directory: &str, station_id: Uuid) -> Result<PathBuf, Stop> {
        let folder = Path::new(directory).join(station_id.to_string());
        fs::create_dir_all(&folder).map_err(|error| self.stop(&folder, error))?;
        Ok(folder)
    }

    /// The song for a file: one that is there already, or a new one.
    async fn add_song(&self, song: &SongUse<'_>, unpacked: &Unpacked) -> Result<StoredSong, Stop> {
        let music_dir = &self.job.config.music_dir;
        let media = song.media;
        let _turn = FILES_OF_SONGS.lock().await;
        let known = match self.added.get(&unpacked.hash) {
            Some(id) => Some(*id),
            None => match self.find_same_file(&unpacked.hash).await? {
                Some(id) => Some(id),
                None => self.find_same_audio(media, &unpacked.file.0),
            },
        };
        if let Some(id) = known {
            let is_unfinished = self.covers.unfinished.contains(&id) && !self.covers.settled.contains(&id);
            return Ok(StoredSong {
                id,
                is_new: false,
                wants_cover: song.cover.is_some() && is_unfinished && self.lacks_cover(id).await?,
            });
        }

        let id = Uuid::new_v4();
        let has_cover = read_embedded_cover(unpacked.file.0.to_string_lossy().into_owned()).await.is_some();
        let wants_cover = song.cover.is_some() && !has_cover;
        if wants_cover {
            // Before the song is there: nothing may come between the two.
            let journal = &self.covers.journal;
            journal.add(id).map_err(|error| self.disk_error(&journal.0, error))?;
        }
        let names = resolve_song_metadata(
            media.path.rsplit('/').next().unwrap_or_default(),
            Some(&media.title),
            Some(&media.artist),
            Some(&media.album),
            &DiscoveredMedia::default(),
        );
        let (relative, path) = self.reserve(&song.place).await?;
        let moved = fs::rename(&unpacked.file.0, &path).and_then(|()| fs::metadata(&path));
        let metadata = match moved {
            Ok(metadata) => metadata,
            Err(error) => {
                let _ = fs::remove_file(&path);
                return Err(self.stop(&path, error));
            }
        };
        let size = unpacked.bytes as i64;
        let params = InsertSongParams {
            id,
            title: clean(&names.title, MAX_TEXT_CHARS),
            artist: clean(&names.artist, MAX_TEXT_CHARS),
            album: clean(&names.album, MAX_TEXT_CHARS),
            has_cover,
            file_path: relative.clone(),
            file_size: size,
            mime_type: mime_from_ext(&relative).to_owned(),
            duration: (media.seconds.round() as i32).max(1),
            uploaded_by: Some(self.job.user_id),
            origin: SongOrigin::Api.as_str().to_owned(),
            audio_hash: Some(unpacked.hash.clone()),
            ..InsertSongParams::default()
        };
        if let Err(error) = insert_song_record(self.db, &params).await {
            let _ = fs::remove_file(&path);
            return Err(Stop::Import(error.into()));
        }
        // The song is there; without this row the next scan adds it.
        upsert_library_file(
            self.db,
            &relative,
            Some(id),
            Some(unpacked.hash.clone()),
            size,
            unix_mtime(&metadata),
        )
        .await
        .map_err(ImportError::from)?;
        // The background job does this again.
        if let Err(error) = artist_lists::settle(self.db, Some(music_dir), id).await {
            tracing::warn!(song_id = %id, %error, "an imported song has no list of artists yet");
        }
        Ok(StoredSong {
            id,
            is_new: true,
            wants_cover,
        })
    }

    /// Somebody may have given it one since.
    async fn lacks_cover(&self, song: Uuid) -> Result<bool, ImportError> {
        let lacks_cover = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM songs WHERE id = $1 AND NOT has_cover)")
            .bind(song)
            .fetch_one(self.db)
            .await?;
        Ok(lacks_cover)
    }

    async fn find_same_file(&self, hash: &str) -> Result<Option<Uuid>, ImportError> {
        let songs: Vec<(Uuid, String)> = sqlx::query_as("SELECT id, file_path FROM songs WHERE audio_hash = $1 ORDER BY created_at, id")
            .bind(hash)
            .fetch_all(self.db)
            .await?;
        let music_dir = &self.job.config.music_dir;
        let song = songs
            .into_iter()
            .find(|(_, path)| Path::new(&resolve_audio_path(music_dir, path)).is_file());
        Ok(song.map(|(id, _)| id))
    }

    /// A song at the same path whose file differs in its tags only.
    fn find_same_audio(&self, media: &Media, file: &Path) -> Option<Uuid> {
        let mut own = None;
        for song in self.similar.get(&media.id)? {
            let path = resolve_audio_path(&self.job.config.music_dir, &song.file_path);
            let path = Path::new(&path);
            if !path.is_file() {
                continue;
            }
            let theirs = song.content_hash.clone().or_else(|| content_hash_blocking(path));
            let own = own.get_or_insert_with(|| content_hash_blocking(file).unwrap_or_default());
            if !own.is_empty() && theirs.as_deref() == Some(own.as_str()) {
                return Some(song.id);
            }
        }
        None
    }

    /// Takes a name for a song by creating an empty file, so that no upload
    /// gets the same one. Expects [`FILES_OF_SONGS`].
    async fn reserve(&self, place: &str) -> Result<(String, PathBuf), Stop> {
        for number in 1..=MAX_SAME_NAMES {
            let relative = if number == 1 {
                place.to_owned()
            } else {
                suffixed_name(place, number)
            };
            // The name of a song whose file is gone is not free either.
            let is_known: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM library_files WHERE path = $1 AND song_id IS NOT NULL)")
                .bind(&relative)
                .fetch_one(self.db)
                .await
                .map_err(ImportError::from)?;
            if is_known {
                continue;
            }
            let path = library_path(&self.job.config.music_dir, &relative)?;
            if let Some(folder) = path.parent() {
                fs::create_dir_all(folder).map_err(|error| self.stop(folder, error))?;
            }
            match File::create_new(&path) {
                Ok(_) => return Ok((relative, path)),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(self.stop(&path, error)),
            }
        }
        Err(Stop::File("too many files have the same name".into()))
    }

    /// Notes what became of a song, and gives it its cover if that is there.
    fn finish_song(&mut self, song: &SongUse<'_>, stored: Option<StoredSong>) -> Result<(), ImportError> {
        let number = song.media.id;
        let cover = self.covers.files.remove(&number);
        let mut waiting = None;
        if let Some(stored) = stored {
            for number in std::iter::once(&number).chain(&song.others) {
                self.files.songs.insert(*number, stored.id);
            }
            self.job.monitor.count(|counts| {
                if stored.is_new {
                    counts.songs += 1;
                } else {
                    counts.known_songs += 1;
                }
            });
            if song.cover.is_some() {
                self.covers.settled.insert(stored.id);
            }
            waiting = stored.wants_cover.then_some(stored.id);
        } else {
            self.note(song.station.id, NoticeCode::MediaUnusable, None);
        }
        if let Some(cover) = cover {
            if let Some(id) = waiting.take() {
                // One that cannot be read is no image either.
                self.write_cover(song.station.id, id, fs::read(&cover).unwrap_or_default())?;
            }
            let _ = fs::remove_file(&cover);
        }
        self.covers.songs.insert(number, waiting);
        Ok(())
    }

    fn take_cover(&mut self, cover: CoverUse, entry: &Entry<'_>, content: &mut Content<'_>) -> Result<(), ImportError> {
        let song = self.covers.songs.get(&cover.media).copied();
        if song == Some(None) {
            return Ok(());
        }
        let mut data = Vec::new();
        // Nothing is no image, so larger ones count as failed.
        if entry.bytes <= MAX_COVER_BYTES as u64 {
            loop {
                let count = content.read(&mut self.buffer)?;
                if count == 0 {
                    break;
                }
                data.extend_from_slice(&self.buffer[..count]);
            }
        }
        if let Some(song) = song.flatten() {
            self.covers.songs.insert(cover.media, None);
            return self.write_cover(cover.station, song, data);
        }
        let folder = &self.covers.folder;
        let path = folder.join(cover.media.to_string());
        fs::create_dir_all(folder).map_err(|error| self.disk_error(folder, error))?;
        check_space(folder, data.len() as u64)?;
        fs::write(&path, data).map_err(|error| self.disk_error(&path, error))?;
        self.covers.files.insert(cover.media, path);
        Ok(())
    }

    fn write_cover(&mut self, station: i64, song: Uuid, data: Vec<u8>) -> Result<(), ImportError> {
        let music_dir = &self.job.config.music_dir;
        let bytes = data.len() as u64;
        let written = Cover::new(data).and_then(|cover| {
            let change = Change::Cover(Some(cover));
            self.runtime.block_on(rewrite(self.db, music_dir, song, change))
        });
        let Err(error) = written else { return Ok(()) };
        if error.code() == "SONG_DISK_FULL" {
            // A copy of the song gets the cover. The next import tries again.
            let song_bytes: Option<i64> = self.runtime.block_on(
                sqlx::query_scalar("SELECT file_size FROM songs WHERE id = $1")
                    .bind(song)
                    .fetch_optional(self.db),
            )?;
            let song_bytes = song_bytes.unwrap_or(0).unsigned_abs();
            return Err(ImportError::NoSpace {
                needed: bytes.saturating_add(song_bytes).saturating_add(RESERVED_BYTES),
                free: free_bytes(Path::new(music_dir)).unwrap_or(0),
            });
        }
        tracing::warn!(song_id = %song, %error, "a cover of an AzuraCast backup was left out");
        self.note(station, NoticeCode::CoversFailed, None);
        Ok(())
    }

    /// Gives every playlist that wants the file a copy of its own.
    fn make_jingles(&mut self, jingles: &[JingleUse<'_>], file: &Path, bytes: u64) -> Result<(), ImportError> {
        if jingles.is_empty() {
            return Ok(());
        }
        let clip = self.runtime.block_on(analyze_clip(file));
        for jingle in jingles {
            let made = match &clip {
                Some(clip) => usable(&jingle.media.path, self.make_jingle(jingle, file, bytes, clip))?,
                None => None,
            };
            match made {
                Some(made) => self.jingles.entry(jingle.playlist.id).or_default().push((jingle.position, made)),
                None => self.note(jingle.station.id, NoticeCode::JinglesUnplayable, Some(&jingle.playlist.name)),
            }
        }
        Ok(())
    }

    fn make_jingle(&self, jingle: &JingleUse<'_>, file: &Path, bytes: u64, clip: &ClipAnalysis) -> Result<NewJingle, Stop> {
        let id = Uuid::new_v4();
        let extension = jingle.media.path.rsplit('.').next().unwrap_or_default().to_lowercase();
        let folder = self.station_folder(&self.job.config.jingles_dir, jingle.station_id)?;
        check_space(&folder, bytes)?;
        let path = folder.join(format!("{id}.{extension}"));
        fs::copy(file, &path).map_err(|error| self.stop(&path, error))?;
        Ok(NewJingle::new(id, jingle_name(jingle.media), &path, bytes, clip))
    }

    fn keep_recordings(&mut self, uses: &Uses<'_>, unpacked: &Unpacked, file: &str) -> Result<(), ImportError> {
        let count = uses.recordings.len();
        if count == 0 {
            return Ok(());
        }
        let measured = audio_duration_seconds(&unpacked.file.0).map(|seconds| (seconds * 1000.0).round() as i64);
        for (index, recording) in uses.recordings.iter().enumerate() {
            // They are large, so the last one is moved if nobody else needs it.
            let may_move = index + 1 == count && uses.song.is_none();
            match usable(file, self.keep_recording(recording, unpacked, may_move, measured))? {
                Some(stored) => {
                    self.files.recordings.insert(recording.broadcast.id, stored);
                }
                None => self.note(recording.station.id, NoticeCode::MediaUnusable, None),
            }
        }
        Ok(())
    }

    /// Names the file as [`crate::live::recorder::Recorder`] does.
    fn keep_recording(
        &self,
        recording: &RecordingUse<'_>,
        unpacked: &Unpacked,
        may_move: bool,
        measured: Option<i64>,
    ) -> Result<StoredRecording, Stop> {
        let broadcast = recording.broadcast;
        let folder = self.station_folder(&self.job.config.recordings_dir, recording.station_id)?;
        let streamers = &recording.station.streamers;
        let streamer = streamers.iter().find(|streamer| Some(streamer.id) == broadcast.streamer_id);
        let show = match streamer {
            Some(streamer) if streamer.display_name.trim().is_empty() => streamer.username.as_str(),
            Some(streamer) => streamer.display_name.as_str(),
            None => "live",
        };
        let started_at = broadcast.started_at.with_timezone(&Local).format("%Y-%m-%d_%H-%M-%S");
        let base = format!("{started_at}_{}", file_name_part(show));
        let extension = recording.format.extension();
        let mut name = format!("{base}.{extension}");
        let mut number = 1;
        while folder.join(&name).exists() {
            number += 1;
            name = format!("{base}-{number}.{extension}");
        }
        let path = folder.join(&name);
        let stored = if may_move {
            fs::rename(&unpacked.file.0, &path)
        } else {
            check_space(&folder, unpacked.bytes)?;
            fs::copy(&unpacked.file.0, &path).map(|_| ())
        };
        stored.map_err(|error| self.stop(&path, error))?;
        let announced = broadcast
            .ended_at
            .map(|ended_at| (ended_at - broadcast.started_at).num_milliseconds())
            .filter(|length| *length > 0);
        Ok(StoredRecording {
            path: Some(format!("{}/{name}", recording.station_id)),
            format: recording.format,
            bytes: unpacked.bytes as i64,
            error: None,
            duration_ms: measured.or(announced),
        })
    }

    /// Looks for what is not in the archive among the songs of the library.
    fn use_library(&mut self) -> Result<(), ImportError> {
        let (job, plan) = (self.job, self.plan);
        for (station, media) in &plan.absent_songs {
            match self.in_library(media).map(|song| song.id) {
                Some(id) => {
                    self.files.songs.insert(media.id, id);
                    job.monitor.count(|counts| counts.known_songs += 1);
                }
                None => self.miss(station, media),
            }
        }
        for jingle in &plan.absent_jingles {
            job.monitor.check()?;
            let path = self
                .in_library(jingle.media)
                .map(|song| PathBuf::from(resolve_audio_path(&job.config.music_dir, &song.file_path)));
            let file = path.and_then(|path| Some((fs::metadata(&path).ok().filter(fs::Metadata::is_file)?.len(), path)));
            match file {
                Some((bytes, path)) => self.make_jingles(std::slice::from_ref(jingle), &path, bytes)?,
                None => self.miss(jingle.station, jingle.media),
            }
        }
        Ok(())
    }

    fn in_library(&self, media: &Media) -> Option<&LibrarySong> {
        choose(self.similar.get(&media.id)?, media)
    }

    fn miss(&mut self, station: &Station, media: &Media) {
        if self.missing.insert(media.id) {
            let is_local = self.job.source.archive_path(media).is_some();
            let code = if is_local {
                NoticeCode::MediaMissing
            } else {
                NoticeCode::MediaRemoteStorage
            };
            self.note(station.id, code, None);
        }
    }

    /// An import takes hours, and nobody is kept from deleting songs meanwhile.
    fn forget_deleted_songs(&mut self) -> Result<(), ImportError> {
        let ids: Vec<Uuid> = self.files.songs.values().copied().collect();
        let left: Vec<Uuid> = self.runtime.block_on(
            sqlx::query_scalar("SELECT id FROM songs WHERE id = ANY($1)")
                .bind(&ids)
                .fetch_all(self.db),
        )?;
        let left: HashSet<Uuid> = left.into_iter().collect();
        self.files.songs.retain(|_, id| left.contains(id));
        Ok(())
    }

    fn stop(&self, path: &Path, error: io::Error) -> Stop {
        let is_about_the_name = matches!(
            error.kind(),
            ErrorKind::NotFound
                | ErrorKind::NotADirectory
                | ErrorKind::IsADirectory
                | ErrorKind::AlreadyExists
                | ErrorKind::InvalidInput
                | ErrorKind::InvalidFilename
        );
        if is_about_the_name {
            Stop::File(format!("{}: {error}", path.display()))
        } else {
            Stop::Import(self.disk_error(path, error))
        }
    }

    fn disk_error(&self, path: &Path, error: io::Error) -> ImportError {
        if error.kind() != ErrorKind::StorageFull {
            return ImportError::io(path, error);
        }
        let (_, done, total, _) = self.job.monitor.progress();
        ImportError::NoSpace {
            needed: total.saturating_sub(done),
            free: free_bytes(path.parent().unwrap_or(path)).unwrap_or(0),
        }
    }
}

/// Refuses a file that would not leave enough for everybody else on the disk.
fn check_space(folder: &Path, bytes: u64) -> Result<(), ImportError> {
    let free = free_bytes(folder).map_err(|error| ImportError::Failed(error.to_string()))?;
    let needed = bytes.saturating_add(RESERVED_BYTES);
    if free < needed {
        return Err(ImportError::NoSpace { needed, free });
    }
    Ok(())
}

fn library_path(music_dir: &str, relative: &str) -> Result<PathBuf, Stop> {
    resolve_library_path(music_dir, relative).map_err(|error| Stop::File(error.to_string()))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use chrono::{TimeDelta, TimeZone, Utc};
    use zip::write::FullFileOptions;
    use zip::ZipWriter;

    use super::super::archive::Contents;
    use super::super::models::Selection;
    use super::super::source::{Source, Streamer};
    use super::super::testsupport::{config, everything, job, media, playlist, source, station, MEDIA_STORAGE};
    use super::*;
    use crate::songs::models::Song;
    use crate::songs::repository::find_all_songs;
    use crate::songs::scan::scan_library;
    use crate::test_db::run_with_test_db;

    const MEDIA: &str = "var/azuracast/stations/test/media";
    const RECORDINGS: &str = "var/azuracast/stations/test/recordings";
    const MODIFIED: u32 = 1_700_000_000;
    const JPEG: &[u8] = b"\xFF\xD8\xFF\xE0 a cover";

    /// A second of audio, different for every number.
    fn wav(number: u32) -> Vec<u8> {
        const RATE: u32 = 44_100;
        let bytes = RATE * 2;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        for value in [1u16, 1] {
            wav.extend_from_slice(&value.to_le_bytes());
        }
        wav.extend_from_slice(&RATE.to_le_bytes());
        wav.extend_from_slice(&bytes.to_le_bytes());
        for value in [2u16, 16] {
            wav.extend_from_slice(&value.to_le_bytes());
        }
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&bytes.to_le_bytes());
        let half = 20 + number * 7;
        for index in 0..RATE {
            let sample = if (index / half).is_multiple_of(2) { 8_000i16 } else { -8_000 };
            wav.extend_from_slice(&sample.to_le_bytes());
        }
        wav
    }

    fn in_media(path: &str) -> String {
        format!("{MEDIA}/{path}")
    }

    fn cover_of(number: i64) -> String {
        in_media(&format!(".albumart/{}.jpg", media(number, "").unique_id))
    }

    /// Writes the archive of the job in this order.
    fn pack(job: &mut Job, dir: &Path, files: &[(String, Vec<u8>)]) {
        job.archive = dir.join("backup.zip");
        let mut zip = ZipWriter::new(File::create(&job.archive).unwrap());
        for (path, content) in files {
            let mut time = [1; 5];
            time[1..].copy_from_slice(&MODIFIED.to_le_bytes());
            let mut options = FullFileOptions::default();
            options.add_extra_data(0x5455, time, false).unwrap();
            zip.start_file(path.as_str(), options).unwrap();
            zip.write_all(content).unwrap();
        }
        zip.finish().unwrap();
        let sizes: Vec<(&str, u64)> = files.iter().map(|(path, content)| (path.as_str(), content.len() as u64)).collect();
        job.contents = Contents::of(&sizes);
    }

    async fn admin(db: &PgPool) -> Uuid {
        sqlx::query_scalar("INSERT INTO users (username, password_hash) VALUES ('admin', 'x') RETURNING id")
            .fetch_one(db)
            .await
            .unwrap()
    }

    async fn insert_song(db: &PgPool, title: &str, path: &str) -> Uuid {
        sqlx::query_scalar("INSERT INTO songs (title, file_path) VALUES ($1, $2) RETURNING id")
            .bind(title)
            .bind(path)
            .fetch_one(db)
            .await
            .unwrap()
    }

    /// Every file below a folder, hidden ones too.
    fn files_below(folder: impl AsRef<Path>) -> Vec<String> {
        let root = folder.as_ref();
        let mut found = Vec::new();
        let mut folders = vec![root.to_owned()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).into_iter().flatten() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    found.push(path.strip_prefix(root).unwrap().to_str().unwrap().to_owned());
                }
            }
        }
        found.sort();
        found
    }

    async fn assert_scan_finds_nothing(db: &PgPool, job: &Job) {
        sqlx::query("DELETE FROM library_scan").execute(db).await.unwrap();
        let report = scan_library(db, &job.config.music_dir, None).await.unwrap();
        let changes = [
            report.added,
            report.renamed,
            report.reimported,
            report.marked_missing,
            report.restored,
            report.skipped_duplicates,
        ];
        assert_eq!(changes, [0; 6], "{report:?}");
    }

    /// Station number, code, name and count.
    fn notices(files: &Files) -> Vec<(i64, NoticeCode, Option<&str>, Option<u64>)> {
        let notices = files.notices.iter();
        notices
            .map(|notice| (notice.station, notice.code, notice.name.as_deref(), notice.count))
            .collect()
    }

    async fn find(db: &PgPool, id: Uuid) -> Song {
        crate::songs::repository::find_song_by_id(db, id).await.unwrap().unwrap()
    }

    #[tokio::test]
    async fn an_import_can_be_repeated() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let dir = tempfile::tempdir().unwrap();
            let user = admin(db).await;
            let make = || {
                let songs = vec![media(1, "Rock/a.wav"), media(2, "Rock/b.wav"), media(3, "c.wav")];
                let source = source(vec![station(1, "One"), station(2, "Two")], songs);
                let selection = everything(&source);
                let mut job = job(source, selection, config(dir.path()), user);
                // One cover before its song, one after it, and one that is
                // none.
                let files = [
                    (cover_of(1), JPEG.to_vec()),
                    (cover_of(3), b"no image".to_vec()),
                    (in_media("Rock/a.wav"), wav(1)),
                    (in_media("Rock/b.wav"), wav(2)),
                    (cover_of(2), JPEG.to_vec()),
                    (in_media("c.wav"), wav(3)),
                ];
                pack(&mut job, dir.path(), &files);
                Arc::new(job)
            };

            let first = make();
            let files = import(db, &first).await.unwrap();
            let counts = first.monitor.counts();
            assert_eq!((files.songs.len(), counts.songs, counts.known_songs), (3, 3, 0));
            assert_eq!(notices(&files), [(1, NoticeCode::CoversFailed, None, Some(1))]);
            let (_, done, total, _) = first.monitor.progress();
            assert_eq!(done, total);
            let on_disk = ["one/Rock/a.wav", "one/Rock/b.wav", "one/c.wav"];
            assert_eq!(files_below(&first.config.music_dir), on_disk);
            assert!(!Path::new(&first.config.backup_dir).join("azuracast/.work/covers").exists());

            let mut has_cover = Vec::new();
            for number in 1..=3 {
                has_cover.push(find(db, files.songs[&number]).await.has_cover);
            }
            assert_eq!(has_cover, [true, true, false]);
            let song = find(db, files.songs[&3]).await;
            assert_eq!((song.title.as_str(), song.artist.as_str()), ("Song 3", "Artist 3"));
            assert_eq!(song.artists, ["Artist 3"]);
            assert_eq!((song.duration, song.mime_type.as_str()), (180, "audio/wav"));
            assert_eq!((song.uploaded_by, song.origin.as_str()), (Some(user), "api"));
            let modified = fs::metadata(Path::new(&first.config.music_dir).join("one/c.wav"))
                .unwrap()
                .modified();
            assert_eq!(modified.unwrap(), UNIX_EPOCH + Duration::from_secs(MODIFIED.into()));
            assert_scan_finds_nothing(db, &first).await;

            let second = make();
            let again = import(db, &second).await.unwrap();
            assert_eq!(again.songs, files.songs);
            let counts = second.monitor.counts();
            assert_eq!((counts.songs, counts.known_songs), (0, 3));
            assert_eq!(find_all_songs(db).await.unwrap().len(), 3);
            assert_eq!(files_below(&second.config.music_dir), on_disk);
            assert_scan_finds_nothing(db, &second).await;
        })
        .await;
    }

    #[tokio::test]
    async fn the_same_file_is_used_and_another_one_with_its_name_is_not_replaced() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let dir = tempfile::tempdir().unwrap();
            let user = admin(db).await;
            let source = source(vec![station(1, "One")], vec![media(1, "known.wav"), media(2, "taken.wav")]);
            let selection = everything(&source);
            let mut job = job(source, selection, config(dir.path()), user);
            pack(
                &mut job,
                dir.path(),
                &[(in_media("known.wav"), wav(1)), (in_media("taken.wav"), wav(2))],
            );
            let music = PathBuf::from(&job.config.music_dir);
            fs::create_dir_all(music.join("one")).unwrap();
            fs::write(music.join("mine.wav"), wav(1)).unwrap();
            fs::write(music.join("one/taken.wav"), "something else").unwrap();
            let known = insert_song(db, "Mine", "mine.wav").await;
            sqlx::query("UPDATE songs SET audio_hash = $1")
                .bind(hex::encode(Sha256::digest(wav(1))))
                .execute(db)
                .await
                .unwrap();

            let files = import(db, &Arc::new(job)).await.unwrap();
            assert_eq!(files.songs[&1], known);
            assert_eq!(find(db, files.songs[&2]).await.file_path, "one/taken (2).wav");
            assert_eq!(files_below(&music), ["mine.wav", "one/taken (2).wav", "one/taken.wav"]);
            assert_eq!(fs::read(music.join("one/taken.wav")).unwrap(), b"something else");
        })
        .await;
    }

    #[tokio::test]
    async fn a_file_can_be_a_song_and_a_jingle() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let dir = tempfile::tempdir().unwrap();
            let user = admin(db).await;
            let mut idents = playlist(10, "Idents");
            idents.is_jingle = true;
            idents.media = vec![3, 2, 1];
            let mut more = idents.clone();
            (more.id, more.name, more.media) = (11, "More".into(), vec![1]);
            let mut songs = playlist(12, "Songs");
            songs.media = vec![1, 4];
            let mut one = station(1, "One");
            one.playlists = vec![idents, more, songs];
            let mut untitled = media(3, "Jingles/Station ID.wav");
            (untitled.title, untitled.artist) = (String::new(), String::new());
            let all = vec![
                media(1, "a.wav"),
                media(2, "Jingles/broken.wav"),
                untitled,
                media(4, "notes.txt"),
                media(5, "unwanted.wav"),
            ];
            let source = source(vec![one], all);
            let mut selection = everything(&source);
            selection.stations[0].media = MediaChoice::Playlists;
            let mut job = job(source, selection, config(dir.path()), user);
            let files = [
                (in_media("a.wav"), wav(1)),
                (in_media("Jingles/broken.wav"), b"no audio".to_vec()),
                (in_media("Jingles/Station ID.wav"), wav(3)),
                (in_media("notes.txt"), b"text".to_vec()),
                (in_media("unwanted.wav"), wav(5)),
            ];
            pack(&mut job, dir.path(), &files);
            let size = wav(1).len() as u64;
            let job = Arc::new(job);
            let needed = needed_bytes(db, &job).await.unwrap();
            assert_eq!(needed.map(|(_, bytes)| bytes), [size, 3 * size + 8, 0, 0]);

            let files = import(db, &job).await.unwrap();
            assert_eq!(files.songs.keys().collect::<Vec<_>>(), [&1]);
            assert_eq!(files_below(&job.config.music_dir), ["one/a.wav"]);
            let names = |playlist: i64| -> Vec<&str> { files.jingles[&playlist].iter().map(|jingle| jingle.name.as_str()).collect() };
            assert_eq!(names(10), ["Station ID", "Artist 1 - Song 1"]);
            assert_eq!(names(11), ["Artist 1 - Song 1"]);
            assert_eq!(
                notices(&files),
                [
                    (1, NoticeCode::MediaUnusable, None, Some(1)),
                    (1, NoticeCode::JinglesUnplayable, Some("Idents"), Some(1)),
                ]
            );
            let jingles = Path::new(&job.config.jingles_dir).join(job.station_ids[&1].to_string());
            assert_eq!(files_below(&jingles).len(), 3);
            for jingle in files.jingles.values().flatten() {
                assert!(Path::new(&jingle.file_path).starts_with(&jingles) && Path::new(&jingle.file_path).is_file());
                assert!((900..=1100).contains(&jingle.duration_ms), "{}", jingle.duration_ms);
            }

            discard(&job.config, &[job.station_ids[&1]]).await;
            assert!(!jingles.exists());
            assert_eq!(files_below(&job.config.music_dir), ["one/a.wav"]);
        })
        .await;
    }

    #[tokio::test]
    async fn only_chosen_folders_are_unpacked() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let dir = tempfile::tempdir().unwrap();
            let user = admin(db).await;
            let songs = [(1, "Rock/a.wav"), (2, "Rock/Sub/b.wav"), (3, "Pop/c.wav"), (4, "d.wav")];
            let all = songs.iter().map(|(number, path)| media(*number, path)).collect();
            let source = source(vec![station(1, "One")], all);
            let mut selection = everything(&source);
            selection.stations[0].media = MediaChoice::Folders {
                folders: vec!["Rock".into(), String::new()],
            };
            let mut job = job(source, selection, config(dir.path()), user);
            let files: Vec<_> = songs.iter().map(|(number, path)| (in_media(path), wav(*number as u32))).collect();
            pack(&mut job, dir.path(), &files);
            let job = Arc::new(job);
            let files = import(db, &job).await.unwrap();
            assert_eq!(files.songs.len(), 3);
            assert!(files.notices.is_empty());
            assert_eq!(
                files_below(&job.config.music_dir),
                ["one/Rock/Sub/b.wav", "one/Rock/a.wav", "one/d.wav"]
            );
        })
        .await;
    }

    fn without_files(dir: &Path, user: Uuid, is_local: bool) -> Job {
        let mut songs = playlist(10, "Songs");
        songs.media = vec![1, 2, 3];
        let mut one = station(1, "One");
        one.playlists = vec![songs];
        let mut cued = media(1, "Rock/a.mp3");
        cued.has_manual_cues = true;
        let mut source: Source = source(vec![one], vec![cued, media(2, "b.mp3"), media(3, "c.mp3")]);
        source.storages.get_mut(&MEDIA_STORAGE).unwrap().is_local = is_local;
        let mut selection: Selection = everything(&source);
        selection.stations[0].media = MediaChoice::None;
        job(source, selection, config(dir), user)
    }

    #[tokio::test]
    async fn songs_without_a_file_are_found_by_their_path() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let dir = tempfile::tempdir().unwrap();
            let user = admin(db).await;
            let first = insert_song(db, "Another title", "old/Rock/a.mp3").await;
            insert_song(db, "Another title", "x/b.mp3").await;
            let second = insert_song(db, "Song 2", "y/b.mp3").await;
            // Two that could be it, and one that only ends the same.
            insert_song(db, "Another title", "x/c.mp3").await;
            insert_song(db, "Another title", "y/c.mp3").await;
            insert_song(db, "Song 3", "abc.mp3").await;

            type Expected = (i64, NoticeCode, Option<&'static str>, Option<u64>);
            let cues: Expected = (1, NoticeCode::ManualCuePoints, None, Some(1));
            let missing: Expected = (1, NoticeCode::MediaMissing, None, Some(1));
            let remote: Expected = (1, NoticeCode::MediaRemoteStorage, None, None);
            for (is_local, notice) in [(true, missing), (false, remote)] {
                let job = Arc::new(without_files(dir.path(), user, is_local));
                let files = import(db, &job).await.unwrap();
                assert_eq!(files.songs, HashMap::from([(1, first), (2, second)]));
                assert_eq!(job.monitor.counts().known_songs, 2);
                let mut expected = [notice, cues];
                expected.sort();
                assert_eq!(notices(&files), expected);
            }
        })
        .await;
    }

    #[tokio::test]
    async fn recordings_get_names_of_their_own() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let dir = tempfile::tempdir().unwrap();
            let user = admin(db).await;
            let started_at = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
            let broadcast = |id: i64, path: Option<&str>| Broadcast {
                id,
                streamer_id: Some(7),
                started_at,
                ended_at: Some(started_at + TimeDelta::seconds(60)),
                recording_path: path.map(str::to_owned),
            };
            let mut one = station(1, "One");
            one.streamers = vec![Streamer {
                id: 7,
                username: "ania".into(),
                password_hash: String::new(),
                display_name: "DJ Ania".into(),
                comments: String::new(),
                is_active: true,
                enforce_schedule: false,
                schedule: Vec::new(),
            }];
            one.broadcasts = vec![
                broadcast(1, Some("ania/stream_1.ogg")),
                broadcast(2, Some("ania/stream_2.ogg")),
                broadcast(3, Some("ania/gone.ogg")),
                broadcast(4, None),
            ];
            let source = source(vec![one], Vec::new());
            let selection = everything(&source);
            let mut job = job(source, selection, config(dir.path()), user);
            // The second one has no length of its own.
            let files = [
                (format!("{RECORDINGS}/ania/stream_1.ogg"), wav(1)),
                (format!("{RECORDINGS}/ania/stream_2.ogg"), b"cut off".to_vec()),
            ];
            pack(&mut job, dir.path(), &files);
            let job = Arc::new(job);
            let files = import(db, &job).await.unwrap();
            assert_eq!(notices(&files), [(1, NoticeCode::RecordingsMissing, None, Some(1))]);
            assert_eq!(files.recordings.len(), 2);
            let (first, second) = (&files.recordings[&1], &files.recordings[&2]);
            assert_eq!((first.format, first.duration_ms), (AudioFormat::Vorbis, Some(1000)));
            assert_eq!((second.bytes, second.duration_ms), (7, Some(60_000)));
            assert_ne!(first.path, second.path);
            let mut paths: Vec<String> = [first, second].iter().map(|stored| stored.path.clone().unwrap()).collect();
            paths.sort();
            assert_eq!(files_below(&job.config.recordings_dir), paths);
            assert!(paths.iter().all(|path| path.contains("_DJ_Ania")), "{paths:?}");
        })
        .await;
    }

    /// Cancels while it is read.
    struct Cancelling<'a>(&'a Monitor);

    impl Read for Cancelling<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.0.cancel();
            buffer.fill(1);
            Ok(buffer.len())
        }
    }

    #[tokio::test]
    async fn cancelling_leaves_no_hidden_files() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let dir = tempfile::tempdir().unwrap();
            let user = admin(db).await;
            let source = source(vec![station(1, "One")], vec![media(1, "a.wav"), media(2, "New/b.wav")]);
            let selection = everything(&source);
            let mut job = job(source, selection, config(dir.path()), user);
            pack(
                &mut job,
                dir.path(),
                &[(in_media("a.wav"), wav(1)), (in_media("New/b.wav"), wav(2))],
            );
            let job = Arc::new(job);
            let result = blocking({
                let (db, job, runtime) = (db.clone(), job.clone(), Handle::current());
                move || {
                    fs::create_dir_all(&job.config.music_dir).unwrap();
                    let plan = Plan::new(&job, None);
                    let mut unpacker = Unpacker::new(&db, &job, &plan, runtime);
                    let (first, second) = (in_media("a.wav"), in_media("New/b.wav"));
                    let entry = |path| Entry {
                        path,
                        bytes: 1 << 20,
                        modified: Some(SystemTime::now()),
                    };
                    unpacker.take(&entry(first.as_str()), &mut wav(1).as_slice())?;
                    unpacker.take(&entry(second.as_str()), &mut Cancelling(&job.monitor))
                }
            })
            .await;
            assert!(matches!(result, Err(ImportError::Cancelled)), "{result:?}");
            assert_eq!(files_below(&job.config.music_dir), ["one/a.wav"]);
            assert!(!Path::new(&job.config.music_dir).join("one/New").exists());
            assert_eq!(find_all_songs(db).await.unwrap().len(), 1);

            // Nothing more is unpacked, and what was added stays.
            assert!(matches!(import(db, &job).await.err(), Some(ImportError::Cancelled)));
            assert_eq!(files_below(&job.config.music_dir), ["one/a.wav"]);
        })
        .await;
    }

    /// Hands single files to an import that then stops as by a kill.
    async fn unpack_only(db: &PgPool, job: &Arc<Job>, files: Vec<(String, Vec<u8>)>) {
        let (db, job, runtime) = (db.clone(), job.clone(), Handle::current());
        blocking(move || {
            fs::create_dir_all(&job.config.music_dir).unwrap();
            let plan = Plan::new(&job, None);
            let mut unpacker = Unpacker::new(&db, &job, &plan, runtime);
            for (path, content) in &files {
                let entry = Entry {
                    path,
                    bytes: content.len() as u64,
                    modified: None,
                };
                unpacker.take(&entry, &mut content.as_slice())?;
            }
            Ok(())
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_retry_writes_the_covers_that_are_left() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let dir = tempfile::tempdir().unwrap();
            let user = admin(db).await;
            let source = source(vec![station(1, "One")], vec![media(1, "a.wav"), media(2, "mine.wav")]);
            let selection = everything(&source);
            let mut job = job(source, selection, config(dir.path()), user);
            let files = [
                (in_media("a.wav"), wav(1)),
                (in_media("mine.wav"), wav(2)),
                (cover_of(1), JPEG.to_vec()),
                (cover_of(2), JPEG.to_vec()),
            ];
            pack(&mut job, dir.path(), &files);
            let job = Arc::new(job);
            let music = PathBuf::from(&job.config.music_dir);
            fs::create_dir_all(&music).unwrap();
            fs::write(music.join("mine.wav"), wav(2)).unwrap();
            let mine = insert_song(db, "Mine", "mine.wav").await;
            sqlx::query("UPDATE songs SET audio_hash = $1")
                .bind(hex::encode(Sha256::digest(wav(2))))
                .execute(db)
                .await
                .unwrap();

            unpack_only(db, &job, files[..2].to_vec()).await;
            assert_eq!(job.monitor.counts().songs, 1);
            let journal = Path::new(&job.config.backup_dir).join(WORK).join("songs-without-cover");
            assert!(journal.exists());

            let files = import(db, &job).await.unwrap();
            assert!(files.notices.is_empty());
            assert_eq!(find_all_songs(db).await.unwrap().len(), 2);
            assert!(find(db, files.songs[&1]).await.has_cover);
            assert_eq!(files.songs[&2], mine);
            assert!(!find(db, mine).await.has_cover);
            assert!(
                fs::read(music.join("mine.wav")).unwrap() == wav(2),
                "a song of the user was changed"
            );
            assert!(!journal.exists());
        })
        .await;
    }

    #[test]
    fn the_journal_keeps_songs_of_other_imports() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal(dir.path().join("work/journal"));
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
        journal.add(first).unwrap();
        // Cut off by a kill.
        let mut file = OpenOptions::new().append(true).open(&journal.0).unwrap();
        file.write_all(b"0123").unwrap();
        journal.add(second).unwrap();
        assert_eq!(journal.read(), HashSet::from([first, second]));
        journal.remove(&HashSet::from([first])).unwrap();
        assert_eq!(journal.read(), HashSet::from([second]));
        journal.remove(&HashSet::from([second])).unwrap();
        assert!(!journal.0.exists());
    }

    #[tokio::test]
    async fn a_retry_needs_space_only_for_what_is_missing() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let dir = tempfile::tempdir().unwrap();
            let user = admin(db).await;
            let source = source(
                vec![station(1, "One")],
                vec![media(1, "a.wav"), media(2, "b.wav"), media(3, "c.wav")],
            );
            let selection = everything(&source);
            let mut job = job(source, selection, config(dir.path()), user);
            // Of a real size: it makes the first song larger.
            let cover = [JPEG, &[7; 200_000]].concat();
            let files = [
                (cover_of(1), cover.clone()),
                (in_media("a.wav"), wav(1)),
                (in_media("b.wav"), wav(2)),
                (in_media("c.wav"), wav(3)),
            ];
            pack(&mut job, dir.path(), &files);
            let job = Arc::new(job);
            let (song, cover) = (wav(1).len() as u64, cover.len() as u64);
            let work = Path::new(&job.config.backup_dir).join(WORK);
            let needed = needed_bytes(db, &job).await.unwrap();
            assert_eq!(needed[0], (PathBuf::from(&job.config.music_dir), 3 * song + cover));
            assert_eq!(needed[3], (work.clone(), cover));

            unpack_only(db, &job, files[..3].to_vec()).await;
            let needed = needed_bytes(db, &job).await.unwrap();
            assert_eq!(needed[0].1, song);
        })
        .await;
    }

    #[tokio::test]
    async fn a_file_that_does_not_fit_is_not_begun() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let dir = tempfile::tempdir().unwrap();
            let user = admin(db).await;
            let source = source(vec![station(1, "One")], vec![media(1, "a.wav")]);
            let selection = everything(&source);
            let mut job = job(source, selection, config(dir.path()), user);
            pack(&mut job, dir.path(), &[(in_media("a.wav"), wav(1))]);
            let job = Arc::new(job);
            let result = blocking({
                let (db, job, runtime) = (db.clone(), job.clone(), Handle::current());
                move || {
                    fs::create_dir_all(&job.config.music_dir).unwrap();
                    let plan = Plan::new(&job, None);
                    let path = in_media("a.wav");
                    let entry = Entry {
                        path: &path,
                        bytes: 1 << 60,
                        modified: None,
                    };
                    Unpacker::new(&db, &job, &plan, runtime).take(&entry, &mut Cancelling(&job.monitor))
                }
            })
            .await;
            assert!(matches!(result, Err(ImportError::NoSpace { .. })), "{result:?}");
            assert!(!job.monitor.is_cancelled(), "it was read");
            assert!(files_below(&job.config.music_dir).is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn recordings_that_would_be_deleted_soon_are_left_out() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let dir = tempfile::tempdir().unwrap();
            let user = admin(db).await;
            sqlx::query("UPDATE system_settings SET recordings_days = 30")
                .execute(db)
                .await
                .unwrap();
            let broadcast = |id: i64, days: i64, has_end: bool| {
                let started_at = Utc::now() - TimeDelta::days(days);
                Broadcast {
                    id,
                    streamer_id: None,
                    started_at,
                    ended_at: has_end.then(|| started_at + TimeDelta::hours(1)),
                    recording_path: Some(format!("{id}.ogg")),
                }
            };
            let mut one = station(1, "One");
            one.broadcasts = vec![broadcast(1, 29, true), broadcast(2, 31, true), broadcast(3, 31, false)];
            let source = source(vec![one], Vec::new());
            let selection = everything(&source);
            let mut job = job(source, selection, config(dir.path()), user);
            let files = [1, 2, 3].map(|number| (format!("{RECORDINGS}/{number}.ogg"), wav(number)));
            pack(&mut job, dir.path(), &files);
            let job = Arc::new(job);
            assert_eq!(needed_bytes(db, &job).await.unwrap()[2].1, wav(1).len() as u64);

            let files = import(db, &job).await.unwrap();
            assert_eq!(files.recordings.keys().collect::<Vec<_>>(), [&1]);
            assert_eq!(notices(&files), [(1, NoticeCode::RecordingsExpired, None, Some(2))]);
            assert_eq!(files_below(&job.config.recordings_dir).len(), 1);
        })
        .await;
    }

    #[test]
    fn paths_and_names_are_made_safe() {
        assert_eq!(safe_path("one/ Artist /AC\\DC.mp3").as_deref(), Some("one/Artist/AC_DC.mp3"));
        assert_eq!(safe_path("one/../../a.mp3"), None);
        assert_eq!(safe_path("one/cover.jpg"), None);
        let long = safe_path(&format!("one/{}.mp3", "ż".repeat(120))).unwrap();
        assert!(long.ends_with("ż.mp3") && long.len() < 220, "{long}");

        let mut jingle = media(1, "a.mp3");
        jingle.title = format!("Line\n{}", "ą".repeat(300));
        jingle.artist = "\0".into();
        let name = jingle_name(&jingle);
        assert!(name.starts_with("Line ą") && name.chars().count() == MAX_NAME_CHARS, "{name}");
    }
}
