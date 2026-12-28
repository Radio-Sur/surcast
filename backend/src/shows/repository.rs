use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::broadcast::format::{AudioFormat, EncoderSpec};
use crate::errors::{AppError, DbResult};
use crate::live::models::recording_spec;
use crate::live::repository::load_settings;
use crate::songs::artists::{artists_sql, split_artists, split_line, ArtistNames};

/// What a show is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Subject {
    /// The broadcast of a DJ.
    Live(Uuid),
    Playlist(Uuid),
}

/// How a show is kept. Settings changed later apply to the next one.
#[derive(Clone, Debug)]
pub(super) struct Plan {
    pub subject: Subject,
    pub name: String,
    /// `None`: not recorded.
    pub recording: Option<EncoderSpec>,
    /// Without jingles, speech and ads.
    pub is_clean: bool,
    pub tracklist: bool,
}

/// A playlist with a recording, a track list, or both.
#[derive(Clone, Debug, sqlx::FromRow)]
pub(super) struct KeptPlaylist {
    pub id: Uuid,
    name: String,
    record: bool,
    record_clean: bool,
    record_format: AudioFormat,
    record_bitrate_kbps: i32,
    tracklist: bool,
}

impl KeptPlaylist {
    pub fn plan(&self) -> Plan {
        Plan {
            subject: Subject::Playlist(self.id),
            name: self.name.clone(),
            recording: self.record.then(|| recording_spec(self.record_format, self.record_bitrate_kbps)),
            is_clean: self.record_clean,
            tracklist: self.tracklist,
        }
    }
}

/// Playlists of demo accounts are on air on real stations, too, but must not
/// fill the disk.
const KEPT_PLAYLISTS: &str = "SELECT p.id, p.name, p.record, p.record_clean, p.record_format, p.record_bitrate_kbps, p.tracklist \
                              FROM playlists p JOIN users u ON u.id = p.created_by \
                              WHERE u.role <> 'demo' AND (p.record OR p.tracklist)";

/// What a track list says about a song. A copy, because the song may be gone
/// later.
#[derive(Clone, Debug, Default, PartialEq, Eq, sqlx::FromRow)]
pub(super) struct Track {
    pub song_id: Option<Uuid>,
    pub title: String,
    pub artist: String,
    pub artists: Vec<String>,
    pub album: String,
    pub duration_ms: Option<i64>,
}

/// The playlist that a song of the queue belongs to. Those of a rotation belong
/// to none: they play between the songs of others. AutoDJ outside slots does not
/// queue runs of a playlist, but remembers where a song is from.
fn playlist_sql(row: &str) -> String {
    format!(
        "CASE WHEN {row}.auto_pick->>'rotation' = 'true' THEN NULL \
              ELSE COALESCE({row}.origin_playlist_id, ({row}.auto_pick->>'playlist')::uuid) END"
    )
}

/// A row of the queue that is on air.
#[derive(Clone, Debug, Default)]
pub(super) struct Item {
    /// The playlist it belongs to.
    pub origin: Option<Uuid>,
    /// It comes from the station's own AutoDJ, which may mix playlists.
    pub is_mixed: bool,
    /// The playlists of the next three songs.
    pub upcoming: Vec<Uuid>,
    /// Those of `origin` and of the running show that are kept.
    pub playlists: Vec<KeptPlaylist>,
    /// `None` for speech, jingles and ads.
    pub song: Option<Track>,
}

impl Item {
    pub fn playlist(&self, id: Uuid) -> Option<&KeptPlaylist> {
        self.playlists.iter().find(|playlist| playlist.id == id)
    }

    /// Whether the running show of `playlist` goes on: with an item of its
    /// own, or over a foreign one that it soon returns from.
    pub fn continues(&self, playlist: Uuid) -> bool {
        match self.origin {
            Some(origin) if origin == playlist => true,
            Some(origin) if !self.is_mixed && self.playlist(origin).is_some() => false,
            _ => self.upcoming.contains(&playlist),
        }
    }
}

/// `None` when the row is gone already. `running` is the playlist of the
/// running show.
pub(super) async fn find_item(db: &PgPool, station_id: Uuid, item_id: Uuid, running: Option<Uuid>) -> Result<Option<Item>, AppError> {
    #[derive(sqlx::FromRow)]
    struct Row {
        is_song: bool,
        origin: Option<Uuid>,
        is_mixed: bool,
        upcoming: Vec<Uuid>,
        #[sqlx(flatten)]
        track: Track,
    }
    // A block belongs to the same playlist as the song it was put beside: its
    // anchor, or else the closest one with the same origin.
    let row: Option<Row> = sqlx::query_as(&format!(
        "SELECT s.id IS NOT NULL AS is_song, COALESCE(beside.is_mixed, false) AS is_mixed, \
                CASE WHEN beside.id IS NULL THEN q.origin_playlist_id ELSE beside.playlist_id END AS origin, \
                ARRAY(SELECT coming.playlist_id \
                      FROM (SELECT {} AS playlist_id FROM station_queue n \
                            WHERE n.station_id = q.station_id AND n.song_id IS NOT NULL AND n.position > q.position \
                              AND n.id <> ALL(st.consumed_queue_item_ids) \
                            ORDER BY n.position LIMIT 3) coming \
                      WHERE coming.playlist_id IS NOT NULL) AS upcoming, \
                s.id AS song_id, COALESCE(s.title, '') AS title, COALESCE(s.artist, '') AS artist, \
                COALESCE({}, '{{}}') AS artists, COALESCE(s.album, '') AS album, \
                NULLIF(s.duration, 0)::bigint * 1000 AS duration_ms \
         FROM station_queue q JOIN stations st ON st.id = q.station_id LEFT JOIN songs s ON s.id = q.song_id \
         LEFT JOIN tts_blocks tb ON tb.queue_item_id = q.id LEFT JOIN jingle_blocks jb ON jb.queue_item_id = q.id \
         LEFT JOIN LATERAL ( \
             SELECT n.id, {} AS playlist_id, n.auto_pick->>'playlist' IS NOT NULL AS is_mixed FROM station_queue n \
             WHERE n.station_id = q.station_id AND n.song_id IS NOT NULL \
               AND (n.id = q.id OR (q.song_id IS NULL \
                    AND (n.id = COALESCE(tb.anchor_item_id, jb.anchor_item_id) \
                         OR n.origin_playlist_id IS NOT DISTINCT FROM q.origin_playlist_id))) \
             ORDER BY n.id IS NOT DISTINCT FROM COALESCE(tb.anchor_item_id, jb.anchor_item_id) DESC, \
                      n.position < q.position DESC, abs(n.position - q.position) LIMIT 1) beside ON true \
         WHERE q.station_id = $1 AND q.id = $2",
        playlist_sql("n"),
        artists_sql("s"),
        playlist_sql("n")
    ))
    .bind(station_id)
    .bind(item_id)
    .fetch_optional(db)
    .await
    .db_error("failed to look up what is on air")?;
    let Some(row) = row else { return Ok(None) };
    let concerned: Vec<Uuid> = row.origin.into_iter().chain(running).collect();
    let playlists: Vec<KeptPlaylist> = if concerned.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(&format!("{KEPT_PLAYLISTS} AND p.id = ANY($1)"))
            .bind(&concerned)
            .fetch_all(db)
            .await
            .db_error("failed to look up the playlist on air")?
    };
    Ok(Some(Item {
        origin: row.origin,
        is_mixed: row.is_mixed,
        upcoming: row.upcoming,
        playlists,
        song: row.is_song.then_some(row.track),
    }))
}

/// How the show of a DJ is kept. `None` when the broadcast is not known.
pub(super) async fn find_live(db: &PgPool, station_id: Uuid, broadcast_id: Uuid) -> Result<Option<Plan>, AppError> {
    // The account may be deleted while its DJ is still heard.
    let row: Option<(String, bool, bool)> = sqlx::query_as(
        "SELECT b.streamer_name, COALESCE(d.record_clean, true), COALESCE(d.tracklist, false) \
         FROM live_broadcasts b LEFT JOIN station_streamers d ON d.id = b.streamer_id WHERE b.id = $1",
    )
    .bind(broadcast_id)
    .fetch_optional(db)
    .await
    .db_error("failed to look up the DJ on air")?;
    let Some((name, is_clean, tracklist)) = row else {
        return Ok(None);
    };
    let settings = load_settings(db, station_id).await?;
    Ok(Some(Plan {
        subject: Subject::Live(broadcast_id),
        name,
        recording: settings.record.then(|| settings.recording_spec()),
        is_clean,
        tracklist,
    }))
}

/// Whether a show that begins on this station now could be recorded.
pub(super) async fn may_record(db: &PgPool, station_id: Uuid) -> Result<bool, AppError> {
    sqlx::query_scalar(&format!(
        "SELECT EXISTS (SELECT 1 FROM station_live_settings WHERE station_id = $1 AND enabled AND record) \
             OR EXISTS ({KEPT_PLAYLISTS} AND p.record)"
    ))
    .bind(station_id)
    .fetch_one(db)
    .await
    .db_error("failed to check what is recorded")
}

pub(super) async fn is_recorded(db: &PgPool, playlist_id: Uuid) -> Result<bool, AppError> {
    sqlx::query_scalar(&format!("SELECT EXISTS ({KEPT_PLAYLISTS} AND p.record AND p.id = $1)"))
        .bind(playlist_id)
        .fetch_one(db)
        .await
        .db_error("failed to check whether a playlist is recorded")
}

/// Makes the show known. The one of a DJ has its row already.
pub(super) async fn begin_show(db: &PgPool, station_id: Uuid, id: Uuid, plan: &Plan, at: DateTime<Utc>) -> Result<(), sqlx::Error> {
    let query = match plan.subject {
        Subject::Live(_) => sqlx::query("UPDATE live_broadcasts SET recording_clean = $2, tracklist = $3 WHERE id = $1")
            .bind(id)
            .bind(plan.is_clean)
            .bind(plan.tracklist),
        // The playlist may have been deleted meanwhile, or be just now: the
        // lock waits for that.
        Subject::Playlist(playlist_id) => sqlx::query(
            "INSERT INTO live_broadcasts (id, recording_clean, tracklist, station_id, kind, playlist_id, streamer_name, started_at) \
             VALUES ($1, $2, $3, $4, 'playlist', (SELECT id FROM playlists WHERE id = $5 FOR KEY SHARE), $6, $7) \
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(id)
        .bind(plan.is_clean)
        .bind(plan.tracklist)
        .bind(station_id)
        .bind(playlist_id)
        .bind(&plan.name)
        .bind(at),
    };
    query.execute(db).await.map(|_| ())
}

/// A moment, and the place in the recording that belongs to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Place {
    pub at: DateTime<Utc>,
    /// `None` without a recording.
    pub offset_ms: Option<i64>,
}

pub(super) async fn insert_track(db: &PgPool, broadcast_id: Uuid, track: &Track, began: Place) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO broadcast_tracks (broadcast_id, song_id, title, artist, artists, album, duration_ms, started_at, offset_ms) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id",
    )
    .bind(broadcast_id)
    .bind(track.song_id)
    .bind(&track.title)
    .bind(&track.artist)
    .bind(&track.artists)
    .bind(&track.album)
    .bind(track.duration_ms)
    .bind(began.at)
    .bind(began.offset_ms)
    .fetch_one(db)
    .await
}

pub(super) async fn end_track(db: &PgPool, id: i64, ended: Place) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE broadcast_tracks SET ended_at = GREATEST(started_at, $2), \
                end_offset_ms = CASE WHEN offset_ms IS NOT NULL THEN $3::bigint END WHERE id = $1",
    )
    .bind(id)
    .bind(ended.at)
    .bind(ended.offset_ms)
    .execute(db)
    .await
    .db_error("failed to end a track")?;
    Ok(())
}

/// What the software of a DJ says it plays, completed from the library when
/// the song is there.
pub(super) async fn describe_line(db: &PgPool, line: &str) -> Track {
    let Some((credit, title)) = split_line(line) else {
        return Track {
            title: line.to_owned(),
            ..Track::default()
        };
    };
    // Logged where it fails. The title is worth keeping without the rest.
    let names = ArtistNames::load(db).await.unwrap_or_default();
    let artists = split_artists(credit, &names);
    let known = find_song(db, credit, &artists, title).await.ok().flatten();
    let (song_id, album, duration_ms) = known.map_or((None, String::new(), None), |(id, album, duration)| (Some(id), album, duration));
    Track {
        song_id,
        title: title.to_owned(),
        artist: credit.to_owned(),
        artists,
        album,
        duration_ms,
    }
}

/// Id, album and length of a song with this title and any of the artists. One
/// with the same credit is preferred.
async fn find_song(db: &PgPool, credit: &str, artists: &[String], title: &str) -> Result<Option<(Uuid, String, Option<i64>)>, AppError> {
    sqlx::query_as(&format!(
        "SELECT s.id, s.album, NULLIF(s.duration, 0)::bigint * 1000 FROM songs s \
         WHERE LOWER(s.title) = LOWER($1) \
           AND (LOWER(s.artist) = LOWER($2) \
                OR EXISTS (SELECT 1 FROM unnest({}) known JOIN unnest($3::text[]) sent ON LOWER(known) = LOWER(sent))) \
         ORDER BY LOWER(s.artist) = LOWER($2) DESC, s.missing_since IS NOT NULL, s.id LIMIT 1",
        artists_sql("s")
    ))
    .bind(title)
    .bind(credit)
    .bind(artists)
    .fetch_optional(db)
    .await
    .db_error("failed to look up the song of a DJ")
}
