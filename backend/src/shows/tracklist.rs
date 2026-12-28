//! What a show played, for other programs such as a web player: as JSON, or as
//! a ZIP with the covers. `static/openapi/shows.json` describes the format.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufWriter, Seek, Write};
use std::path::{Path as FilePath, PathBuf};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Local, SecondsFormat, Utc};
use serde::{Serialize, Serializer};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::io::AsyncReadExt;
use tokio::sync::{mpsc, Semaphore};
use tokio_stream::wrappers::ReceiverStream;
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::api::AppState;
use crate::broadcast::format::AudioFormat;
use crate::config::Config;
use crate::errors::{AppError, DbResult};
use crate::live::handlers::find_station;
use crate::live::recorder::{check_space, file_name_part, free_bytes, FreeBytes, Problem};
use crate::songs::cover::read_embedded_cover;
use crate::songs::handlers::{cover_extension_from_mime, resolve_audio_path};

const FORMAT: &str = "surcast-tracklist";
/// Grows when programs that know the format would misunderstand a document.
const VERSION: u32 = 1;
const DOCUMENT_NAME: &str = "tracklist.json";
/// Hex digits of the hash a cover is named by.
const HASH_DIGITS: usize = 16;
/// Sent at once.
const CHUNK: usize = 64 * 1024;
/// How often an archive is started over because covers were replaced meanwhile.
const ATTEMPTS: usize = 3;
/// A client that takes nothing for this long is given up.
const PATIENCE: Duration = Duration::from_secs(60);

/// Each archive takes space on the disk of the recordings until it is sent.
static ARCHIVES: Semaphore = Semaphore::const_new(3);

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/stations/{id}/broadcasts/{broadcast_id}/tracklist", get(serve_document))
        .route("/api/stations/{id}/broadcasts/{broadcast_id}/tracklist/zip", get(serve_archive))
}

#[derive(sqlx::FromRow)]
struct ShowRow {
    station_id: Uuid,
    station_name: String,
    station_slug: String,
    id: Uuid,
    kind: String,
    streamer_name: String,
    started_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
    recording_format: Option<AudioFormat>,
    recording_ms: Option<i64>,
    recording_clean: bool,
    tracklist: bool,
}

/// A row of `broadcast_tracks`.
#[derive(sqlx::FromRow)]
struct AiredTrack {
    song_id: Option<Uuid>,
    title: String,
    artist: String,
    artists: Vec<String>,
    album: String,
    duration_ms: Option<i64>,
    started_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
    offset_ms: Option<i64>,
    end_offset_ms: Option<i64>,
}

/// Title and artists, for comparing.
type Name = (String, Vec<String>);

impl AiredTrack {
    fn name(&self) -> Name {
        let artists = self.artists.iter().map(|artist| artist.to_lowercase());
        (self.title.to_lowercase(), artists.collect())
    }
}

#[derive(Serialize)]
struct Document {
    format: &'static str,
    version: u32,
    station: Station,
    show: Show,
    /// The id of a track is its place, counted from 1.
    #[serde(serialize_with = "by_id")]
    tracks: Vec<Track>,
    timeline: Vec<Airing>,
}

#[derive(Serialize)]
struct Station {
    id: Uuid,
    name: String,
    slug: String,
}

#[derive(Serialize)]
struct Show {
    id: Uuid,
    kind: String,
    name: String,
    started_at: Moment,
    ended_at: Option<Moment>,
    recording: Option<Recording>,
}

#[derive(Serialize)]
struct Recording {
    format: AudioFormat,
    duration_ms: Option<i64>,
    clean: bool,
}

#[derive(Serialize)]
struct Track {
    title: String,
    artist: String,
    artists: Vec<String>,
    album: String,
    duration_ms: Option<i64>,
    /// The path in the archive.
    cover: Option<String>,
    song_id: Option<Uuid>,
}

#[derive(Serialize)]
struct Airing {
    at: Moment,
    until: Option<Moment>,
    offset_ms: Option<i64>,
    end_offset_ms: Option<i64>,
    track: String,
}

struct Moment(DateTime<Utc>);

impl Serialize for Moment {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.to_rfc3339_opts(SecondsFormat::Millis, true))
    }
}

fn track_id(index: usize) -> String {
    (index + 1).to_string()
}

fn by_id<S: Serializer>(tracks: &[Track], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_map(tracks.iter().enumerate().map(|(index, track)| (track_id(index), track)))
}

/// Puts the document together, without covers. `aired` is in order of time.
fn describe(show: ShowRow, aired: Vec<AiredTrack>) -> Document {
    #[derive(PartialEq, Eq, Hash)]
    enum Identity {
        Song(Uuid),
        Name(Name),
    }

    // A song may have aired under several names, and may only later be the one
    // from the library.
    let mut songs = HashMap::new();
    for row in &aired {
        if let Some(song_id) = row.song_id {
            songs.entry(row.name()).or_insert(song_id);
        }
    }

    let mut tracks: Vec<Track> = Vec::new();
    let mut places = HashMap::new();
    let mut timeline = Vec::with_capacity(aired.len());
    for row in aired {
        let name = row.name();
        let identity = match row.song_id.or_else(|| songs.get(&name).copied()) {
            Some(song_id) => Identity::Song(song_id),
            None => Identity::Name(name),
        };
        let place = *places.entry(identity).or_insert(tracks.len());
        timeline.push(Airing {
            at: Moment(row.started_at),
            until: row.ended_at.map(Moment),
            offset_ms: row.offset_ms,
            end_offset_ms: row.end_offset_ms,
            track: track_id(place),
        });
        let track = Track {
            title: row.title,
            artist: row.artist,
            artists: row.artists,
            album: row.album,
            duration_ms: row.duration_ms,
            cover: None,
            song_id: row.song_id,
        };
        match tracks.get_mut(place) {
            None => tracks.push(track),
            // The latest copy counts, but a bare title does not replace what
            // the library knows.
            Some(earlier) if track.song_id.is_some() || earlier.song_id.is_none() => *earlier = track,
            Some(_) => {}
        }
    }

    Document {
        format: FORMAT,
        version: VERSION,
        station: Station {
            id: show.station_id,
            name: show.station_name,
            slug: show.station_slug,
        },
        show: Show {
            id: show.id,
            kind: show.kind,
            name: show.streamer_name,
            started_at: Moment(show.started_at),
            ended_at: show.ended_at.map(Moment),
            recording: show.recording_format.map(|format| Recording {
                format,
                duration_ms: show.recording_ms,
                clean: show.recording_clean,
            }),
        },
        tracks,
        timeline,
    }
}

async fn load(db: &PgPool, station: &str, broadcast_id: Uuid) -> Result<Document, AppError> {
    let station_id = find_station(db, station).await?;
    let show: ShowRow = sqlx::query_as(
        "SELECT s.id AS station_id, s.name AS station_name, s.slug AS station_slug, b.id, b.kind, b.streamer_name, \
                b.started_at, b.ended_at, b.recording_format, b.recording_ms, b.recording_clean, b.tracklist \
         FROM live_broadcasts b JOIN stations s ON s.id = b.station_id WHERE b.station_id = $1 AND b.id = $2",
    )
    .bind(station_id)
    .bind(broadcast_id)
    .fetch_optional(db)
    .await
    .db_error("failed to look up a show")?
    .ok_or_else(|| AppError::not_found("Show not found".into()))?;
    if !show.tracklist {
        return Err(AppError::not_found("No track list was kept for this show".into()).with_code("TRACKLIST_NOT_KEPT"));
    }
    let aired: Vec<AiredTrack> = sqlx::query_as(
        "SELECT song_id, title, artist, artists, album, duration_ms, started_at, ended_at, offset_ms, end_offset_ms \
         FROM broadcast_tracks WHERE broadcast_id = $1 ORDER BY started_at, id",
    )
    .bind(broadcast_id)
    .fetch_all(db)
    .await
    .db_error("failed to list the tracks of a show")?;
    Ok(describe(show, aired))
}

async fn serve_document(State(db): State<PgPool>, Path((station, broadcast_id)): Path<(String, Uuid)>) -> Result<Json<Document>, AppError> {
    load(&db, &station, broadcast_id).await.map(Json)
}

async fn serve_archive(
    State(db): State<PgPool>,
    State(config): State<Config>,
    Path((station, broadcast_id)): Path<(String, Uuid)>,
) -> Result<Response, AppError> {
    let document = load(&db, &station, broadcast_id).await?;
    let disposition = disposition(&document.show);
    let files = cover_files(&db, &config, &document).await?;
    let turn = ARCHIVES.acquire().await.expect("never closed");
    // The directory for large files. The one of the system may be in memory.
    let directory = PathBuf::from(&config.recordings_dir);
    let (archive, bytes) = pack(document, &files, &directory, &free_bytes()).await?;
    let headers = [
        (header::CONTENT_TYPE, HeaderValue::from_static("application/zip")),
        (header::CONTENT_LENGTH, HeaderValue::from(bytes)),
        (header::CONTENT_DISPOSITION, disposition),
    ];
    Ok((headers, send(archive, turn, PATIENCE)).into_response())
}

/// Keeps the turn until the archive is sent, or the client is gone or takes no
/// more. An archive that breaks off is shorter than announced.
fn send(archive: File, turn: impl Send + 'static, patience: Duration) -> Body {
    let (chunks, content) = mpsc::channel(1);
    tokio::spawn(async move {
        let _turn = turn;
        let mut archive = tokio::fs::File::from_std(archive);
        loop {
            let mut chunk = vec![0; CHUNK];
            let read = archive.read(&mut chunk).await;
            if matches!(read, Ok(0)) {
                break;
            }
            let failed = read.is_err();
            let next = read.map(|read| {
                chunk.truncate(read);
                chunk
            });
            let sent = tokio::time::timeout(patience, chunks.send(next)).await;
            if failed || !matches!(sent, Ok(Ok(()))) {
                break;
            }
        }
    });
    Body::from_stream(ReceiverStream::new(content))
}

/// Named like the recording of the show.
fn disposition(show: &Show) -> HeaderValue {
    let started_at = show.started_at.0.with_timezone(&Local).format("%Y-%m-%d_%H-%M-%S");
    let name = format!("{started_at}_{}.zip", file_name_part(&show.name));
    // For clients that do not know the second form.
    let ascii: String = name.chars().map(|c| if c.is_ascii() { c } else { '_' }).collect();
    let disposition = format!(
        "attachment; filename=\"{ascii}\"; filename*=UTF-8''{}",
        crate::util::url_encode(&name)
    );
    HeaderValue::try_from(disposition).expect("both names are ASCII")
}

/// Runs file operations and hides their errors from the client.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> io::Result<T> + Send + 'static) -> Result<T, AppError> {
    let result = tokio::task::spawn_blocking(work).await;
    result.unwrap_or_else(|error| Err(io::Error::other(error))).map_err(|error| {
        tracing::error!(%error, "failed to pack a track list");
        AppError::internal("Failed to pack a track list".into())
    })
}

/// The files with the covers, by song.
async fn cover_files(db: &PgPool, config: &Config, document: &Document) -> Result<HashMap<Uuid, String>, AppError> {
    let song_ids: Vec<Uuid> = document.tracks.iter().filter_map(|track| track.song_id).collect();
    let files: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, file_path FROM songs WHERE id = ANY($1) AND has_cover AND missing_since IS NULL")
            .bind(song_ids)
            .fetch_all(db)
            .await
            .db_error("failed to look up the files of a track list")?;
    let files = files.into_iter();
    Ok(files.map(|(id, path)| (id, resolve_audio_path(&config.music_dir, &path))).collect())
}

async fn require_space(free_bytes: &FreeBytes, directory: &FilePath) -> Result<(), AppError> {
    let checked = check_space(free_bytes.clone(), directory.to_owned()).await;
    checked.map_err(|problem| match problem {
        Problem::LowSpace => AppError::conflict(format!("No track list was packed: {}", problem.detail())).with_code("BACKUP_NO_SPACE"),
        Problem::Failed(reason) => {
            tracing::error!(reason, "failed to check the space for a track list");
            AppError::internal("Failed to pack a track list".into())
        }
    })
}

/// Writes the archive and returns it with its size.
async fn pack(
    mut document: Document,
    files: &HashMap<Uuid, String>,
    directory: &FilePath,
    free_bytes: &FreeBytes,
) -> Result<(File, u64), AppError> {
    require_space(free_bytes, directory).await?;
    for _ in 0..ATTEMPTS {
        let covers = name_covers(&mut document, files).await;
        if let Some(archive) = write_archive(&document, covers, directory, free_bytes).await? {
            return Ok(archive);
        }
    }
    Err(AppError::internal("The covers of a track list keep changing".into()))
}

/// Path in the archive and content of the cover in a file.
async fn read_cover(file: &str) -> Option<(String, Vec<u8>)> {
    let cover = read_embedded_cover(file.to_owned()).await?;
    let named = tokio::task::spawn_blocking(move || {
        let mut hash = hex::encode(Sha256::digest(&cover.data));
        hash.truncate(HASH_DIGITS);
        let extension = cover_extension_from_mime(&cover.mime)?;
        Some((format!("covers/{hash}.{extension}"), cover.data))
    });
    named.await.ok().flatten()
}

/// Tells every track its cover. Returns each cover once: its path in the
/// archive and a file that has it. The document comes first in the archive, so
/// this is done before anything is written.
async fn name_covers(document: &mut Document, files: &HashMap<Uuid, String>) -> Vec<(String, String)> {
    let mut covers: Vec<(String, String)> = Vec::new();
    // One at a time, because each is held in memory.
    for track in &mut document.tracks {
        track.cover = None;
        let Some(file) = track.song_id.and_then(|song_id| files.get(&song_id)) else {
            continue;
        };
        let Some((path, _)) = read_cover(file).await else {
            continue;
        };
        // Files may disagree about the type of the same image.
        let same = covers.iter().find(|(known, _)| known.split('.').next() == path.split('.').next());
        let path = match same {
            Some((known, _)) => known.clone(),
            None => {
                covers.push((path.clone(), file.clone()));
                path
            }
        };
        track.cover = Some(path);
    }
    covers
}

/// `None` when a cover is no longer the one the document names.
async fn write_archive(
    document: &Document,
    covers: Vec<(String, String)>,
    directory: &FilePath,
    free_bytes: &FreeBytes,
) -> Result<Option<(File, u64)>, AppError> {
    let text = serde_json::to_vec_pretty(document).map_err(|error| AppError::internal(error.to_string()))?;
    let target = directory.to_owned();
    let mut zip = blocking(move || {
        let mut zip = ZipWriter::new(BufWriter::with_capacity(CHUNK, nameless_file(&target)?));
        zip.start_file(DOCUMENT_NAME, SimpleFileOptions::default())?;
        zip.write_all(&text)?;
        Ok(zip)
    })
    .await?;
    for (path, file) in covers {
        // Recordings on the same disk end when it is full.
        require_space(free_bytes, directory).await?;
        let Some((_, data)) = read_cover(&file).await.filter(|(now, _)| *now == path) else {
            return Ok(None);
        };
        zip = blocking(move || {
            // Images are compressed already.
            let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            zip.start_file(path, stored)?;
            zip.write_all(&data)?;
            Ok(zip)
        })
        .await?;
    }
    let archive = blocking(move || {
        let mut archive = zip.finish()?.into_inner()?;
        archive.rewind()?;
        let bytes = archive.metadata()?.len();
        Ok((archive, bytes))
    })
    .await?;
    Ok(Some(archive))
}

/// A file that disappears when it is closed, whatever happens.
fn nameless_file(directory: &FilePath) -> io::Result<File> {
    std::fs::create_dir_all(directory)?;
    let path = directory.join(format!(".{}.tmp", Uuid::new_v4().simple()));
    let file = File::options().read(true).write(true).create_new(true).open(&path)?;
    std::fs::remove_file(&path)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use chrono::{TimeDelta, TimeZone};
    use serde_json::{json, Value};
    use zip::ZipArchive;

    use super::*;
    use crate::live::recorder::MIN_FREE_BYTES;

    fn at(ms: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 28, 20, 0, 0).unwrap() + TimeDelta::milliseconds(ms)
    }

    fn show() -> ShowRow {
        ShowRow {
            station_id: Uuid::from_u128(1),
            station_name: "Radio".into(),
            station_slug: "radio".into(),
            id: Uuid::from_u128(2),
            kind: "playlist".into(),
            streamer_name: "Evening".into(),
            started_at: at(0),
            ended_at: Some(at(600_000)),
            recording_format: Some(AudioFormat::Mp3),
            recording_ms: Some(540_000),
            recording_clean: true,
            tracklist: true,
        }
    }

    /// Takes a minute, and is in the recording where it was in the show.
    fn aired(minute: i64, song: Option<u128>, title: &str, artists: &[&str]) -> AiredTrack {
        let (start, end) = (minute * 60_000, (minute + 1) * 60_000);
        AiredTrack {
            song_id: song.map(Uuid::from_u128),
            title: title.into(),
            artist: artists.join(" / "),
            artists: artists.iter().map(|artist| (*artist).to_owned()).collect(),
            album: String::new(),
            duration_ms: song.map(|_| 61_000),
            started_at: at(start),
            ended_at: Some(at(end)),
            offset_ms: Some(start),
            end_offset_ms: Some(end),
        }
    }

    fn document(show: ShowRow, aired: Vec<AiredTrack>) -> Value {
        serde_json::to_value(describe(show, aired)).unwrap()
    }

    /// The track of every moment.
    fn played(document: &Value) -> Vec<&str> {
        let timeline = document["timeline"].as_array().unwrap();
        timeline.iter().map(|airing| airing["track"].as_str().unwrap()).collect()
    }

    #[test]
    fn a_document_has_every_field() {
        let mut only = aired(0, Some(7), "Turn Me On", &["Oliver Heldens", "Hi-Lo"]);
        only.started_at = at(3_120);
        only.offset_ms = Some(3_120);
        only.album = "Singles".into();
        assert_eq!(
            document(show(), vec![only]),
            json!({
                "format": "surcast-tracklist",
                "version": 1,
                "station": {"id": Uuid::from_u128(1), "name": "Radio", "slug": "radio"},
                "show": {
                    "id": Uuid::from_u128(2), "kind": "playlist", "name": "Evening",
                    "started_at": "2026-12-28T20:00:00.000Z", "ended_at": "2026-12-28T20:10:00.000Z",
                    "recording": {"format": "mp3", "duration_ms": 540_000, "clean": true},
                },
                "tracks": {
                    "1": {"title": "Turn Me On", "artist": "Oliver Heldens / Hi-Lo", "artists": ["Oliver Heldens", "Hi-Lo"],
                        "album": "Singles", "duration_ms": 61_000, "cover": null, "song_id": Uuid::from_u128(7)},
                },
                "timeline": [
                    {"at": "2026-12-28T20:00:03.120Z", "until": "2026-12-28T20:01:00.000Z", "offset_ms": 3_120, "end_offset_ms": 60_000,
                        "track": "1"},
                ],
            })
        );
    }

    #[test]
    fn a_song_edited_during_the_show_is_one_track_with_its_latest_name() {
        let document = document(
            show(),
            vec![
                aired(0, Some(7), "Blue Mnday", &["New Order"]),
                aired(1, Some(8), "Regret", &["New Order"]),
                aired(2, Some(7), "Blue Monday", &["New Order"]),
            ],
        );
        assert_eq!(played(&document), ["1", "2", "1"]);
        assert_eq!(document["tracks"].as_object().unwrap().len(), 2);
        assert_eq!(document["tracks"]["1"]["title"], "Blue Monday");
        assert_eq!(document["tracks"]["2"]["title"], "Regret");
    }

    #[test]
    fn a_title_without_a_song_joins_the_song_of_that_name() {
        // Before and after the library song, and under the name it had first.
        let document = document(
            show(),
            vec![
                aired(0, None, "ŻÓŁTY JESIENNY LIŚĆ", &["dżem", "Goście"]),
                aired(1, Some(7), "Żółty jesienny liść", &["Dżem", "goście"]),
                aired(2, Some(7), "Żółty jesienny liść (live)", &["Dżem"]),
                aired(3, None, "żółty jesienny liść", &["Dżem", "Goście"]),
            ],
        );
        assert_eq!(played(&document), ["1", "1", "1", "1"]);
        let track = &document["tracks"]["1"];
        assert_eq!(track["song_id"], json!(Uuid::from_u128(7)));
        assert_eq!(track["title"], "Żółty jesienny liść (live)", "the library knows more than a title");
        assert_eq!(track["duration_ms"], 61_000);
    }

    #[test]
    fn titles_without_a_song_are_told_apart_by_artist() {
        let document = document(
            show(),
            vec![
                aired(0, None, "Hurt", &["Nine Inch Nails"]),
                aired(1, None, "Hurt", &["Johnny Cash"]),
                aired(2, None, "HURT", &["Nine Inch Nails"]),
                aired(3, None, "Hurt", &[]),
            ],
        );
        assert_eq!(played(&document), ["1", "2", "1", "3"]);
        assert_eq!(document["tracks"]["1"]["title"], "HURT", "the latest copy");
        assert_eq!(document["tracks"]["1"]["song_id"], Value::Null);
        assert_eq!(document["tracks"]["3"]["artists"], json!([]));
    }

    #[test]
    fn two_songs_of_the_same_name_stay_two_tracks() {
        let rows = vec![aired(0, Some(7), "Intro", &["The xx"]), aired(1, Some(8), "Intro", &["The xx"])];
        assert_eq!(played(&document(show(), rows)), ["1", "2"]);
    }

    #[test]
    fn a_running_show_has_an_open_end() {
        let mut running = show();
        running.ended_at = None;
        running.recording_ms = None;
        let mut current = aired(1, Some(8), "Regret", &["New Order"]);
        current.ended_at = None;
        current.end_offset_ms = None;
        let document = document(running, vec![aired(0, Some(7), "Blue Monday", &["New Order"]), current]);
        assert_eq!(document["show"]["ended_at"], Value::Null);
        assert_eq!(document["show"]["recording"]["duration_ms"], Value::Null);
        assert_eq!(
            document["timeline"][1],
            json!({"at": "2026-12-28T20:01:00.000Z", "until": null, "offset_ms": 60_000, "end_offset_ms": null, "track": "2"})
        );
    }

    #[test]
    fn without_a_recording_there_are_no_offsets() {
        let mut unrecorded = show();
        unrecorded.recording_format = None;
        unrecorded.recording_ms = None;
        let mut only = aired(0, Some(7), "Blue Monday", &["New Order"]);
        only.offset_ms = None;
        only.end_offset_ms = None;
        let document = document(unrecorded, vec![only]);
        assert_eq!(document["show"]["recording"], Value::Null);
        assert_eq!(
            document["timeline"][0],
            json!({
                "at": "2026-12-28T20:00:00.000Z", "until": "2026-12-28T20:01:00.000Z",
                "offset_ms": null, "end_offset_ms": null, "track": "1",
            })
        );
    }

    #[test]
    fn a_show_without_tracks_has_an_empty_list() {
        let document = document(show(), Vec::new());
        assert_eq!(document["tracks"], json!({}));
        assert_eq!(document["timeline"], json!([]));
    }

    #[test]
    fn a_nameless_file_leaves_nothing_behind() {
        let directory = tempfile::tempdir().unwrap();
        let mut file = nameless_file(&directory.path().join("new")).unwrap();
        file.write_all(b"cover").unwrap();
        file.rewind().unwrap();
        let mut content = String::new();
        file.read_to_string(&mut content).unwrap();
        assert_eq!(content, "cover");
        assert_eq!(std::fs::read_dir(directory.path().join("new")).unwrap().count(), 0);
    }

    const FIRST: &[u8] = b"\xFF\xD8\xFFfirst";
    const SECOND: &[u8] = b"\xFF\xD8\xFFsecond";

    fn write_song(path: &str, cover: &[u8]) {
        use id3::TagLike;
        let mut tag = id3::Tag::new();
        tag.add_frame(id3::frame::Picture {
            mime_type: "image/jpeg".into(),
            picture_type: id3::frame::PictureType::CoverFront,
            description: String::new(),
            data: cover.to_vec(),
        });
        let mut file = Vec::new();
        tag.write_to(&mut file, id3::Version::Id3v24).unwrap();
        let mut silence = vec![0xFF, 0xFB, 0x90, 0x64];
        silence.resize(417, 0);
        file.extend(silence);
        std::fs::write(path, file).unwrap();
    }

    /// A show of two songs with different covers.
    struct Covered {
        dir: tempfile::TempDir,
        files: HashMap<Uuid, String>,
    }

    impl Covered {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let files = [(7, FIRST), (8, SECOND)].map(|(song, cover)| {
                let path = dir.path().join(format!("{song}.mp3")).to_str().unwrap().to_owned();
                write_song(&path, cover);
                (Uuid::from_u128(song), path)
            });
            Self {
                dir,
                files: HashMap::from(files),
            }
        }

        fn recordings(&self) -> PathBuf {
            self.dir.path().join("recordings")
        }

        /// `free` gets the number of the check and tells how much is left.
        async fn pack(&self, free: impl Fn(usize) -> u64 + Send + Sync + 'static) -> Result<(File, u64), AppError> {
            let aired = vec![
                aired(0, Some(7), "Blue Monday", &["New Order"]),
                aired(1, Some(8), "Regret", &["New Order"]),
            ];
            let checks = AtomicUsize::new(0);
            let free: FreeBytes = Arc::new(move |_: &FilePath| Ok::<u64, String>(free(checks.fetch_add(1, Ordering::Relaxed))));
            pack(describe(show(), aired), &self.files, &self.recordings(), &free).await
        }
    }

    #[tokio::test]
    async fn an_archive_never_takes_the_space_recordings_need() {
        let covered = Covered::new();
        // Before the archive and before each of its two covers.
        for enough in 0..=3 {
            let free = move |check: usize| if check < enough { MIN_FREE_BYTES } else { MIN_FREE_BYTES - 1 };
            let refused = covered.pack(free).await.err().map(|error| error.code());
            assert_eq!(refused, (enough < 3).then_some("BACKUP_NO_SPACE"), "room for {enough} checks");
        }
        assert_eq!(std::fs::read_dir(covered.recordings()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn covers_are_written_to_one_file_only() {
        let covered = Covered::new();
        let directory = covered.recordings();
        // Files without a name are only listed by the process that has them open.
        let open = move || {
            let files = std::fs::read_dir("/proc/self/fd").unwrap().flatten();
            files
                .filter(|file| std::fs::read_link(file.path()).is_ok_and(|target| target.starts_with(&directory)))
                .count()
        };
        let most = Arc::new(AtomicUsize::new(0));
        let seen = most.clone();
        let packed = covered
            .pack(move |_| {
                seen.fetch_max(open(), Ordering::Relaxed);
                MIN_FREE_BYTES
            })
            .await;
        assert!(packed.is_ok());
        assert_eq!(most.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn a_cover_replaced_meanwhile_is_packed_under_its_own_name() {
        const REPLACED: &[u8] = b"\xFF\xD8\xFFreplaced";
        let covered = Covered::new();
        let song = covered.files[&Uuid::from_u128(7)].clone();
        let packed = covered
            .pack(move |check| {
                // The document names the covers already, and none is written.
                if check == 1 {
                    write_song(&song, REPLACED);
                }
                MIN_FREE_BYTES
            })
            .await;
        let Ok((archive, _)) = packed else {
            panic!("the archive is started over");
        };
        let mut archive = ZipArchive::new(archive).unwrap();
        assert_eq!(archive.len(), 3);
        let list: Value = serde_json::from_reader(archive.by_name(DOCUMENT_NAME).unwrap()).unwrap();
        for (track, cover) in [("1", REPLACED), ("2", SECOND)] {
            let path = list["tracks"][track]["cover"].as_str().unwrap();
            let mut content = Vec::new();
            archive.by_name(path).unwrap().read_to_end(&mut content).unwrap();
            assert_eq!(content, cover, "{path}");
        }
    }

    #[tokio::test]
    async fn a_stalled_download_gives_its_turn_back() {
        let directory = tempfile::tempdir().unwrap();
        let mut archive = nameless_file(directory.path()).unwrap();
        archive.write_all(&[1; 4 * CHUNK]).unwrap();
        archive.rewind().unwrap();
        let turns = Arc::new(Semaphore::new(1));
        let turn = turns.clone().try_acquire_owned().unwrap();
        let body = send(archive, turn, Duration::from_millis(10));
        assert_eq!(turns.available_permits(), 0, "nothing is sent yet");
        // Nobody reads the body, but the client is still there.
        let next = tokio::time::timeout(Duration::from_secs(10), turns.acquire()).await;
        assert!(next.is_ok(), "the next one waits forever");
        drop(body);
    }
}
