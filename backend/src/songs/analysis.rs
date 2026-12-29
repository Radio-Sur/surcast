use std::collections::HashSet;
use std::io;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use gst_pbutils::prelude::*;
use gstreamer as gst;
use gstreamer_pbutils as gst_pbutils;
use sqlx::PgPool;
use tokio::sync::{mpsc, oneshot, Mutex};
use uuid::Uuid;

use crate::api::StreamersMap;
use crate::errors::{AppError, DbResult};
use crate::songs::cues::{self, Cues};
use crate::songs::ffmpeg::{self, Limits};
use crate::songs::handlers::{cover_extension_from_mime, resolve_audio_path};
use crate::songs::repository;
use crate::stations::handlers::stream::StationLifecycleLocks;

/// Metadata and duration discovered from decoded media by GStreamer.
#[derive(Debug, Default)]
pub(crate) struct DiscoveredMedia {
    pub(crate) duration: Option<i32>,
    pub(crate) title: Option<String>,
    pub(crate) artist: Option<String>,
    pub(crate) album: Option<String>,
    pub(crate) cover_data: Option<(Vec<u8>, String)>,
}

/// Cue/loudness analysis result attached to a song. Metadata discovery is
/// performed separately so upload and background analysis share one decoder-
/// independent fallback duration.
#[derive(Debug, Default)]
pub struct SongAnalysis {
    pub duration: Option<i32>,
    pub cue_in: f64,
    pub cue_out: f64,
    pub cross_start_next: f64,
    pub loudness: Option<f32>,
    pub loudness_range: Option<f32>,
    pub true_peak: Option<f32>,
    pub true_peak_db: Option<f32>,
    pub amplify: Option<f32>,
    pub sustained_ending: bool,
    pub longtail: bool,
    pub analyzed_at: Option<chrono::DateTime<chrono::Utc>>,
}

fn duration_seconds(value: f64) -> Option<i32> {
    if value.is_finite() && value > 0.0 {
        Some(value.round().clamp(1.0, i32::MAX as f64) as i32)
    } else {
        None
    }
}

fn usable_tag_text(value: &str) -> bool {
    value.split('\0').any(|part| !part.trim().is_empty())
}

fn cover_from_sample(sample: &gst::Sample) -> Option<(Vec<u8>, String)> {
    let buffer = sample.buffer()?;
    let mapped = buffer.map_readable().ok()?;
    if mapped.is_empty() {
        return None;
    }
    let mime = sample.caps()?.structure(0)?.name().to_string();
    cover_extension_from_mime(&mime)?;
    Some((mapped.as_slice().to_vec(), mime))
}

fn cover_from_tags(tags: &gst::TagListRef) -> Option<(Vec<u8>, String)> {
    tags.iter_tag::<gst::tags::Image>()
        .find_map(|value| cover_from_sample(&value.get()))
        .or_else(|| {
            tags.iter_tag::<gst::tags::PreviewImage>()
                .find_map(|value| cover_from_sample(&value.get()))
        })
}

fn apply_tags(media: &mut DiscoveredMedia, tags: &gst::TagListRef) {
    if media.title.is_none() {
        media.title = tags
            .iter_tag::<gst::tags::Title>()
            .map(|value| value.get().to_string())
            .find(|value| usable_tag_text(value));
    }
    if media.artist.is_none() {
        media.artist = tags
            .iter_tag::<gst::tags::Artist>()
            .map(|value| value.get().to_string())
            .find(|value| usable_tag_text(value));
    }
    if media.album.is_none() {
        media.album = tags
            .iter_tag::<gst::tags::Album>()
            .map(|value| value.get().to_string())
            .find(|value| usable_tag_text(value));
    }
    if media.cover_data.is_none() {
        media.cover_data = cover_from_tags(tags);
    }
}

fn discover_info(path: &std::path::Path) -> Result<gst_pbutils::DiscovererInfo, String> {
    gst::init().map_err(|error| error.to_string())?;
    let uri = gst::glib::filename_to_uri(path, None).map_err(|error| error.to_string())?;
    let discoverer = gst_pbutils::Discoverer::new(gst::ClockTime::from_seconds(10)).map_err(|error| error.to_string())?;
    discoverer.discover_uri(uri.as_str()).map_err(|error| error.to_string())
}

fn discover_duration(path: &std::path::Path) -> Option<i32> {
    discover_info(path)
        .ok()?
        .duration()
        .and_then(|duration| duration_seconds(duration.seconds_f64()))
}

/// Exact duration in seconds; `None` when the file has no decodable audio.
/// Blocks on GStreamer.
pub(crate) fn audio_duration_seconds(path: &std::path::Path) -> Option<f64> {
    let info = discover_info(path).ok()?;
    if info.audio_streams().is_empty() {
        return None;
    }
    info.duration().map(|duration| duration.seconds_f64())
}

fn discover_media_blocking(path: &std::path::Path) -> Result<DiscoveredMedia, String> {
    let info = discover_info(path)?;

    let mut media = DiscoveredMedia {
        duration: info.duration().and_then(|duration| duration_seconds(duration.seconds_f64())),
        ..Default::default()
    };
    for container in info.container_streams() {
        if let Some(tags) = container.tags() {
            apply_tags(&mut media, &tags);
        }
    }
    for audio in info.audio_streams() {
        if let Some(tags) = audio.tags() {
            apply_tags(&mut media, &tags);
        }
    }
    Ok(media)
}

pub(crate) async fn discover_media(audio_full_path: &str) -> DiscoveredMedia {
    let path = std::path::PathBuf::from(audio_full_path);
    match tokio::task::spawn_blocking(move || discover_media_blocking(&path)).await {
        Ok(Ok(media)) => media,
        Ok(Err(error)) => {
            tracing::debug!(path = %audio_full_path, %error, "GStreamer media discovery failed");
            DiscoveredMedia::default()
        }
        Err(error) => {
            tracing::warn!(path = %audio_full_path, %error, "GStreamer media discovery task failed");
            DiscoveredMedia::default()
        }
    }
}

fn finite(v: f64) -> Option<f32> {
    if v.is_finite() {
        Some(v as f32)
    } else {
        None
    }
}

/// Seconds.
const LONG_TAIL: f64 = 15.0;

fn measure_levels(path: &std::path::Path, limits: Limits) -> io::Result<(Vec<autocue_rs::MeasurePoint>, autocue_rs::CueResult)> {
    let options = autocue_rs::CueOptions::default();
    let points = ffmpeg::measure(path, &options, limits)?;
    let (levels, _) = autocue_rs::compute_cues(&points, &options).map_err(|error| io::Error::other(error.to_string()))?;
    Ok((points, levels))
}

/// Blocks for seconds, and on ffmpeg within `limits`. Without an `analyzed_at`
/// when the file could not be measured.
fn measure_blocking(path: &std::path::Path, limits: Limits) -> SongAnalysis {
    let measured = measure_levels(path, limits).map(|(points, levels)| (cues::find(&points, levels.loudness), levels));
    match measured {
        Ok((cues, levels)) => {
            let duration = duration_seconds(levels.duration).or_else(|| discover_duration(path));
            let cues = cues.unwrap_or(Cues {
                cue_in: 0.0,
                start_next: levels.duration,
                cue_out: levels.duration,
                sustained: false,
            });
            SongAnalysis {
                duration,
                cue_in: cues.cue_in,
                cue_out: cues.cue_out,
                cross_start_next: cues.start_next,
                loudness: finite(levels.loudness),
                loudness_range: finite(levels.loudness_range),
                true_peak: finite(levels.true_peak),
                true_peak_db: finite(levels.true_peak_db),
                amplify: finite(levels.amplify),
                sustained_ending: cues.sustained,
                longtail: cues.cue_out - cues.start_next > LONG_TAIL,
                analyzed_at: Some(chrono::Utc::now()),
            }
        }
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "audio analysis failed, using defaults");
            // Nothing else reads the file: what stopped ffmpeg may stop it, too.
            SongAnalysis::default()
        }
    }
}

/// Speech and other short clips are measured within a second or two, and the
/// blocks of all stations wait for them.
const CLIP: Limits = Limits {
    total: Duration::from_secs(60),
    ..ffmpeg::MEASURING
};

/// Runs autocue-rs cue/loudness analysis of a short clip off the async runtime.
pub async fn analyze_audio(audio_full_path: &str) -> SongAnalysis {
    let path = std::path::PathBuf::from(audio_full_path);
    tokio::task::spawn_blocking(move || measure_blocking(&path, CLIP))
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(path = %audio_full_path, %error, "audio analysis task failed, using defaults");
            SongAnalysis::default()
        })
}

/// What a short clip needs to be played like a song.
#[derive(Debug)]
pub(crate) struct ClipAnalysis {
    /// Seconds.
    pub duration: f64,
    pub cue_in: f64,
    /// `None` when nothing worth skipping follows the sound.
    pub cue_out: Option<f64>,
    pub loudness: Option<f32>,
    pub true_peak_db: Option<f32>,
}

/// Silence shorter than this stays: cue points are only exact to 0.1 s and
/// must not cut into the end of a clip.
const KEPT_SILENCE: f64 = 0.5;

/// Decodes the whole file. `None` when it cannot be played.
pub(crate) async fn analyze_clip(path: &std::path::Path) -> Option<ClipAnalysis> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        // The player uses GStreamer, the measurement ffmpeg: both must read it.
        let announced = audio_duration_seconds(&path)?;
        let (_, cues) = measure_levels(&path, ffmpeg::MEASURING)
            .inspect_err(|error| tracing::debug!(path = %path.display(), %error, "clip cannot be decoded"))
            .ok()?;
        // Exact, unless the file has no length in its header and it is a guess.
        let duration = if (announced - cues.duration).abs() < 0.2 {
            announced
        } else {
            cues.duration
        };
        Some(ClipAnalysis {
            duration,
            cue_in: cues.cue_in,
            cue_out: Some(cues.cue_out).filter(|cue_out| duration - cue_out > KEPT_SILENCE && *cue_out > cues.cue_in),
            loudness: finite(cues.loudness),
            true_peak_db: finite(cues.true_peak_db),
        })
    })
    .await
    .ok()?
}

/// Files that could not be analyzed, by song and `updated_at`: a changed file
/// gets another try.
type Failed = Vec<(Uuid, DateTime<Utc>)>;

/// One song is analyzed at a time in the whole process.
static TURN: Mutex<Failed> = Mutex::const_new(Vec::new());

/// Files whose audio could not be hashed because reading them failed.
static UNREAD: Mutex<Failed> = Mutex::const_new(Vec::new());

/// Gets every analyzed song once [`spawn`] was called.
static ANALYZED: OnceLock<mpsc::UnboundedSender<Uuid>> = OnceLock::new();

/// How often the queues and the library are searched when nothing is left.
const IDLE: Duration = Duration::from_secs(10);

/// Queue rows `sq` of stations `st` whose song `s` is needed but was never
/// analyzed, except for what is on air already. `$1` and `$2` are the
/// [`Failed`] ones.
const QUEUED: &str = "FROM station_queue sq
     JOIN stations st ON st.id = sq.station_id AND (st.loudness_enabled OR st.transition_mode = 'autocue')
     JOIN songs s ON s.id = sq.song_id AND s.analyzed_at IS NULL AND s.missing_since IS NULL
     WHERE NOT sq.id = ANY(st.consumed_queue_item_ids)
       AND (NOT st.is_started OR sq.id IS DISTINCT FROM st.current_queue_item_id)
       AND (s.id, s.updated_at) NOT IN (SELECT * FROM UNNEST($1::uuid[], $2::timestamptz[]))";

#[derive(sqlx::FromRow)]
struct Pending {
    id: Uuid,
    file_path: String,
    updated_at: DateTime<Utc>,
}

/// The queued song that airs first, over all stations.
async fn next_queued(db: &PgPool, failed: &Failed) -> Result<Option<Pending>, AppError> {
    let (ids, versions): (Vec<_>, Vec<_>) = failed.iter().copied().unzip();
    sqlx::query_as(&format!(
        "WITH pending AS (SELECT sq.id AS item_id, s.id, s.file_path, s.updated_at, st.is_started {QUEUED}),
              places AS (SELECT unplayed.id AS item_id, ROW_NUMBER() OVER (PARTITION BY station_id ORDER BY position) AS place
                         FROM station_queue unplayed JOIN stations ON stations.id = station_id
                         WHERE NOT unplayed.id = ANY(consumed_queue_item_ids))
         SELECT id, file_path, updated_at FROM pending JOIN places USING (item_id) ORDER BY is_started DESC, place LIMIT 1"
    ))
    .bind(ids)
    .bind(versions)
    .fetch_optional(db)
    .await
    .db_error("failed to find a queued song to analyze")
}

async fn is_queued(db: &PgPool, failed: &Failed, station_id: Uuid, song_id: Uuid) -> Result<bool, AppError> {
    let (ids, versions): (Vec<_>, Vec<_>) = failed.iter().copied().unzip();
    sqlx::query_scalar(&format!("SELECT EXISTS(SELECT 1 {QUEUED} AND st.id = $3 AND s.id = $4)"))
        .bind(ids)
        .bind(versions)
        .bind(station_id)
        .bind(song_id)
        .fetch_one(db)
        .await
        .db_error("failed to check a queued song")
}

/// A song that no queue needs yet, while some station levels its loudness.
async fn next_in_library(db: &PgPool, failed: &Failed) -> Result<Option<Pending>, AppError> {
    let (ids, versions): (Vec<_>, Vec<_>) = failed.iter().copied().unzip();
    sqlx::query_as(
        "SELECT id, file_path, updated_at FROM songs
         WHERE analyzed_at IS NULL AND missing_since IS NULL AND EXISTS(SELECT 1 FROM stations WHERE loudness_enabled)
           AND (id, updated_at) NOT IN (SELECT * FROM UNNEST($1::uuid[], $2::timestamptz[]))
         LIMIT 1",
    )
    .bind(ids)
    .bind(versions)
    .fetch_optional(db)
    .await
    .db_error("failed to find a library song to analyze")
}

/// A song nobody compared with the others yet, see [`super::duplicates`].
async fn next_unexamined(db: &PgPool, failed: &Failed) -> Result<Option<Pending>, AppError> {
    let (ids, versions): (Vec<_>, Vec<_>) = failed.iter().copied().unzip();
    sqlx::query_as(
        "SELECT id, file_path, updated_at FROM songs
         WHERE content_hash IS NULL AND missing_since IS NULL
           AND (id, updated_at) NOT IN (SELECT * FROM UNNEST($1::uuid[], $2::timestamptz[]))
         LIMIT 1",
    )
    .bind(ids)
    .bind(versions)
    .fetch_optional(db)
    .await
    .db_error("failed to find a song to examine")
}

/// What one song may hold [`TURN`] for after the limits of ffmpeg, because
/// other code reads the file as well.
const SPARE: Duration = Duration::from_secs(60);

/// Runs `work` in a thread of its own, because it cannot get its priority back.
/// ffmpeg inherits it. After `limit` the thread is left alone.
async fn at_low_priority<T: Send + 'static>(limit: Duration, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (done, result) = oneshot::channel();
    std::thread::spawn(move || {
        // SAFETY: changes nothing but the priority of this thread.
        unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 19) };
        let _ = done.send(work());
    });
    tokio::time::timeout(limit, result).await.ok()?.ok()
}

/// MD5 of the packets of the first audio stream as they are stored, so that
/// tags and covers make no difference. Empty when there is no audio, `None`
/// when the file could not be read at all.
pub(crate) fn content_hash_blocking(path: &std::path::Path) -> Option<String> {
    /// Of no data.
    const NOTHING: &str = "d41d8cd98f00b204e9800998ecf8427e";
    let mut command = std::process::Command::new("ffmpeg");
    command
        .args(["-nostdin", "-v", "error", "-i"])
        .arg(path)
        .args(["-map", "0:a:0", "-c", "copy", "-f", "md5", "-"]);
    let (status, output) = ffmpeg::run(&mut command, ffmpeg::READING)
        .inspect_err(|error| tracing::warn!(path = %path.display(), %error, "ffmpeg could not read a song to compare it"))
        .ok()?;
    if status.success() {
        let text = String::from_utf8_lossy(&output);
        let hash = text.trim().strip_prefix("MD5=")?;
        return Some(if hash == NOTHING { String::new() } else { hash.to_owned() });
    }
    // Killed, or the file is not there: that says nothing about the audio.
    (status.code().is_some() && std::fs::File::open(path).is_ok()).then(String::new)
}

async fn examine_song(db: &PgPool, song: Pending, music_dir: &str, failed: &mut Failed) {
    let path = std::path::PathBuf::from(resolve_audio_path(music_dir, &song.file_path));
    let hash = at_low_priority(ffmpeg::READING.total + SPARE, move || content_hash_blocking(&path))
        .await
        .flatten();
    let stored = match hash {
        Some(hash) => repository::save_content_hash(db, song.id, song.updated_at, &hash).await.is_ok(),
        None => false,
    };
    if !stored {
        failed.push((song.id, song.updated_at));
    }
}

async fn analyze_song(db: &PgPool, song: Pending, music_dir: &str, failed: &mut Failed) {
    let path = std::path::PathBuf::from(resolve_audio_path(music_dir, &song.file_path));
    let analysis = at_low_priority(ffmpeg::MEASURING.total + SPARE, move || measure_blocking(&path, ffmpeg::MEASURING))
        .await
        .unwrap_or_default();
    let stored = analysis.analyzed_at.is_some() && repository::update_song_analysis(db, song.id, &analysis).await.is_ok();
    if !stored {
        failed.push((song.id, song.updated_at));
    } else if let Some(analyzed) = ANALYZED.get() {
        let _ = analyzed.send(song.id);
    }
}

/// Returns once the song needs no analysis for the queue of the station, or
/// has none after all.
async fn ensure_analyzed(db: PgPool, song_id: Uuid, station_id: Uuid, music_dir: String) {
    loop {
        let mut failed = TURN.lock().await;
        if !is_queued(&db, &failed, station_id, song_id).await.unwrap_or(false) {
            return;
        }
        // Not necessarily this one: a song put at the front does not wait for
        // the hundreds that were queued before.
        let Ok(Some(song)) = next_queued(&db, &failed).await else {
            return;
        };
        analyze_song(&db, song, &music_dir, &mut failed).await;
    }
}

/// Fire-and-forget entry point used at every place songs are added to a
/// station queue. Only analyzes for stations that need it: to level the
/// loudness, or for the `autocue` transition mode. Never holds up the queue;
/// a song that airs before its turn is played as it is.
pub fn spawn_analysis(db: &PgPool, song_id: Uuid, station_id: Uuid, music_dir: &str) {
    tokio::spawn(ensure_analyzed(db.clone(), song_id, station_id, music_dir.to_string()));
}

/// Hands new results to running stations, and analyzes what
/// [`spawn_analysis`] did not see: queues from before a restart or a changed
/// setting, and then the rest of the library. Also compares the audio of all
/// songs.
pub fn spawn(db: PgPool, streamers: StreamersMap, lifecycle: Arc<StationLifecycleLocks>, music_dir: String) {
    let (sender, analyzed) = mpsc::unbounded_channel();
    let _ = ANALYZED.set(sender);
    tokio::spawn({
        let (db, music_dir) = (db.clone(), music_dir.clone());
        async move { hand_over(&db, &streamers, &lifecycle, &music_dir, analyzed, STATION_PATIENCE).await }
    });
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(analyze_next(&db, &music_dir).await).await;
        }
    });
}

/// Analyzes or examines one song, if there is any. Returns how long to rest.
async fn analyze_next(db: &PgPool, music_dir: &str) -> Duration {
    let mut failed = TURN.lock().await;
    if let Ok(Some(song)) = next_queued(db, &failed).await {
        analyze_song(db, song, music_dir, &mut failed).await;
        return Duration::ZERO;
    }
    let started = Instant::now();
    let mut unread = UNREAD.lock().await;
    // Before the analysis, which takes many times longer.
    if let Ok(Some(song)) = next_unexamined(db, &unread).await {
        examine_song(db, song, music_dir, &mut unread).await;
    } else if let Ok(Some(song)) = next_in_library(db, &failed).await {
        analyze_song(db, song, music_dir, &mut failed).await;
    } else {
        return IDLE;
    }
    // A big library keeps this busy for hours: half of one core at most.
    started.elapsed()
}

/// How long one station may keep new results from the others.
const STATION_PATIENCE: Duration = Duration::from_secs(10);

/// Reloads the queues that hold the analyzed songs, so that a staged song
/// follows by the new cue points. A station that does not take its queue
/// within `patience` is visited again with the next results, or that much
/// later when there are none.
async fn hand_over(
    db: &PgPool,
    streamers: &StreamersMap,
    lifecycle: &StationLifecycleLocks,
    music_dir: &str,
    mut analyzed: mpsc::UnboundedReceiver<Uuid>,
    patience: Duration,
) {
    let mut songs: Vec<Uuid> = Vec::new();
    let mut stations: HashSet<Uuid> = HashSet::new();
    loop {
        let unfinished = !songs.is_empty() || !stations.is_empty();
        tokio::select! {
            received = analyzed.recv_many(&mut songs, 100) => {
                if received == 0 {
                    return;
                }
            }
            () = tokio::time::sleep(patience), if unfinished => {}
        }
        let queued = sqlx::query_scalar::<_, Uuid>("SELECT DISTINCT station_id FROM station_queue WHERE song_id = ANY($1)")
            .bind(&songs)
            .fetch_all(db)
            .await
            .db_error("failed to find the stations of analyzed songs");
        match queued {
            Ok(queued) => {
                stations.extend(queued);
                songs.clear();
            }
            Err(error) => tracing::warn!(%error, "running stations do not know the new analysis yet"),
        }
        let visits = stations.drain().map(|station_id| async move {
            let refreshed = tokio::time::timeout(patience, refresh_station(db, streamers, lifecycle, music_dir, station_id)).await;
            match refreshed {
                Ok(Ok(())) => return None,
                Ok(Err(error)) => tracing::warn!(%station_id, %error, "the station does not know the new analysis yet"),
                Err(_) => tracing::warn!(%station_id, "the station is busy and does not know the new analysis yet"),
            }
            Some(station_id)
        });
        let missed = futures::future::join_all(visits).await;
        stations.extend(missed.into_iter().flatten());
    }
}

/// The queue itself is unchanged, so clients are not told.
async fn refresh_station(
    db: &PgPool,
    streamers: &StreamersMap,
    lifecycle: &StationLifecycleLocks,
    music_dir: &str,
    station_id: Uuid,
) -> Result<(), AppError> {
    // A station that is starting may have read the queue already.
    let _guard = lifecycle.lock(station_id).await;
    let streamer = streamers
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&station_id)
        .cloned();
    if let Some(streamer) = streamer {
        let songs = crate::stations::repository::find_station_song_info(db, station_id, music_dir).await?;
        if let Err(error) = streamer.reload_songs(songs, true).await {
            tracing::warn!(%station_id, %error, "the station did not take the new analysis");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stations::handlers::stream::tests::recording_streamer;
    use crate::streamer::testsupport::RecordingPipeline;
    use base64::Engine;
    use id3::TagLike;

    const COVER_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Y9Zl1sAAAAASUVORK5CYII=";

    fn cover_bytes() -> Vec<u8> {
        base64::engine::general_purpose::STANDARD.decode(COVER_BASE64).unwrap()
    }

    #[test]
    fn tag_text_requires_content_after_sanitization() {
        assert!(!usable_tag_text("\0 \0"));
        assert!(usable_tag_text("Artist\0Guest"));
    }

    fn write_tagged_mp3(path: &std::path::Path) {
        gst::init().unwrap();
        let pipeline = gst::parse::launch(
            "audiotestsrc num-buffers=128 ! audioconvert ! lamemp3enc target=bitrate cbr=true bitrate=128 ! mpegaudioparse ! filesink name=output",
        )
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        pipeline.by_name("output").unwrap().set_property("location", path.to_str().unwrap());
        pipeline.set_state(gst::State::Playing).unwrap();
        let message = pipeline
            .bus()
            .unwrap()
            .timed_pop_filtered(gst::ClockTime::from_seconds(10), &[gst::MessageType::Eos, gst::MessageType::Error])
            .expect("MP3 encoder pipeline must reach EOS");
        pipeline.set_state(gst::State::Null).unwrap();
        assert_eq!(message.type_(), gst::MessageType::Eos, "{message:?}");

        let mut tag = id3::Tag::new();
        tag.set_title("GStreamer Title");
        tag.set_artist("GStreamer Artist");
        tag.set_album("GStreamer Album");
        tag.add_frame(id3::frame::Picture {
            mime_type: "image/png".to_string(),
            picture_type: id3::frame::PictureType::CoverFront,
            description: String::new(),
            data: cover_bytes(),
        });
        tag.write_to_path(path, id3::Version::Id3v24).unwrap();
    }

    fn write_wav(path: &std::path::Path, duration_seconds: u32) {
        let sample_rate = 44_100u32;
        let samples = sample_rate * duration_seconds;
        let data_len = samples * 2;
        let mut wav = Vec::with_capacity((44 + data_len) as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        for index in 0..samples {
            let sample = if index % 32 < 16 { 8_000i16 } else { -8_000i16 };
            wav.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(path, wav).unwrap();
    }

    #[tokio::test]
    async fn analyze_audio_reports_decoded_duration() {
        let file = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
        write_wav(file.path(), 2);

        let analysis = analyze_audio(file.path().to_str().unwrap()).await;
        assert_eq!(analysis.duration, Some(2));
    }

    #[test]
    fn points_are_those_of_autocue() {
        let file = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
        write_wav(file.path(), 6);
        // Silence around the sound, where there is no loudness.
        let mut wav = std::fs::read(file.path()).unwrap();
        let end = wav.len();
        wav[44..44 + 88_200].fill(0);
        wav[end - 88_200..].fill(0);
        std::fs::write(file.path(), wav).unwrap();

        let options = autocue_rs::CueOptions::default();
        let expected = autocue_rs::measure(file.path(), &options).unwrap();
        let (points, levels) = measure_levels(file.path(), ffmpeg::MEASURING).unwrap();
        assert!(points.len() > 50, "{}", points.len());
        // As text, because NaN is not equal to itself.
        assert_eq!(format!("{points:?}"), format!("{expected:?}"));
        let expected = autocue_rs::compute_cues(&expected, &options).unwrap().0;
        assert_eq!(format!("{levels:?}"), format!("{expected:?}"));
    }

    #[test]
    fn a_song_that_takes_too_long_counts_as_failed() {
        let file = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
        write_wav(file.path(), 2);
        let limits = Limits {
            total: Duration::ZERO,
            ..ffmpeg::MEASURING
        };
        let analysis = measure_blocking(file.path(), limits);
        assert!(analysis.analyzed_at.is_none());
        assert_eq!(analysis.duration, None, "the file is not read again");
    }

    #[tokio::test]
    async fn work_that_hangs_gives_the_turn_back() {
        let (resume, hanging) = std::sync::mpsc::channel::<()>();
        assert_eq!(
            at_low_priority(Duration::from_millis(20), move || hanging.recv().is_ok()).await,
            None
        );
        drop(resume);
        assert_eq!(at_low_priority(Duration::from_secs(30), || 1).await, Some(1));
    }

    #[tokio::test]
    async fn discover_media_reads_text_and_cover_tags() {
        let file = tempfile::Builder::new().suffix(".mp3").tempfile().unwrap();
        write_tagged_mp3(file.path());

        let media = discover_media(file.path().to_str().unwrap()).await;

        assert_eq!(media.title.as_deref(), Some("GStreamer Title"));
        assert_eq!(media.artist.as_deref(), Some("GStreamer Artist"));
        assert_eq!(media.album.as_deref(), Some("GStreamer Album"));
        assert_eq!(media.cover_data, Some((cover_bytes(), "image/png".to_string())));
    }

    /// Compared with the others already.
    async fn insert_song(db: &PgPool, file: &std::path::Path) -> Uuid {
        sqlx::query_scalar("INSERT INTO songs (title, file_path, content_hash) VALUES ('Song', $1, 'known') RETURNING id")
            .bind(file.to_str().unwrap())
            .fetch_one(db)
            .await
            .unwrap()
    }

    async fn insert_station(db: &PgPool, name: &str) -> Uuid {
        sqlx::query_scalar(
            "WITH owner AS (INSERT INTO users (username, password_hash) VALUES ($1, 'x') RETURNING id)
             INSERT INTO stations (name, slug, created_by, is_started) SELECT $1, $1, id, true FROM owner RETURNING id",
        )
        .bind(name)
        .fetch_one(db)
        .await
        .unwrap()
    }

    async fn enqueue(db: &PgPool, station: Uuid, songs: &[Uuid]) {
        for (position, song) in songs.iter().enumerate() {
            sqlx::query("INSERT INTO station_queue (station_id, song_id, position) VALUES ($1, $2, $3)")
                .bind(station)
                .bind(song)
                .bind(position as i32)
                .execute(db)
                .await
                .unwrap();
        }
    }

    async fn loudness(db: &PgPool, song: Uuid) -> Option<f32> {
        sqlx::query_scalar("SELECT loudness FROM songs WHERE id = $1")
            .bind(song)
            .fetch_one(db)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn queued_songs_are_analyzed_in_the_order_they_air() {
        crate::test_db::run_with_test_db(async |db| {
            let db = &db.pool;
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("song.wav");
            write_wav(&file, 2);
            let broken_file = dir.path().join("broken.wav");
            std::fs::write(&broken_file, "no audio").unwrap();
            let mut songs = Vec::new();
            for _ in 0..5 {
                songs.push(insert_song(db, &file).await);
            }
            let broken = insert_song(db, &broken_file).await;
            let [played, first, second, third, other] = songs[..] else {
                unreachable!()
            };
            let busy = insert_station(db, "busy").await;
            enqueue(db, busy, &[played, broken, first, second, third]).await;
            sqlx::query("UPDATE stations SET consumed_queue_item_ids = ARRAY(SELECT id FROM station_queue WHERE song_id = $1)")
                .bind(played)
                .execute(db)
                .await
                .unwrap();
            let calm = insert_station(db, "calm").await;
            let on_air = insert_song(db, &file).await;
            enqueue(db, calm, &[on_air, other]).await;
            sqlx::query("UPDATE stations SET current_queue_item_id = (SELECT id FROM station_queue WHERE song_id = $1) WHERE id = $2")
                .bind(on_air)
                .bind(calm)
                .execute(db)
                .await
                .unwrap();

            // Asked for the third: whatever airs before it goes first.
            ensure_analyzed(db.clone(), second, busy, String::new()).await;
            for song in [first, second, other] {
                assert!(loudness(db, song).await.is_some());
            }
            for song in [played, on_air, broken, third] {
                assert_eq!(loudness(db, song).await, None);
            }
            // The broken file is not tried again and again.
            assert_eq!(next_queued(db, &*TURN.lock().await).await.unwrap().unwrap().id, third);
            tokio::time::timeout(Duration::from_secs(5), ensure_analyzed(db.clone(), broken, busy, String::new()))
                .await
                .unwrap();
        })
        .await;
    }

    #[tokio::test]
    async fn a_busy_station_gets_new_results_later_and_the_others_at_once() {
        crate::test_db::run_with_test_db(async |db| {
            let db = &db.pool;
            let file = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
            write_wav(file.path(), 1);
            let song = insert_song(db, file.path()).await;
            let streamers: StreamersMap = Default::default();
            let mut stations = Vec::new();
            for name in ["busy", "free"] {
                let station = insert_station(db, name).await;
                enqueue(db, station, &[song]).await;
                let item: Uuid = sqlx::query_scalar("SELECT id FROM station_queue WHERE station_id = $1")
                    .bind(station)
                    .fetch_one(db)
                    .await
                    .unwrap();
                let (streamer, events) = recording_streamer(db, station, Arc::new(RecordingPipeline::new())).await;
                streamers.lock().unwrap().insert(station, streamer.clone());
                stations.push((station, item, streamer, events));
            }
            let has_song = |index: usize| {
                let (_, item, streamer, _) = &stations[index];
                streamer.song_info(*item).is_some()
            };
            let until = async |index: usize| {
                while !has_song(index) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };

            let lifecycle = StationLifecycleLocks::default();
            let transition = lifecycle.lock(stations[0].0).await;
            let (sender, analyzed) = mpsc::unbounded_channel();
            sender.send(song).unwrap();
            let watched = async {
                until(1).await;
                assert!(!has_song(0));
                drop(transition);
                until(0).await;
            };
            tokio::select! {
                () = hand_over(db, &streamers, &lifecycle, "", analyzed, Duration::from_millis(200)) => panic!("results can still come"),
                watched = tokio::time::timeout(Duration::from_secs(30), watched) => watched.unwrap(),
            }
        })
        .await;
    }

    #[tokio::test]
    async fn a_long_queue_is_searched_quickly() {
        crate::test_db::run_with_test_db(async |db| {
            let db = &db.pool;
            let station = insert_station(db, "long").await;
            sqlx::query(
                "WITH added AS (INSERT INTO songs (title, file_path) SELECT n::text, n::text FROM generate_series(1, 5000) n RETURNING id, title)
                 INSERT INTO station_queue (station_id, song_id, position) SELECT $1, id, title::int FROM added",
            )
            .bind(station)
            .execute(db)
            .await
            .unwrap();
            sqlx::query("UPDATE stations SET consumed_queue_item_ids = ARRAY(SELECT id FROM station_queue WHERE position <= 100)")
                .execute(db)
                .await
                .unwrap();
            sqlx::query("ANALYZE").execute(db).await.unwrap();
            let mut fastest = Duration::MAX;
            for _ in 0..5 {
                let started = Instant::now();
                assert_eq!(next_queued(db, &Vec::new()).await.unwrap().unwrap().file_path, "101");
                fastest = fastest.min(started.elapsed());
            }
            assert!(fastest < Duration::from_millis(250), "{fastest:?}");
        })
        .await;
    }

    #[tokio::test]
    async fn songs_are_only_analyzed_for_stations_that_need_it() {
        crate::test_db::run_with_test_db(async |db| {
            let db = &db.pool;
            let file = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
            write_wav(file.path(), 1);
            let queued = insert_song(db, file.path()).await;
            let unused = insert_song(db, file.path()).await;
            let station = insert_station(db, "plain").await;
            enqueue(db, station, &[queued]).await;
            sqlx::query("UPDATE stations SET loudness_enabled = false, transition_mode = 'crossfade'")
                .execute(db)
                .await
                .unwrap();
            ensure_analyzed(db.clone(), queued, station, String::new()).await;
            assert_eq!(analyze_next(db, "").await, IDLE);
            assert_eq!(loudness(db, queued).await, None);

            // Cue points are needed for the queue, not for the library.
            sqlx::query("UPDATE stations SET transition_mode = 'autocue'")
                .execute(db)
                .await
                .unwrap();
            assert_eq!(analyze_next(db, "").await, Duration::ZERO);
            assert!(loudness(db, queued).await.is_some());
            assert_eq!(analyze_next(db, "").await, IDLE);

            sqlx::query("UPDATE stations SET loudness_enabled = true")
                .execute(db)
                .await
                .unwrap();
            assert_ne!(analyze_next(db, "").await, IDLE);
            assert!(loudness(db, unused).await.is_some());
            assert_eq!(analyze_next(db, "").await, IDLE);
        })
        .await;
    }

    #[test]
    fn tags_do_not_change_the_audio_hash() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original.mp3");
        write_tagged_mp3(&original);
        let retagged = dir.path().join("retagged.mp3");
        std::fs::copy(&original, &retagged).unwrap();
        let mut tag = id3::Tag::new();
        tag.set_title("A title of another length, and no cover");
        tag.write_to_path(&retagged, id3::Version::Id3v23).unwrap();
        assert_ne!(std::fs::read(&original).unwrap(), std::fs::read(&retagged).unwrap());
        let hash = content_hash_blocking(&original).unwrap();
        assert_eq!(hash.len(), 32, "{hash}");
        assert_eq!(content_hash_blocking(&retagged), Some(hash.clone()));

        let other = dir.path().join("other.wav");
        write_wav(&other, 1);
        let short = content_hash_blocking(&other).unwrap();
        write_wav(&other, 2);
        let long = content_hash_blocking(&other).unwrap();
        assert!(short != long && long != hash);

        std::fs::write(&other, "no audio").unwrap();
        assert_eq!(content_hash_blocking(&other), Some(String::new()));
        assert_eq!(content_hash_blocking(&dir.path().join("missing.mp3")), None);
    }

    #[tokio::test]
    async fn every_song_is_examined_once_and_again_when_its_file_changed() {
        crate::test_db::run_with_test_db(async |db| {
            let db = &db.pool;
            let dir = tempfile::tempdir().unwrap();
            let music_dir = dir.path().to_str().unwrap();
            write_wav(&dir.path().join("song.wav"), 1);
            std::fs::write(dir.path().join("broken.wav"), "no audio").unwrap();
            for path in ["song.wav", "broken.wav", "gone.wav"] {
                sqlx::query("INSERT INTO songs (title, file_path) VALUES ($1, $1)")
                    .bind(path)
                    .execute(db)
                    .await
                    .unwrap();
            }
            let hash = async |path: &str| -> Option<String> {
                sqlx::query_scalar("SELECT content_hash FROM songs WHERE file_path = $1")
                    .bind(path)
                    .fetch_one(db)
                    .await
                    .unwrap()
            };
            // No station is needed for this.
            for _ in 0..3 {
                assert_ne!(analyze_next(db, music_dir).await, IDLE);
            }
            assert_eq!(analyze_next(db, music_dir).await, IDLE);
            let first = hash("song.wav").await.unwrap();
            assert_eq!(hash("broken.wav").await.as_deref(), Some(""));
            assert_eq!(hash("gone.wav").await, None);

            // As the scanner does when it finds other audio in the file.
            write_wav(&dir.path().join("song.wav"), 2);
            let id = sqlx::query_scalar("SELECT id FROM songs WHERE file_path = 'song.wav'")
                .fetch_one(db)
                .await
                .unwrap();
            repository::refresh_song_file(db, id, "Song", "", "", 2, 1, "audio/wav", None, false)
                .await
                .unwrap();
            assert_eq!(hash("song.wav").await, None);
            assert_ne!(analyze_next(db, music_dir).await, IDLE);
            assert_ne!(hash("song.wav").await.unwrap(), first);

            // The song changed while its old file was read.
            let outdated = Utc::now() - chrono::TimeDelta::hours(1);
            repository::save_content_hash(db, id, outdated, "old").await.unwrap();
            assert_ne!(hash("song.wav").await.as_deref(), Some("old"));
        })
        .await;
    }
}
