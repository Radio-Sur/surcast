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

/// Blocks for seconds. Without an `analyzed_at` when the file could not be
/// measured.
fn measure_blocking(path: &std::path::Path) -> SongAnalysis {
    let opts = autocue_rs::CueOptions::default();
    let cues = autocue_rs::measure(path, &opts).and_then(|points| autocue_rs::compute_cues(&points, &opts).map(|result| result.0));
    let duration = cues
        .as_ref()
        .ok()
        .and_then(|cues| duration_seconds(cues.duration))
        .or_else(|| discover_duration(path));
    match cues {
        Ok(cues) => SongAnalysis {
            duration,
            cue_in: cues.cue_in,
            cue_out: cues.cue_out,
            cross_start_next: cues.cross_start_next,
            loudness: finite(cues.loudness),
            loudness_range: finite(cues.loudness_range),
            true_peak: finite(cues.true_peak),
            true_peak_db: finite(cues.true_peak_db),
            amplify: finite(cues.amplify),
            sustained_ending: cues.sustained_ending,
            longtail: cues.longtail,
            analyzed_at: Some(chrono::Utc::now()),
        },
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "audio analysis failed, using defaults");
            SongAnalysis {
                duration,
                ..Default::default()
            }
        }
    }
}

/// Runs autocue-rs cue/loudness analysis off the async runtime and discovers a
/// fallback duration only if cue analysis fails.
pub async fn analyze_audio(audio_full_path: &str) -> SongAnalysis {
    let path = std::path::PathBuf::from(audio_full_path);
    tokio::task::spawn_blocking(move || measure_blocking(&path))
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
        let options = autocue_rs::CueOptions::default();
        let cues = autocue_rs::measure(&path, &options)
            .and_then(|points| autocue_rs::compute_cues(&points, &options))
            .inspect_err(|error| tracing::debug!(path = %path.display(), %error, "clip cannot be decoded"))
            .ok()?
            .0;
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

async fn analyze_song(db: &PgPool, song: Pending, music_dir: &str, failed: &mut Failed) {
    let path = std::path::PathBuf::from(resolve_audio_path(music_dir, &song.file_path));
    let (done, analysis) = oneshot::channel();
    // A thread of its own, because it cannot get its priority back. ffmpeg
    // inherits it.
    std::thread::spawn(move || {
        // SAFETY: changes nothing but the priority of this thread.
        unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 19) };
        let _ = done.send(measure_blocking(&path));
    });
    let analysis = analysis.await.unwrap_or_default();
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
/// setting, and then the rest of the library.
pub fn spawn(db: PgPool, streamers: StreamersMap, lifecycle: Arc<StationLifecycleLocks>, music_dir: String) {
    let (sender, mut analyzed) = mpsc::unbounded_channel();
    let _ = ANALYZED.set(sender);
    tokio::spawn({
        let (db, music_dir) = (db.clone(), music_dir.clone());
        async move {
            while let Some(song_id) = analyzed.recv().await {
                if let Err(error) = refresh_stations(&db, &streamers, &lifecycle, &music_dir, song_id).await {
                    tracing::warn!(%song_id, %error, "running stations do not know the new analysis yet");
                }
            }
        }
    });
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(analyze_next(&db, &music_dir).await).await;
        }
    });
}

/// Analyzes one song, if there is any. Returns how long to rest.
async fn analyze_next(db: &PgPool, music_dir: &str) -> Duration {
    let mut failed = TURN.lock().await;
    if let Ok(Some(song)) = next_queued(db, &failed).await {
        analyze_song(db, song, music_dir, &mut failed).await;
        return Duration::ZERO;
    }
    let Ok(Some(song)) = next_in_library(db, &failed).await else {
        return IDLE;
    };
    let started = Instant::now();
    analyze_song(db, song, music_dir, &mut failed).await;
    // A big library keeps this busy for hours: half of one core at most.
    started.elapsed()
}

/// Reloads the queues that hold the song. The queue itself is unchanged, so
/// clients are not told.
async fn refresh_stations(
    db: &PgPool,
    streamers: &StreamersMap,
    lifecycle: &StationLifecycleLocks,
    music_dir: &str,
    song_id: Uuid,
) -> Result<(), AppError> {
    let stations: Vec<Uuid> = sqlx::query_scalar("SELECT DISTINCT station_id FROM station_queue WHERE song_id = $1")
        .bind(song_id)
        .fetch_all(db)
        .await
        .db_error("failed to find the stations of a song")?;
    for station_id in stations {
        // A station that is starting may have read the queue already.
        let _guard = lifecycle.lock(station_id).await;
        let streamer = streamers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&station_id)
            .cloned();
        if let Some(streamer) = streamer {
            let songs = crate::stations::repository::find_station_song_info(db, station_id, music_dir).await?;
            if let Err(error) = streamer.reload_songs(songs, false).await {
                tracing::warn!(%station_id, %error, "the station did not take the new analysis");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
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

    async fn insert_song(db: &PgPool, file: &std::path::Path) -> Uuid {
        sqlx::query_scalar("INSERT INTO songs (title, file_path) VALUES ('Song', $1) RETURNING id")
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
}
