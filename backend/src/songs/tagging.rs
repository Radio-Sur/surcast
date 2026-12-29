//! Writes titles and covers into audio files.
//!
//! A file is never changed in place: a copy beside it is changed, checked and
//! renamed over it, in step with the rows that describe the file, so that the
//! scanner finds nothing new. A station that plays the file keeps reading the
//! old one, which its pipeline has open (`streamer/gstreamer/branch.rs`).

use std::borrow::Cow;
use std::error::Error;
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Seek};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use lofty::aac::AacFile;
use lofty::config::{ParseOptions, WriteOptions};
use lofty::error::{FileEncodingError, FileParseError, UnsupportedTagError};
use lofty::file::{AudioFile, FileType, TaggedFile};
use lofty::flac::FlacFile;
use lofty::id3::v2::{Id3v2Tag, Id3v2TagFlags, Id3v2Version};
use lofty::iff::wav::WavFile;
use lofty::mp4::{Atom, AtomData, AtomIdent, Ilst, Mp4File};
use lofty::mpeg::MpegFile;
use lofty::ogg::tag::VorbisComments;
use lofty::ogg::{OggPictureStorage, OpusFile, SpeexFile, VorbisFile};
use lofty::picture::{MimeType, Picture, PictureInformation, PictureType};
use lofty::probe::Probe;
use lofty::tag::{Accessor, TagExt};
use sqlx::PgPool;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::errors::{AppError, DbResult};
use crate::songs::analysis::audio_duration_seconds;
use crate::songs::cover::{image_type, read_embedded_cover_blocking};
use crate::songs::files::{finish_deletion, is_aside, resolve_library_path};
use crate::songs::import::sha256_blocking;
use crate::songs::models::ArtistsSource;
use crate::songs::repository::{self, RewrittenFile};
use crate::songs::scan::unix_mtime;

pub(crate) const MAX_COVER_BYTES: usize = 10 * 1024 * 1024;

/// Held while a file and its rows are changed together. The scanner takes it
/// for one file at a time.
pub(crate) static LIBRARY_FILES: Mutex<()> = Mutex::const_new(());

/// Durations are compared as the tag library reads them, which rounds.
const DURATION_TOLERANCE: Duration = Duration::from_millis(50);

/// An image that can be stored as a cover.
#[derive(Debug, Clone)]
pub(crate) struct Cover {
    data: Vec<u8>,
    mime: &'static str,
}

impl Cover {
    pub(crate) fn new(data: Vec<u8>) -> Result<Self, AppError> {
        if data.len() > MAX_COVER_BYTES {
            return Err(cover_too_large());
        }
        match image_type(&data) {
            Some(mime) => Ok(Self { data, mime }),
            None => Err(AppError::bad_request("The cover is not a JPEG, PNG or WebP image".into()).with_code("COVER_INVALID")),
        }
    }

    fn picture(&self) -> Picture {
        Picture::unchecked(self.data.clone())
            .pic_type(PictureType::CoverFront)
            .mime_type(MimeType::from_str(self.mime))
            .build()
    }
}

pub(crate) fn cover_too_large() -> AppError {
    AppError::bad_request("The cover is larger than 10 MB".into()).with_code("COVER_TOO_LARGE")
}

/// What the library calls a song.
struct Names {
    title: String,
    artist: String,
    /// Empty when the credit says it all. `None` when they are not known yet,
    /// and those in the file stay.
    artists: Option<Vec<String>>,
    album: String,
}

#[derive(Debug, Clone)]
pub(crate) enum Change {
    /// Title, artist, the list of artists and album as they are in the library.
    Tags,
    /// Replaces the cover, or removes it.
    Cover(Option<Cover>),
}

/// Writes `change` into the file of the song. Returns all songs that use the
/// file.
pub(crate) async fn rewrite(db: &PgPool, music_dir: &str, song_id: Uuid, change: Change) -> Result<Vec<Uuid>, AppError> {
    let (db, music_dir) = (db.clone(), music_dir.to_owned());
    // In a task, so that a lost connection cannot separate the file from its
    // rows.
    tokio::spawn(async move { replace(&db, &music_dir, song_id, change).await })
        .await
        .map_err(|error| AppError::internal(format!("Writing tags failed: {error}")))?
}

async fn replace(db: &PgPool, music_dir: &str, song_id: Uuid, change: Change) -> Result<Vec<Uuid>, AppError> {
    let _turn = LIBRARY_FILES.lock().await;
    let song = repository::find_song_by_id(db, song_id)
        .await?
        .ok_or_else(|| AppError::not_found("Song not found".into()))?;
    let original = resolve_library_path(music_dir, &song.file_path)?;
    // They differ after a kill between announcing a change and saving it.
    let known = [repository::find_library_file_hash(db, &song.file_path).await?, song.audio_hash];
    let known: Vec<String> = known.into_iter().flatten().collect();

    let names = Names {
        title: song.title,
        artist: song.artist,
        artists: match song.artists_source {
            ArtistsSource::Pending => None,
            // Found again in the credit. In the file it would outlive better
            // names of artists.
            ArtistsSource::Text => Some(Vec::new()),
            ArtistsSource::Tags | ArtistsSource::Manual => Some(song.artists),
        },
        album: song.album,
    };
    let path = original.clone();
    let prepared = tokio::task::spawn_blocking(move || prepare(&path, &known, &names, &change))
        .await
        .map_err(|error| AppError::internal(format!("Writing tags failed: {error}")))??;

    // On its own, before the file is replaced: the scanner then knows the file
    // whether a kill comes before or after that.
    if !repository::announce_rewritten_file(db, &song.file_path, song_id, &prepared.file.hash).await? {
        return Err(file_changed());
    }
    // Before the transaction, because a copy can take long.
    let kept = Beside::of(&original);
    if tokio::fs::hard_link(&original, &kept.0).await.is_err() {
        tokio::fs::copy(&original, &kept.0).await.map_err(io_error)?;
    }
    let mut tx = db.begin().await.db_error("failed to begin writing tags")?;
    // Waits for whoever moves or deletes the song.
    let songs = repository::update_rewritten_file(&mut tx, &song.file_path, &prepared.file).await?;
    let current = tokio::fs::metadata(&original)
        .await
        .is_ok_and(|now| state(&now) == prepared.original);
    if !current || !songs.contains(&song_id) {
        return Err(file_changed());
    }
    tokio::fs::rename(&prepared.copy.0, &original).await.map_err(io_error)?;
    if let Err(error) = tx.commit().await {
        if let Err(rollback) = tokio::fs::rename(&kept.0, &original).await {
            tracing::error!(%rollback, path = %original.display(), "failed to restore a file whose tags could not be saved");
        }
        return Err(AppError::internal(format!("Failed to commit written tags: {error}")));
    }
    Ok(songs)
}

/// A file in the folder of the original, deleted when dropped unless it was
/// renamed. It is hidden, so neither the scanner nor the file browser sees it.
/// Exists only while [`LIBRARY_FILES`] is held.
pub(crate) struct Beside(pub(crate) PathBuf);

impl Beside {
    pub(crate) fn of(original: &Path) -> Self {
        let mut name = format!("{BESIDE_PREFIX}{}", Uuid::new_v4());
        if let Some(extension) = original.extension() {
            name.push('.');
            name.push_str(&extension.to_string_lossy());
        }
        Self(original.with_file_name(name))
    }
}

const BESIDE_PREFIX: &str = ".surcast-";

/// Whether [`Beside`] could have made this name.
fn is_beside(name: &str) -> bool {
    let Some((id, extension)) = name.strip_prefix(BESIDE_PREFIX).and_then(|rest| rest.split_at_checked(36)) else {
        return false;
    };
    // Other spellings of an id are not ours.
    let is_id = Uuid::try_parse(id).is_ok_and(|parsed| parsed.get_version_num() == 4 && parsed.to_string() == id);
    let is_extension = |text: &str| !text.is_empty() && !text.contains('.');
    is_id && (extension.is_empty() || extension.strip_prefix('.').is_some_and(is_extension))
}

/// Tidies up what was left beside songs when the server was killed while it
/// wrote tags or deleted files.
pub async fn remove_leftovers(db: PgPool, music_dir: String) {
    let root = PathBuf::from(&music_dir);
    let (copies, deletions) = match tokio::task::spawn_blocking(move || find_leftovers(PathBuf::from(music_dir))).await {
        Ok(found) => found,
        Err(error) => {
            tracing::warn!(%error, "looking for leftovers in the library failed");
            return;
        }
    };
    for path in copies {
        // Whatever is in use is gone once it is our turn.
        let _turn = LIBRARY_FILES.lock().await;
        match tokio::fs::remove_file(&path).await {
            Ok(()) => tracing::info!(path = %path.display(), "deleted a leftover of written tags"),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => tracing::warn!(path = %path.display(), %error, "a leftover of written tags stays"),
        }
    }
    for folder in deletions {
        if let Err(error) = finish_deletion(&db, &root, folder).await {
            tracing::warn!(%error, "a leftover of deleted files stays");
        }
    }
}

/// Copies of [`Beside`], and hidden folders of interrupted deletions.
fn find_leftovers(music_dir: PathBuf) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut copies, mut deletions) = (Vec::new(), Vec::new());
    let mut folders = vec![music_dir];
    while let Some(folder) = folders.pop() {
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) => {
                tracing::debug!(path = %folder.display(), %error, "folder not searched for leftovers");
                continue;
            }
        };
        for entry in entries.flatten() {
            // Does not follow symlinks.
            let Ok(kind) = entry.file_type() else { continue };
            let has_name = |is_ours: fn(&str) -> bool| entry.file_name().to_str().is_some_and(is_ours);
            if kind.is_dir() && has_name(is_aside) {
                deletions.push(entry.path());
            } else if kind.is_dir() {
                folders.push(entry.path());
            } else if kind.is_file() && has_name(is_beside) {
                copies.push(entry.path());
            }
        }
    }
    (copies, deletions)
}

impl Drop for Beside {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Tells whether somebody else wrote to a file.
type State = (u64, Option<SystemTime>);

fn state(metadata: &Metadata) -> State {
    (metadata.len(), metadata.modified().ok())
}

struct Prepared {
    copy: Beside,
    file: RewrittenFile,
    original: State,
}

/// Makes the changed copy and checks it. `known` are the hashes the library
/// may know the original by.
fn prepare(original: &Path, known: &[String], names: &Names, change: &Change) -> Result<Prepared, AppError> {
    let metadata = std::fs::metadata(original).map_err(io_error)?;
    // Its rows would no longer tell the scanner that it has to be read again.
    if !known.is_empty() && !known.contains(&sha256_blocking(original).map_err(io_error)?) {
        return Err(file_changed());
    }
    // WMA is not known to the tag library, which could take it for MP3.
    if original.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("wma")) {
        return Err(unsupported());
    }
    let duration = read_duration(original)?;

    let copy = Beside::of(original);
    std::fs::copy(original, &copy.0).map_err(io_error)?;
    write(&copy.0, names, change).map_err(|error| tag_error(&error, unsupported))?;
    // Some file systems notice only now that they are full.
    File::open(&copy.0).and_then(|file| file.sync_all()).map_err(io_error)?;
    keep_owner(&metadata, &copy.0);

    if read_duration(&copy.0)?.abs_diff(duration) > DURATION_TOLERANCE || audio_duration_seconds(&copy.0).is_none() {
        return Err(unreadable());
    }
    let cover = read_embedded_cover_blocking(&copy.0);
    if let Change::Cover(Some(new)) = change {
        if cover.as_ref().is_none_or(|cover| cover.data != new.data) {
            return Err(unsupported());
        }
    }
    let written = std::fs::metadata(&copy.0).map_err(io_error)?;
    let file = RewrittenFile {
        hash: sha256_blocking(&copy.0).map_err(io_error)?,
        size: written.len() as i64,
        mtime: unix_mtime(&written),
        has_cover: cover.is_some(),
    };
    Ok(Prepared {
        copy,
        file,
        original: state(&metadata),
    })
}

/// Copying kept the mode already. The owner needs a privileged server; the
/// group is often shared with those who upload over FTP.
fn keep_owner(original: &Metadata, copy: &Path) {
    use std::os::unix::fs::{chown, MetadataExt};
    let (owner, group) = (original.uid(), original.gid());
    let kept = std::fs::metadata(copy).is_ok_and(|copy| (copy.uid(), copy.gid()) == (owner, group));
    if !kept && chown(copy, Some(owner), Some(group)).is_err() {
        let _ = chown(copy, None, Some(group));
    }
}

fn read_duration(path: &Path) -> Result<Duration, AppError> {
    let parse = || -> Result<TaggedFile, FileParseError> { Probe::open(path)?.guess_file_type()?.read() };
    match parse() {
        Ok(file) => Ok(file.properties().duration()),
        Err(error) if error.is_unknown_format() => Err(unsupported()),
        Err(error) => Err(tag_error(&error, unreadable)),
    }
}

fn write(path: &Path, names: &Names, change: &Change) -> Result<(), FileEncodingError> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let file_type = Probe::new(&mut file).guess_file_type()?.file_type();
    let file = &mut file;
    match file_type {
        Some(FileType::Mpeg) => write_id3v2(file, MpegFile::remove_id3v2, false, names, change),
        Some(FileType::Aac) => write_id3v2(file, AacFile::remove_id3v2, false, names, change),
        Some(FileType::Wav) => write_id3v2(file, WavFile::remove_id3v2, true, names, change),
        Some(FileType::Vorbis) => write_vorbis_comments(file, VorbisFile::remove_vorbis_comments, names, change),
        Some(FileType::Opus) => write_vorbis_comments(file, OpusFile::remove_vorbis_comments, names, change),
        Some(FileType::Speex) => write_vorbis_comments(file, SpeexFile::remove_vorbis_comments, names, change),
        Some(FileType::Flac) => write_flac(file, names, change),
        Some(FileType::Mp4) => write_mp4(file, names, change),
        _ => Err(UnsupportedTagError.into()),
    }
}

/// Tags as they are, without translating them to newer versions.
fn verbatim() -> ParseOptions {
    ParseOptions::new().read_properties(false).implicit_conversions(false)
}

fn read<F: AudioFile>(file: &mut File, options: ParseOptions) -> Result<F, FileEncodingError> {
    file.rewind()?;
    Ok(F::read_from(file, options)?)
}

fn save<T: TagExt>(tag: &T, file: &mut File, options: WriteOptions) -> Result<(), FileEncodingError> {
    file.rewind()?;
    TagExt::save_to(tag, file, options)
}

fn write_id3v2<F: AudioFile>(
    file: &mut File,
    take: fn(&mut F) -> Option<Id3v2Tag>,
    is_wav: bool,
    names: &Names,
    change: &Change,
) -> Result<(), FileEncodingError> {
    /// Unknown to ID3v2.3, but found there. They would be dropped.
    const NEWER_FRAMES: [&str; 14] = [
        "ASPI", "EQU2", "RVA2", "SEEK", "SIGN", "TDEN", "TDRL", "TDTG", "TMOO", "TPRO", "TSOA", "TSOP", "TSOT", "TSST",
    ];
    let mut options = WriteOptions::new().uppercase_id3v2_chunk(false);
    let mut tag = take(&mut read(file, verbatim())?).unwrap_or_default();
    if tag.original_version() == Id3v2Version::V3 {
        if tag.iter().any(|frame| NEWER_FRAMES.contains(&frame.id_str())) {
            tag = take(&mut read(file, verbatim().implicit_conversions(true))?).unwrap_or_default();
        } else {
            options = options.use_id3v23(true);
        }
    }
    // They tell how the old tag was stored. The new one is plain.
    tag.set_flags(Id3v2TagFlags::default());
    tag.retain_mut(|frame| {
        let mut flags = frame.flags();
        flags.unsynchronisation = false;
        if flags.encryption.is_none() {
            flags.compression = false;
            flags.data_length_indicator = None;
        }
        frame.set_flags(flags);
        true
    });

    match change {
        Change::Tags => write_text(&mut tag, names),
        Change::Cover(cover) => {
            use lofty::id3::v2::Frame;
            let mut pictures = Vec::new();
            tag.retain(|frame| match frame {
                Frame::Picture(frame) => {
                    pictures.push(frame.picture.clone().into_owned());
                    false
                }
                _ => true,
            });
            replace_cover(&mut pictures, |picture| picture, cover.as_ref().map(Cover::picture));
            for picture in pictures {
                tag.insert_picture(picture);
            }
        }
    }
    // A WAV file gets a wrong length when its tag grows, not when one is added.
    if is_wav {
        save(&Id3v2Tag::default(), file, options)?;
    }
    save(&tag, file, options)
}

fn write_vorbis_comments<F: AudioFile>(
    file: &mut File,
    take: fn(&mut F) -> VorbisComments,
    names: &Names,
    change: &Change,
) -> Result<(), FileEncodingError> {
    let mut tag = take(&mut read(file, verbatim())?);
    match change {
        Change::Tags => write_text(&mut tag, names),
        Change::Cover(cover) => {
            let mut pictures = tag.remove_pictures();
            replace_cover(&mut pictures, |(picture, _)| picture, cover.as_ref().map(described));
            store_pictures(&mut tag, pictures);
        }
    }
    save(&tag, file, WriteOptions::new())
}

fn write_flac(file: &mut File, names: &Names, change: &Change) -> Result<(), FileEncodingError> {
    let mut flac: FlacFile = read(file, verbatim())?;
    // Not to be written in this format. It stays in the file as it is.
    flac.remove_id3v2();
    let mut comments = flac.remove_vorbis_comments().unwrap_or_default();
    match change {
        Change::Tags => write_text(&mut comments, names),
        Change::Cover(cover) => {
            let mut pictures = comments.remove_pictures();
            pictures.extend(flac.remove_pictures());
            replace_cover(&mut pictures, |(picture, _)| picture, cover.as_ref().map(described));
            store_pictures(&mut flac, pictures);
        }
    }
    // Without comments the last picture would not be removed.
    flac.set_vorbis_comments(comments);
    file.rewind()?;
    flac.save_to(file, WriteOptions::new())
}

fn write_mp4(file: &mut File, names: &Names, change: &Change) -> Result<(), FileEncodingError> {
    let mut tag: Ilst = read::<Mp4File>(file, verbatim())?.remove_ilst().unwrap_or_default();
    match change {
        Change::Tags => write_text(&mut tag, names),
        Change::Cover(cover) => {
            let mut pictures: Vec<Picture> = tag.pictures().into_iter().flatten().cloned().collect();
            tag.remove_pictures();
            let cover = cover.as_ref().map(|cover| {
                let picture = cover.picture();
                match picture.mime_type() {
                    // There is no number for WebP. It is recognized by its content.
                    Some(MimeType::Unknown(_)) => Picture::unchecked(cover.data.clone()).build(),
                    _ => picture,
                }
            });
            replace_cover(&mut pictures, |picture| picture, cover);
            for picture in pictures {
                tag.insert_picture(picture);
            }
        }
    }
    save(&tag, file, WriteOptions::new())
}

fn described(cover: &Cover) -> (Picture, PictureInformation) {
    let picture = cover.picture();
    let information = PictureInformation::from_picture(&picture).unwrap_or_default();
    (picture, information)
}

fn store_pictures(tag: &mut impl OggPictureStorage, pictures: Vec<(Picture, PictureInformation)>) {
    for (index, (picture, information)) in pictures.into_iter().enumerate() {
        tag.set_picture(index, picture, information);
    }
}

/// Puts the new cover first. The one it replaces is the front cover, or else
/// what is shown in its place.
fn replace_cover<T>(pictures: &mut Vec<T>, picture: fn(&T) -> &Picture, new: Option<T>) {
    let is_front = |item: &T| picture(item).pic_type() == PictureType::CoverFront;
    if pictures.iter().any(is_front) {
        pictures.retain(|item| !is_front(item));
    } else if let Some(shown) = pictures.iter().position(|item| !picture(item).data().is_empty()) {
        // One of the artist, for example, stays beside a new cover.
        if new.is_none() || picture(&pictures[shown]).pic_type() == PictureType::Other {
            pictures.remove(shown);
        }
    }
    if let Some(new) = new {
        pictures.insert(0, new);
    }
}

/// Writes the fields that differ. Several artists in the file are one text in
/// the library, which does not make them different.
fn write_text(tag: &mut (impl Accessor + ArtistList), names: &Names) {
    fn differs(written: Option<Cow<'_, str>>, wanted: &str) -> bool {
        written.unwrap_or_default().replace(" / ", "/") != wanted.replace(" / ", "/")
    }
    let filled = |text: &str| (!text.trim().is_empty()).then(|| text.to_owned());
    if differs(tag.title(), &names.title) {
        match filled(&names.title) {
            Some(title) => tag.set_title(title),
            None => tag.remove_title(),
        }
    }
    if differs(tag.artist(), &names.artist) {
        match filled(&names.artist) {
            Some(artist) => tag.set_artist(artist),
            None => tag.remove_artist(),
        }
    }
    if differs(tag.album(), &names.album) {
        match filled(&names.album) {
            Some(album) => tag.set_album(album),
            None => tag.remove_album(),
        }
    }
    if let Some(artists) = &names.artists {
        // One artist is the credit already.
        let artists = if artists.len() > 1 { artists.as_slice() } else { &[] };
        if tag.artist_list() != artists {
            tag.set_artist_list(artists);
        }
    }
}

/// The field for artists one by one, as MusicBrainz Picard writes it.
const ARTISTS: &str = "ARTISTS";

const MP4_ARTISTS: AtomIdent<'static> = AtomIdent::Freeform {
    mean: Cow::Borrowed("com.apple.iTunes"),
    name: Cow::Borrowed(ARTISTS),
};

trait ArtistList {
    fn artist_list(&self) -> Vec<String>;
    /// Removes the field for an empty list.
    fn set_artist_list(&mut self, artists: &[String]);
}

impl ArtistList for Id3v2Tag {
    fn artist_list(&self) -> Vec<String> {
        let text = self.get_user_text(ARTISTS);
        text.map(|text| text.split('\0').map(str::to_owned).collect()).unwrap_or_default()
    }

    fn set_artist_list(&mut self, artists: &[String]) {
        let _ = self.remove_user_text(ARTISTS);
        if !artists.is_empty() {
            let _ = self.insert_user_text(ARTISTS.into(), artists.join("\0"));
        }
    }
}

impl ArtistList for VorbisComments {
    fn artist_list(&self) -> Vec<String> {
        self.get_all(ARTISTS).map(str::to_owned).collect()
    }

    fn set_artist_list(&mut self, artists: &[String]) {
        drop(self.remove(ARTISTS));
        for artist in artists {
            self.push(ARTISTS.into(), artist.clone());
        }
    }
}

impl ArtistList for Ilst {
    fn artist_list(&self) -> Vec<String> {
        let values = self.get(&MP4_ARTISTS).into_iter().flat_map(|atom| atom.data());
        values
            .filter_map(|value| match value {
                AtomData::UTF8(text) | AtomData::UTF16(text) => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn set_artist_list(&mut self, artists: &[String]) {
        drop(self.remove(&MP4_ARTISTS));
        let values = artists.iter().cloned().map(AtomData::UTF8).collect();
        if let Some(atom) = Atom::from_collection(MP4_ARTISTS, values) {
            self.insert(atom);
        }
    }
}

fn file_changed() -> AppError {
    AppError::conflict("The file was changed or moved meanwhile; scan the library and try again".into()).with_code("SONG_FILE_CHANGED")
}

fn unsupported() -> AppError {
    AppError::bad_request("Tags and covers cannot be written into this file".into()).with_code("SONG_TAGS_UNSUPPORTED")
}

fn unreadable() -> AppError {
    AppError::bad_request("The file is damaged or is not audio".into()).with_code("SONG_FILE_UNREADABLE")
}

/// Failures of the disk that the user can do something about.
fn disk_error(error: &io::Error) -> Option<AppError> {
    match error.kind() {
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => {
            Some(AppError::conflict("The server may not change files in this folder".into()).with_code("SONG_FILE_READ_ONLY"))
        }
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => {
            Some(AppError::conflict("There is not enough space on the disk".into()).with_code("SONG_DISK_FULL"))
        }
        ErrorKind::NotFound => Some(AppError::not_found("The file of the song is missing".into()).with_code("SONG_FILE_MISSING")),
        // Some network file systems do not replace a file while it is open.
        ErrorKind::ResourceBusy | ErrorKind::ExecutableFileBusy => {
            Some(AppError::conflict("The file is being played and cannot be replaced".into()).with_code("SONG_ON_AIR"))
        }
        _ => None,
    }
}

fn io_error(error: io::Error) -> AppError {
    disk_error(&error).unwrap_or_else(|| AppError::internal(format!("Failed to write tags: {error}")))
}

/// Looks for a failure of the disk behind an error of the tag library.
fn tag_error(error: &(dyn Error + 'static), otherwise: fn() -> AppError) -> AppError {
    let mut cause = Some(error);
    while let Some(error) = cause {
        if let Some(known) = error.downcast_ref().and_then(disk_error) {
            return known;
        }
        tracing::debug!(%error, "tags were not written");
        cause = error.source();
    }
    otherwise()
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use gstreamer as gst;
    use gstreamer::prelude::*;
    use id3::TagLike;
    use lofty::file::TaggedFileExt;
    use lofty::tag::{ItemKey, Tag};

    use super::*;
    use crate::songs::artist_lists::{self, read_artists};
    use crate::songs::models::Song;
    use crate::songs::scan::{scan_library, ScanReport};
    use crate::test_db::run_with_test_db;

    const FORMATS: [(&str, &str); 6] = [
        ("mp3", "lamemp3enc target=bitrate cbr=true bitrate=128 ! mpegaudioparse"),
        ("flac", "flacenc"),
        ("ogg", "vorbisenc ! oggmux"),
        ("opus", "audioresample ! opusenc ! oggmux"),
        ("m4a", "avenc_aac ! mp4mux"),
        ("wav", "wavenc"),
    ];

    fn run(description: &str) {
        gst::init().unwrap();
        let pipeline = gst::parse::launch(description).unwrap().downcast::<gst::Pipeline>().unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        let message = pipeline
            .bus()
            .unwrap()
            .timed_pop_filtered(gst::ClockTime::from_seconds(10), &[gst::MessageType::Eos, gst::MessageType::Error])
            .expect("the pipeline must reach its end");
        pipeline.set_state(gst::State::Null).unwrap();
        assert_eq!(message.type_(), gst::MessageType::Eos, "{description}: {message:?}");
    }

    /// Two seconds of a tone.
    fn encode(path: &Path, encoder: &str) {
        let location = path.display();
        run(&format!(
            "audiotestsrc num-buffers=87 ! audioconvert ! {encoder} ! filesink location=\"{location}\""
        ));
    }

    /// The decoded audio.
    fn samples(path: &Path) -> Vec<u8> {
        let uri = gst::glib::filename_to_uri(path, None).unwrap();
        let decoded = tempfile::NamedTempFile::new().unwrap();
        let location = decoded.path().display();
        run(&format!(
            "uridecodebin uri={uri} ! audioconvert ! audio/x-raw,format=S16LE ! filesink location=\"{location}\""
        ));
        std::fs::read(decoded.path()).unwrap()
    }

    fn png(name: &str) -> Vec<u8> {
        [&b"\x89PNG\r\n\x1A\n"[..], name.as_bytes()].concat()
    }

    fn picture(kind: PictureType, name: &str) -> Picture {
        Picture::unchecked(png(name)).pic_type(kind).mime_type(MimeType::Png).build()
    }

    /// With a front and a back cover, and tags that nobody changes.
    fn make_file(path: &Path, encoder: &str) {
        encode(path, encoder);
        let mut file = Probe::open(path).unwrap().guess_file_type().unwrap().read().unwrap();
        let mut tag = Tag::new(file.primary_tag_type());
        tag.set_title("Old title".into());
        tag.set_artist("Old artist".into());
        tag.set_album("Old album".into());
        for (key, text) in [
            (ItemKey::Composer, "Composer"),
            (ItemKey::Genre, "Jazz"),
            (ItemKey::Comment, "Żółty"),
        ] {
            assert!(tag.insert_text(key, text.into()));
        }
        tag.push_picture(picture(PictureType::CoverFront, "front"));
        tag.push_picture(picture(PictureType::CoverBack, "back"));
        file.insert_tag(tag);
        file.save_to_path(path, WriteOptions::new()).unwrap();
    }

    fn read_tag(path: &Path) -> Tag {
        let file = Probe::open(path).unwrap().guess_file_type().unwrap().read().unwrap();
        file.primary_tag().expect("the file has a tag").clone()
    }

    fn other_texts(tag: &Tag) -> [Option<&str>; 3] {
        [ItemKey::Composer, ItemKey::Genre, ItemKey::Comment].map(|key| tag.get_string(key))
    }

    fn pictures(tag: &Tag) -> Vec<Vec<u8>> {
        tag.pictures().iter().map(|picture| picture.data().to_vec()).collect()
    }

    fn named(title: &str, artist: &str, album: &str) -> Names {
        Names {
            title: title.into(),
            artist: artist.into(),
            artists: None,
            album: album.into(),
        }
    }

    fn apply(path: &Path, names: &Names, change: Change) -> RewrittenFile {
        let prepared = prepare(path, &[], names, &change).unwrap_or_else(|error| panic!("{}: {}", path.display(), error.code()));
        std::fs::rename(&prepared.copy.0, path).unwrap();
        prepared.file
    }

    fn entries(folder: &Path) -> Vec<String> {
        let entries = std::fs::read_dir(folder).unwrap();
        let mut names: Vec<String> = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    #[test]
    fn every_format_keeps_its_audio_and_whatever_was_not_changed() {
        let folder = tempfile::tempdir().unwrap();
        for (extension, encoder) in FORMATS {
            let path = folder.path().join(format!("song.{extension}"));
            make_file(&path, encoder);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
            let audio = samples(&path);
            assert!(audio.len() > 100_000, "{extension}");

            let names = named("New title – ąę", "New artist", "");
            assert!(apply(&path, &names, Change::Tags).has_cover);
            let tag = read_tag(&path);
            assert_eq!(tag.title().as_deref(), Some("New title – ąę"), "{extension}");
            assert_eq!(tag.artist().as_deref(), Some("New artist"), "{extension}");
            assert_eq!(tag.album(), None, "{extension}: empty in the library");
            let others = [Some("Composer"), Some("Jazz"), Some("Żółty")];
            assert_eq!(other_texts(&tag), others, "{extension}");
            assert_eq!(pictures(&tag), [png("front"), png("back")], "{extension}");

            // Larger than the tag before, with bytes that look like an MPEG
            // frame or an escape sequence of ID3.
            let jpeg = [b"\xFF\xD8\xFF\xE0".to_vec(), b"\xFF\x00\xFF\xFB\x90\x64".repeat(20_000)].concat();
            let cover = Cover::new(jpeg.clone()).unwrap();
            assert!(apply(&path, &names, Change::Cover(Some(cover))).has_cover);
            let shown = read_embedded_cover_blocking(&path).unwrap();
            assert_eq!(shown.mime, "image/jpeg", "{extension}");
            assert!(shown.data == jpeg, "{extension}");
            let tag = read_tag(&path);
            assert!(
                pictures(&tag) == [jpeg, png("back")],
                "{extension}: only the front cover is replaced"
            );
            assert_eq!(tag.title().as_deref(), Some("New title – ąę"), "{extension}");
            assert_eq!(other_texts(&tag), others, "{extension}");

            let webp = Cover::new(b"RIFF\x04\0\0\0WEBPVP8 ".to_vec()).unwrap();
            apply(&path, &names, Change::Cover(Some(webp)));
            assert_eq!(read_embedded_cover_blocking(&path).unwrap().mime, "image/webp", "{extension}");

            let left = apply(&path, &names, Change::Cover(None));
            assert!(left.has_cover, "{extension}: the back cover is shown instead");
            assert_eq!(pictures(&read_tag(&path)), [png("back")], "{extension}");
            assert!(!apply(&path, &names, Change::Cover(None)).has_cover, "{extension}");
            assert!(read_embedded_cover_blocking(&path).is_none(), "{extension}");
            assert_eq!(read_tag(&path).title().as_deref(), Some("New title – ąę"), "{extension}");

            assert!(samples(&path) == audio, "{extension}: the audio has changed");
            if extension == "wav" {
                let bytes = std::fs::read(&path).unwrap();
                let length = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
                assert_eq!(length as usize, bytes.len() - 8, "the length in the header");
            }
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o640, "{extension}");
        }
        assert_eq!(entries(folder.path()).len(), FORMATS.len(), "copies are left");
    }

    #[test]
    fn a_file_without_any_tag_gets_one() {
        let folder = tempfile::tempdir().unwrap();
        for (extension, encoder) in FORMATS {
            let path = folder.path().join(format!("song.{extension}"));
            encode(&path, encoder);
            let names = named("Title", "Artist", "Album");
            assert!(!apply(&path, &names, Change::Tags).has_cover, "{extension}");
            let cover = Cover::new(png("new")).unwrap();
            assert!(apply(&path, &names, Change::Cover(Some(cover))).has_cover, "{extension}");
            let tag = read_tag(&path);
            assert_eq!(tag.title().as_deref(), Some("Title"), "{extension}");
            assert_eq!(tag.artist().as_deref(), Some("Artist"), "{extension}");
            assert_eq!(tag.album().as_deref(), Some("Album"), "{extension}");
            assert_eq!(pictures(&tag), [png("new")], "{extension}");
        }
    }

    #[test]
    fn id3_tags_keep_their_version_and_unknown_frames() {
        use id3::Version::{Id3v23, Id3v24};
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("song.mp3");
        // Players write sort orders into ID3v2.3, although only ID3v2.4 has
        // them.
        for (version, sort_order, expected) in [(Id3v23, None, Id3v23), (Id3v24, None, Id3v24), (Id3v23, Some("Beatles"), Id3v24)] {
            encode(&path, FORMATS[0].1);
            let mut old = id3::Tag::new();
            old.set_title("Old title");
            old.set_text("TBPM", "128");
            old.set_text(if version == Id3v23 { "TYER" } else { "TDRC" }, "1999");
            old.add_frame(id3::frame::ExtendedText {
                description: "MOOD".into(),
                value: "Calm".into(),
            });
            if let Some(sort_order) = sort_order {
                old.set_text("TSOP", sort_order);
            }
            old.write_to_path(&path, version).unwrap();

            apply(&path, &named("New title", "Artist", ""), Change::Tags);

            let new = id3::Tag::read_from_path(&path).unwrap();
            assert_eq!(new.version(), expected);
            assert_eq!((new.title(), new.artist()), (Some("New title"), Some("Artist")));
            let text = |id: &str| new.get(id).and_then(|frame| frame.content().text());
            assert_eq!(text("TBPM"), Some("128"));
            assert_eq!(text("TSOP"), sort_order);
            assert_eq!(
                text(if expected == Id3v23 { "TYER" } else { "TDRC" }),
                Some("1999"),
                "from {version:?}"
            );
            let mood = new.extended_texts().next().unwrap();
            assert_eq!((mood.description.as_str(), mood.value.as_str()), ("MOOD", "Calm"));
        }
    }

    #[test]
    fn artists_that_the_library_only_joins_stay_apart() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("song.mp3");
        encode(&path, FORMATS[0].1);
        let mut old = id3::Tag::new();
        old.set_text("TPE1", "One\0Two");
        old.write_to_path(&path, id3::Version::Id3v24).unwrap();
        apply(&path, &named("Title", "One / Two", ""), Change::Tags);
        let new = id3::Tag::read_from_path(&path).unwrap();
        assert_eq!(new.get("TPE1").and_then(|frame| frame.content().text()), Some("One\0Two"));
    }

    #[test]
    fn several_artists_are_written_one_by_one_and_read_again() {
        let folder = tempfile::tempdir().unwrap();
        let list = |artists: &[&str]| Some(artists.iter().map(|artist| artist.to_string()).collect::<Vec<_>>());
        let credit = "Sam & Dave Smith feat. Sia";
        let both = list(&["Sam & Dave Smith", "Sia"]);
        let check = |path: &Path| {
            let mut names = named("Title", credit, "");
            names.artists = both.clone();
            apply(path, &names, Change::Tags);
            assert_eq!(read_artists(path, credit), both, "{}", path.display());
            assert_eq!(read_tag(path).artist().as_deref(), Some(credit), "{}", path.display());
            // Not known yet: what the file says stays.
            names.artists = None;
            apply(path, &names, Change::Tags);
            assert_eq!(read_artists(path, credit), both, "{}", path.display());
            // One artist needs no list.
            names.artists = list(&["Sam & Dave Smith"]);
            apply(path, &names, Change::Tags);
            assert_eq!(read_artists(path, credit), None, "{}", path.display());
            assert!(read_tag(path).get_string(ItemKey::TrackArtists).is_none(), "{}", path.display());
        };
        for (extension, encoder) in FORMATS {
            let path = folder.path().join(format!("song.{extension}"));
            make_file(&path, encoder);
            check(&path);
        }
        let older = folder.path().join("older.mp3");
        encode(&older, FORMATS[0].1);
        let mut tag = id3::Tag::new();
        tag.set_title("Old title");
        tag.write_to_path(&older, id3::Version::Id3v23).unwrap();
        check(&older);
    }

    #[test]
    fn only_a_cover_is_replaced() {
        use PictureType::{Artist, CoverFront, Other};
        let after = |old: &[(PictureType, &str)], new: Option<&str>| -> Vec<Vec<u8>> {
            let mut pictures: Vec<Picture> = old.iter().map(|(kind, name)| picture(*kind, name)).collect();
            replace_cover(&mut pictures, |picture| picture, new.map(|name| picture(CoverFront, name)));
            pictures.iter().map(|picture| picture.data().to_vec()).collect()
        };
        let both = [png("new"), png("band")];
        assert_eq!(after(&[(Artist, "band"), (CoverFront, "old")], Some("new")), both);
        assert_eq!(after(&[(Other, "old"), (Artist, "band")], Some("new")), both);
        assert_eq!(after(&[(Artist, "band")], Some("new")), both);
        assert_eq!(after(&[(Artist, "band"), (CoverFront, "old")], None), [png("band")]);
        // It was shown, so it is what somebody wants to be rid of.
        assert!(after(&[(Artist, "band")], None).is_empty());
    }

    #[test]
    fn covers_are_told_by_their_content() {
        for data in [&b"GIF89a"[..], b"<svg/>", b"RIFF\0\0\0\0WAVEfmt ", b"\xFF\xD8", b""] {
            assert_eq!(Cover::new(data.to_vec()).unwrap_err().code(), "COVER_INVALID", "{data:?}");
        }
        let mut large = png("");
        large.resize(MAX_COVER_BYTES, 0);
        assert!(Cover::new(large.clone()).is_ok());
        large.push(0);
        assert_eq!(Cover::new(large).unwrap_err().code(), "COVER_TOO_LARGE");
    }

    #[test]
    fn failures_of_the_disk_have_codes_also_behind_the_tag_library() {
        for (number, code) in [
            (libc::EACCES, Some("SONG_FILE_READ_ONLY")),
            (libc::EROFS, Some("SONG_FILE_READ_ONLY")),
            (libc::ENOSPC, Some("SONG_DISK_FULL")),
            (libc::EDQUOT, Some("SONG_DISK_FULL")),
            (libc::ENOENT, Some("SONG_FILE_MISSING")),
            (libc::EBUSY, Some("SONG_ON_AIR")),
            (libc::ETXTBSY, Some("SONG_ON_AIR")),
            (libc::EIO, None),
        ] {
            assert_eq!(io_error(io::Error::from_raw_os_error(number)).code(), code.unwrap_or("INTERNAL"));
            let wrapped = FileEncodingError::from(FileParseError::from(io::Error::from_raw_os_error(number)));
            assert_eq!(tag_error(&wrapped, unsupported).code(), code.unwrap_or("SONG_TAGS_UNSUPPORTED"));
        }
    }

    #[test]
    fn files_that_cannot_be_written_stay_as_they_are() {
        let folder = tempfile::tempdir().unwrap();
        let names = named("Title", "", "");
        let refused = |name: &str, content: &[u8], known: &[String]| {
            let path = folder.path().join(name);
            std::fs::write(&path, content).unwrap();
            let error = prepare(&path, known, &names, &Change::Tags).err().expect("it must be refused");
            assert_eq!(std::fs::read(&path).unwrap(), content, "{name}");
            assert_eq!(entries(folder.path()), [name], "a copy is left");
            std::fs::remove_file(&path).unwrap();
            error.code()
        };
        assert_eq!(
            refused("song.wma", b"\x30\x26\xB2\x75\xFF\xFB\x90\x64", &[]),
            "SONG_TAGS_UNSUPPORTED"
        );
        assert_eq!(refused("song.flac", b"fLaC and then nothing", &[]), "SONG_FILE_UNREADABLE");
        assert_eq!(refused("song.mp3", b"changed", &["another hash".to_owned()]), "SONG_FILE_CHANGED");
        let missing = prepare(&folder.path().join("gone.mp3"), &[], &names, &Change::Tags);
        assert_eq!(missing.err().unwrap().code(), "SONG_FILE_MISSING");
    }

    #[test]
    fn a_read_only_folder_is_not_written_to() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("song.mp3");
        make_file(&path, FORMATS[0].1);
        let bytes = std::fs::read(&path).unwrap();
        std::fs::set_permissions(folder.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
        // Root may write everywhere.
        let applies = File::create(folder.path().join("probe")).is_err();
        let result = prepare(&path, &[], &named("Title", "", ""), &Change::Tags);
        std::fs::set_permissions(folder.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        if applies {
            assert_eq!(result.err().unwrap().code(), "SONG_FILE_READ_ONLY");
            assert_eq!(entries(folder.path()), ["song.mp3"]);
        }
        assert!(std::fs::read(&path).unwrap() == bytes);
    }

    /// Long enough ago for the scanner, which leaves recent files alone.
    fn age(path: &Path) {
        let file = OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(300)).unwrap();
    }

    async fn scan(db: &PgPool, folder: &Path) -> ScanReport {
        sqlx::query("DELETE FROM library_scan").execute(db).await.unwrap();
        scan_library(db, folder.to_str().unwrap(), None).await.unwrap()
    }

    async fn find(db: &PgPool, id: Uuid) -> Song {
        repository::find_song_by_id(db, id).await.unwrap().unwrap()
    }

    #[tokio::test]
    async fn the_scanner_finds_nothing_new_afterwards() {
        run_with_test_db(async |db| {
            let folder = tempfile::tempdir().unwrap();
            let music_dir = folder.path().to_str().unwrap();
            for (extension, encoder) in FORMATS {
                let path = folder.path().join(format!("song.{extension}"));
                make_file(&path, encoder);
                age(&path);
            }
            assert_eq!(scan(&db.pool, folder.path()).await.added, FORMATS.len() as i64);
            sqlx::query("UPDATE songs SET title = 'Edited ' || file_path, analyzed_at = NOW(), cue_in = 0.5, loudness = -12")
                .execute(&db.pool)
                .await
                .unwrap();
            // A forced duplicate uses the same file.
            let twin: Uuid = sqlx::query_scalar(
                "INSERT INTO songs (title, file_path, audio_hash) SELECT 'Twin', file_path, audio_hash FROM songs
                 WHERE file_path = 'song.mp3' RETURNING id",
            )
            .fetch_one(&db.pool)
            .await
            .unwrap();

            for song in repository::find_all_songs(&db.pool).await.unwrap() {
                if song.id == twin {
                    continue;
                }
                rewrite(&db.pool, music_dir, song.id, Change::Tags).await.unwrap();
                let cover = Cover::new(png("a new cover")).unwrap();
                let changed = rewrite(&db.pool, music_dir, song.id, Change::Cover(Some(cover))).await.unwrap();
                assert_eq!(changed.contains(&twin), song.file_path == "song.mp3");

                let path = folder.path().join(&song.file_path);
                let metadata = std::fs::metadata(&path).unwrap();
                let (hash, size) = (sha256_blocking(&path).unwrap(), metadata.len() as i64);
                let row: (Option<String>, i64, i64, Option<Uuid>) =
                    sqlx::query_as("SELECT file_hash, file_size, mtime, song_id FROM library_files WHERE path = $1")
                        .bind(&song.file_path)
                        .fetch_one(&db.pool)
                        .await
                        .unwrap();
                assert_eq!(row, (Some(hash.clone()), size, unix_mtime(&metadata), Some(song.id)));
                let now = find(&db.pool, song.id).await;
                assert_eq!((now.audio_hash, now.file_size), (Some(hash), size));
                assert!(now.has_cover && now.updated_at > song.updated_at);
                assert_eq!((now.analyzed_at, now.cue_in, now.loudness), (song.analyzed_at, 0.5, Some(-12.0)));
                assert_eq!(read_tag(&path).title().as_deref(), Some(song.title.as_str()));
            }
            let shared = find(&db.pool, twin).await;
            assert_eq!((shared.title.as_str(), shared.has_cover), ("Twin", true));

            // Once by date and size, and once by reading the files again.
            for read_again in [false, true] {
                if read_again {
                    for (extension, _) in FORMATS {
                        age(&folder.path().join(format!("song.{extension}")));
                    }
                }
                let report = scan(&db.pool, folder.path()).await;
                assert_eq!(report.scanned_files, FORMATS.len() as i64);
                let changes = [
                    report.added,
                    report.renamed,
                    report.reimported,
                    report.marked_missing,
                    report.restored,
                ];
                assert_eq!(changes, [0; 5], "read again: {read_again}");
                assert_eq!((report.skipped_duplicates, report.backfilled), (0, 0), "read again: {read_again}");
            }
            for song in repository::find_all_songs(&db.pool).await.unwrap() {
                assert!(
                    song.id == twin || song.title == format!("Edited {}", song.file_path),
                    "{}",
                    song.title
                );
            }
        })
        .await;
    }

    #[tokio::test]
    async fn the_scanner_takes_the_artists_from_the_file() {
        run_with_test_db(async |db| {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("song.mp3");
            encode(&path, FORMATS[0].1);
            // Every version of the file is of another time.
            let mut minutes = 60;
            let mut write = |artist: &str| {
                let mut tag = id3::Tag::new();
                tag.set_title(format!("Title {minutes}"));
                tag.set_text("TPE1", artist);
                tag.write_to_path(&path, id3::Version::Id3v24).unwrap();
                minutes -= 1;
                let file = OpenOptions::new().write(true).open(&path).unwrap();
                file.set_modified(SystemTime::now() - Duration::from_secs(minutes * 60)).unwrap();
            };
            let only_song = async || repository::find_all_songs(&db.pool).await.unwrap().remove(0);

            write("Kora & Kayah\0Hi, Lo");
            assert_eq!(scan(&db.pool, folder.path()).await.added, 1);
            let song = only_song().await;
            assert_eq!(
                (song.artists, song.artists_source),
                (vec!["Kora & Kayah".into(), "Hi, Lo".into()], ArtistsSource::Tags)
            );

            write("Moby feat. Sia");
            assert_eq!(scan(&db.pool, folder.path()).await.reimported, 1);
            let song = only_song().await;
            assert_eq!(
                (song.artists, song.artists_source),
                (vec!["Moby".into(), "Sia".into()], ArtistsSource::Text)
            );

            // A list made by hand stays as long as the credit does.
            sqlx::query("UPDATE songs SET artist = ' Moby feat. Sia ', artists = '{Moby}', artists_source = 'manual'")
                .execute(&db.pool)
                .await
                .unwrap();
            write("Moby feat. Sia");
            assert_eq!(scan(&db.pool, folder.path()).await.reimported, 1);
            let song = only_song().await;
            assert_eq!((song.artists, song.artists_source), (vec!["Moby".into()], ArtistsSource::Manual));
            write("Moby / Zedd");
            assert_eq!(scan(&db.pool, folder.path()).await.reimported, 1);
            let song = only_song().await;
            assert_eq!(
                (song.artists, song.artists_source),
                (vec!["Moby".into(), "Zedd".into()], ArtistsSource::Text)
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_split_credit_is_not_fixed_through_the_file() {
        run_with_test_db(async |db| {
            let folder = tempfile::tempdir().unwrap();
            let music_dir = folder.path().to_str().unwrap();
            let path = folder.path().join("song.mp3");
            encode(&path, FORMATS[0].1);
            let mut tag = id3::Tag::new();
            tag.set_title("Title");
            tag.set_artist("Kasia & Basia");
            tag.write_to_path(&path, id3::Version::Id3v24).unwrap();
            age(&path);
            scan(&db.pool, folder.path()).await;
            let song = repository::find_all_songs(&db.pool).await.unwrap().remove(0);
            assert_eq!(song.artists, ["Kasia", "Basia"]);
            let written = || {
                read_tag(&path)
                    .get_strings(ItemKey::TrackArtists)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            };
            let write = async || rewrite(&db.pool, music_dir, song.id, Change::Tags).await.unwrap();

            write().await;
            assert!(written().is_empty(), "nobody has confirmed the list");

            artist_lists::set_by_hand(&db.pool, song.id, &["Basia".into(), "Kasia".into()])
                .await
                .unwrap();
            write().await;
            assert_eq!(written(), ["Basia", "Kasia"]);

            // Given up again, and with it the list in the file.
            artist_lists::split_credit(&db.pool, song.id).await.unwrap();
            write().await;
            assert!(written().is_empty());

            artist_lists::save_names(&db.pool, &["Kasia & Basia".into()]).await.unwrap();
            let mut tag = id3::Tag::read_from_path(&path).unwrap();
            tag.set_title("Changed outside");
            tag.write_to_path(&path, id3::Version::Id3v24).unwrap();
            let file = OpenOptions::new().write(true).open(&path).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(600)).unwrap();
            assert_eq!(scan(&db.pool, folder.path()).await.reimported, 1);
            let song = find(&db.pool, song.id).await;
            assert_eq!(song.title, "Changed outside");
            assert_eq!(song.artists, ["Kasia & Basia"]);
        })
        .await;
    }

    #[tokio::test]
    async fn a_failing_database_leaves_the_file_as_it_was() {
        run_with_test_db(async |db| {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("song.mp3");
            make_file(&path, FORMATS[0].1);
            age(&path);
            scan(&db.pool, folder.path()).await;
            let song = repository::find_all_songs(&db.pool).await.unwrap().remove(0);
            let bytes = std::fs::read(&path).unwrap();
            let modified = std::fs::metadata(&path).unwrap().modified().unwrap();

            // One fails before the file is replaced, the other afterwards.
            let refuse_row = "ALTER TABLE library_files ADD CONSTRAINT refuse CHECK (file_hash = '') NOT VALID";
            let refuse_commit = "ALTER TABLE library_files DROP CONSTRAINT refuse;
                 CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'refused'; END $$;
                 CREATE CONSTRAINT TRIGGER refuse AFTER UPDATE ON songs
                 DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION refuse()";
            for statements in [refuse_row, refuse_commit] {
                sqlx::raw_sql(statements).execute(&db.pool).await.unwrap();
                let result = rewrite(&db.pool, folder.path().to_str().unwrap(), song.id, Change::Cover(None)).await;
                assert!(result.is_err());
                assert!(std::fs::read(&path).unwrap() == bytes);
                assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), modified);
                assert_eq!(entries(folder.path()), ["song.mp3"]);
                let now = find(&db.pool, song.id).await;
                assert_eq!((&now.audio_hash, now.has_cover), (&song.audio_hash, true));
            }
        })
        .await;
    }

    #[tokio::test]
    async fn the_old_file_is_kept_before_the_song_is_locked() {
        run_with_test_db(async |db| {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("song.mp3");
            make_file(&path, FORMATS[0].1);
            age(&path);
            scan(&db.pool, folder.path()).await;
            let id = repository::find_all_songs(&db.pool).await.unwrap()[0].id;
            // Stops at the first change of the row.
            sqlx::raw_sql(
                "CREATE FUNCTION hold() RETURNS trigger LANGUAGE plpgsql AS
                 $$ BEGIN PERFORM pg_advisory_xact_lock(42); RETURN NEW; END $$;
                 CREATE TRIGGER hold BEFORE UPDATE ON songs FOR EACH ROW EXECUTE FUNCTION hold()",
            )
            .execute(&db.pool)
            .await
            .unwrap();
            let mut holder = db.pool.begin().await.unwrap();
            sqlx::query("SELECT pg_advisory_xact_lock(42)").execute(&mut *holder).await.unwrap();

            let observed = tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    let waits: bool = sqlx::query_scalar(
                        "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                                        WHERE datname = current_database() AND wait_event_type = 'Lock')",
                    )
                    .fetch_one(&db.pool)
                    .await
                    .unwrap();
                    if waits {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                let names = entries(folder.path());
                holder.rollback().await.unwrap();
                names
            });
            let (written, observed) = tokio::join!(
                rewrite(&db.pool, folder.path().to_str().unwrap(), id, Change::Cover(None)),
                observed
            );
            written.unwrap();
            let names = observed.expect("the song is never changed");
            assert_eq!(names.len(), 3, "the file, its changed copy and what is kept: {names:?}");
            assert_eq!(entries(folder.path()), ["song.mp3"]);
        })
        .await;
    }

    #[tokio::test]
    async fn a_file_changed_outside_waits_for_the_scanner() {
        run_with_test_db(async |db| {
            let folder = tempfile::tempdir().unwrap();
            let music_dir = folder.path().to_str().unwrap();
            let path = folder.path().join("song.flac");
            make_file(&path, FORMATS[1].1);
            age(&path);
            scan(&db.pool, folder.path()).await;
            let id = repository::find_all_songs(&db.pool).await.unwrap()[0].id;
            apply(&path, &named("From outside", "", ""), Change::Tags);

            let error = rewrite(&db.pool, music_dir, id, Change::Tags).await.unwrap_err();
            assert_eq!(error.code(), "SONG_FILE_CHANGED");

            age(&path);
            assert_eq!(scan(&db.pool, folder.path()).await.reimported, 1);
            assert_eq!(find(&db.pool, id).await.title, "From outside");
            rewrite(&db.pool, music_dir, id, Change::Tags).await.unwrap();
        })
        .await;
    }

    #[tokio::test]
    async fn only_copies_left_by_a_kill_are_deleted() {
        run_with_test_db(async |db| {
            let folder = tempfile::tempdir().unwrap();
            let album = folder.path().join("Artist/Album");
            std::fs::create_dir_all(&album).unwrap();
            let id = Uuid::new_v4();
            for name in [format!(".surcast-{id}.mp3"), format!(".surcast-{id}")] {
                std::fs::write(album.join(name), "copy").unwrap();
            }
            let made = Beside::of(&album.join("song.flac"));
            std::fs::write(&made.0, "copy").unwrap();
            let mut others = vec![
                "song.mp3".to_owned(),
                ".surcast-notes.mp3".to_owned(),
                format!(".surcast-{id}.mp3.part"),
                format!(".surcast-{id}."),
                format!(".surcast-{id}x.mp3"),
                format!(".surcast-{}.mp3", id.simple()),
                format!(".surcast-{}.mp3", Uuid::nil()),
                format!("surcast-{id}.mp3"),
            ];
            for name in &others {
                std::fs::write(album.join(name), "kept").unwrap();
            }
            std::fs::create_dir(album.join(format!(".surcast-{id}.d"))).unwrap();
            others.push(format!(".surcast-{id}.d"));
            others.sort();

            remove_leftovers(db.pool.clone(), folder.path().to_str().unwrap().to_owned()).await;
            assert_eq!(entries(&album), others);
        })
        .await;
    }

    #[tokio::test]
    async fn a_kill_while_writing_does_not_undo_edits_of_the_library() {
        run_with_test_db(async |db| {
            let folder = tempfile::tempdir().unwrap();
            let music_dir = folder.path().to_str().unwrap();
            let path = folder.path().join("song.mp3");
            encode(&path, FORMATS[0].1);
            age(&path);
            scan(&db.pool, folder.path()).await;
            let id = repository::find_all_songs(&db.pool).await.unwrap()[0].id;
            sqlx::query("UPDATE songs SET title = 'Edited'").execute(&db.pool).await.unwrap();
            let original = std::fs::read(&path).unwrap();
            let touch = |seconds: u64| {
                let file = OpenOptions::new().write(true).open(&path).unwrap();
                file.set_modified(SystemTime::now() - Duration::from_secs(seconds)).unwrap();
            };

            // Before the file was replaced.
            assert!(repository::announce_rewritten_file(&db.pool, "song.mp3", id, "never written")
                .await
                .unwrap());
            touch(400);
            assert_eq!(scan(&db.pool, folder.path()).await.reimported, 0);
            assert_eq!(find(&db.pool, id).await.title, "Edited");
            assert!(repository::announce_rewritten_file(&db.pool, "song.mp3", id, "never written")
                .await
                .unwrap());

            // After that: the commit hangs, and is rolled back.
            sqlx::raw_sql(
                "CREATE FUNCTION hang() RETURNS trigger LANGUAGE plpgsql AS
                 $$ BEGIN PERFORM pg_sleep(2); RAISE EXCEPTION 'killed'; END $$;
                 CREATE CONSTRAINT TRIGGER hang AFTER UPDATE ON songs
                 DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION hang()",
            )
            .execute(&db.pool)
            .await
            .unwrap();
            let (pool, dir) = (db.pool.clone(), music_dir.to_owned());
            let cover = Cover::new(png("new")).unwrap();
            let writing = tokio::spawn(async move { replace(&pool, &dir, id, Change::Cover(Some(cover))).await });
            tokio::time::timeout(Duration::from_secs(20), async {
                while std::fs::read(&path).unwrap() == original {
                    assert!(!writing.is_finished(), "the file was not replaced");
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            writing.abort();
            assert!(writing.await.unwrap_err().is_cancelled());
            // Waits for the end of the transaction.
            sqlx::query("DROP TRIGGER hang ON songs").execute(&db.pool).await.unwrap();
            assert!(!find(&db.pool, id).await.has_cover, "the commit was not interrupted");

            touch(300);
            assert_eq!(scan(&db.pool, folder.path()).await.reimported, 0);
            let song = find(&db.pool, id).await;
            assert_eq!((song.title.as_str(), song.has_cover), ("Edited", true));
            assert_eq!(song.audio_hash, Some(sha256_blocking(&path).unwrap()));
            assert_eq!(song.file_size, std::fs::metadata(&path).unwrap().len() as i64);
        })
        .await;
    }
}
