//! What templates get to see: builds the render context of queue blocks and
//! of chart songs that are not queued yet.
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, Local, NaiveDate};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;

use super::models::TtsTemplate;
use super::template::{self, PlaylistContext, RenderContext, SongContext, StationContext, Usage};
use crate::blocks::models::Placement;
use crate::blocks::plan::{future_anchors, Item, Queue, Rule, Song};
use crate::errors::{AppError, DbResult};
use crate::scheduling::validity::{air_date, valid_on};
use crate::songs::artists::artists_sql;

/// How many following songs `upcoming` lists.
const UPCOMING_SONGS: usize = 10;
/// How many songs `playlist.songs` lists.
const PLAYLIST_SONGS: i64 = 100;

pub(super) struct Template {
    pub row: TtsTemplate,
    pub usage: Usage,
}

/// Place of a song in its playlist: 1-based rank and playlist length.
type Rank = (i64, i64);

/// Everything besides the queue that contexts are made of.
pub(super) struct Sources {
    station: StationContext,
    listeners: Option<i64>,
    pub templates: HashMap<Uuid, Arc<Template>>,
    ranks: HashMap<(Uuid, Uuid), Rank>,
    playlists: HashMap<Uuid, PlaylistContext>,
}

fn song_context(song: &Song, rank: Option<Rank>) -> SongContext {
    SongContext {
        title: song.title.clone(),
        artist: song.artist.clone(),
        artists: song.artists.clone(),
        album: song.album.clone(),
        duration: song.duration,
        file_name: Path::new(&song.file_path)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default(),
        position: rank.map(|(rank, _)| rank),
        countdown: rank.map(|(rank, count)| count - rank + 1),
    }
}

async fn load_station(conn: &mut PgConnection, station_id: Uuid) -> Result<StationContext, AppError> {
    let (name, description) = sqlx::query_as("SELECT name, description FROM stations WHERE id = $1")
        .bind(station_id)
        .fetch_one(conn)
        .await
        .db_error("failed to load station for TTS")?;
    Ok(StationContext { name, description })
}

pub(super) async fn load_templates(conn: &mut PgConnection, ids: &[Uuid]) -> Result<HashMap<Uuid, Arc<Template>>, AppError> {
    let rows: Vec<TtsTemplate> = sqlx::query_as("SELECT * FROM tts_templates WHERE id = ANY($1)")
        .bind(ids)
        .fetch_all(conn)
        .await
        .db_error("failed to load TTS templates")?;
    Ok(rows
        .into_iter()
        .map(|row| {
            // A template that does not parse fails to render and shows why.
            let usage = template::usage(row.kind, &row.content).unwrap_or_default();
            (row.id, Arc::new(Template { row, usage }))
        })
        .collect())
}

#[derive(sqlx::FromRow)]
struct PlaylistRow {
    id: Uuid,
    name: String,
    description: String,
}

#[derive(sqlx::FromRow)]
struct PlaylistSongRow {
    playlist_id: Uuid,
    rank: i64,
    count: i64,
    id: Uuid,
    title: String,
    artist: String,
    artists: Vec<String>,
    album: String,
    duration: i32,
    file_path: String,
    missing: bool,
}

/// The playlists with their first `limit` songs in playlist order. Songs that
/// cannot be played on the date `airs_on` count as missing.
async fn load_playlists(
    conn: &mut PgConnection,
    ids: &[Uuid],
    limit: Option<i64>,
    airs_on: NaiveDate,
) -> Result<HashMap<Uuid, (PlaylistContext, Vec<Song>)>, AppError> {
    let playlists: Vec<PlaylistRow> = sqlx::query_as("SELECT id, name, description FROM playlists WHERE id = ANY($1)")
        .bind(ids)
        .fetch_all(&mut *conn)
        .await
        .db_error("failed to load playlists for TTS")?;
    let mut loaded: HashMap<Uuid, (PlaylistContext, Vec<Song>)> = playlists
        .into_iter()
        .map(|row| {
            let playlist = PlaylistContext {
                name: row.name,
                description: row.description,
                ..PlaylistContext::default()
            };
            (row.id, (playlist, Vec::new()))
        })
        .collect();
    let songs: Vec<PlaylistSongRow> = sqlx::query_as(&format!(
        "SELECT ps.playlist_id, ps.rank, ps.count, s.id, s.title, s.artist, {} AS artists, s.album, s.duration, s.file_path,
                (s.missing_since IS NOT NULL OR NOT {}) AS missing
         FROM (SELECT playlist_id, song_id,
                      ROW_NUMBER() OVER (PARTITION BY playlist_id ORDER BY position, id) AS rank,
                      COUNT(*) OVER (PARTITION BY playlist_id) AS count
               FROM playlist_songs WHERE playlist_id = ANY($1)) ps
         JOIN songs s ON s.id = ps.song_id
         WHERE $2::bigint IS NULL OR ps.rank <= $2
         ORDER BY ps.playlist_id, ps.rank",
        artists_sql("s"),
        valid_on("s", "$3")
    ))
    .bind(ids)
    .bind(limit)
    .bind(airs_on)
    .fetch_all(conn)
    .await
    .db_error("failed to load playlist songs for TTS")?;
    for row in songs {
        let Some((playlist, songs)) = loaded.get_mut(&row.playlist_id) else {
            continue;
        };
        let song = Song {
            id: row.id,
            title: row.title,
            artist: row.artist,
            artists: row.artists,
            album: row.album,
            duration: row.duration,
            file_path: row.file_path,
            missing: row.missing,
        };
        playlist.count = row.count;
        playlist.songs.push(song_context(&song, Some((row.rank, row.count))));
        songs.push(song);
    }
    Ok(loaded)
}

async fn load_ranks(conn: &mut PgConnection, items: &[Item]) -> Result<HashMap<(Uuid, Uuid), Rank>, AppError> {
    let (playlist_ids, song_ids): (HashSet<Uuid>, HashSet<Uuid>) = items
        .iter()
        .filter_map(|item| Some((item.origin_playlist_id?, item.song()?.id)))
        .unzip();
    if playlist_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, Uuid, i64, i64)> = sqlx::query_as(
        "SELECT playlist_id, song_id, rank, count
         FROM (SELECT playlist_id, song_id,
                      ROW_NUMBER() OVER (PARTITION BY playlist_id ORDER BY position, id) AS rank,
                      COUNT(*) OVER (PARTITION BY playlist_id) AS count
               FROM playlist_songs WHERE playlist_id = ANY($1)) ps
         WHERE song_id = ANY($2)",
    )
    .bind(playlist_ids.into_iter().collect::<Vec<_>>())
    .bind(song_ids.into_iter().collect::<Vec<_>>())
    .fetch_all(conn)
    .await
    .db_error("failed to load playlist positions for TTS")?;
    Ok(rows
        .into_iter()
        .map(|(playlist_id, song_id, rank, count)| ((playlist_id, song_id), (rank, count)))
        .collect())
}

impl Sources {
    /// Loads what the templates of the `blocks` (indices into the queue) read.
    pub async fn load(
        conn: &mut PgConnection,
        station_id: Uuid,
        queue: &Queue,
        blocks: &[usize],
        templates: HashMap<Uuid, Arc<Template>>,
        listeners: Option<i64>,
    ) -> Result<Self, AppError> {
        let mut songs_used = false;
        let mut playlist_ids = HashSet::new();
        for item in blocks.iter().map(|&index| &queue.items[index]) {
            let Some(template) = item.speech().and_then(|speech| templates.get(&speech.template_id)) else {
                continue;
            };
            songs_used |= template.usage.prev || template.usage.next || template.usage.upcoming;
            if template.usage.playlist {
                playlist_ids.extend(item.origin_playlist_id);
            }
        }
        let ranks = if songs_used {
            load_ranks(&mut *conn, &queue.items).await?
        } else {
            HashMap::new()
        };
        let playlists = if playlist_ids.is_empty() {
            HashMap::new()
        } else {
            let ids: Vec<Uuid> = playlist_ids.into_iter().collect();
            load_playlists(&mut *conn, &ids, Some(PLAYLIST_SONGS), air_date(Local::now()))
                .await?
                .into_iter()
                .map(|(id, (playlist, _))| (id, playlist))
                .collect()
        };
        Ok(Self {
            station: load_station(conn, station_id).await?,
            listeners,
            templates,
            ranks,
            playlists,
        })
    }

    /// The context of the block at `index`, limited to what `usage` names.
    pub fn block_context(&self, queue: &Queue, index: usize, usage: Usage, plays_at: DateTime<Local>) -> RenderContext {
        let context = |item: &Item| {
            let song = item.song().filter(|song| !song.missing)?;
            let rank = item
                .origin_playlist_id
                .and_then(|playlist_id| self.ranks.get(&(playlist_id, song.id)))
                .copied();
            Some(song_context(song, rank))
        };
        let mut following = queue.items[index + 1..].iter().filter_map(context);
        let upcoming: Vec<SongContext> = if usage.upcoming {
            following.by_ref().take(UPCOMING_SONGS).collect()
        } else {
            Vec::new()
        };
        let next = if usage.upcoming {
            upcoming.first().cloned()
        } else {
            following.next()
        };
        RenderContext {
            prev: queue.items[..index].iter().rev().find_map(context),
            next,
            upcoming,
            station: self.station.clone(),
            playlist: queue.items[index]
                .origin_playlist_id
                .filter(|_| usage.playlist)
                .and_then(|playlist_id| self.playlists.get(&playlist_id))
                .cloned(),
            listeners: self.listeners,
            plays_at,
        }
    }
}

/// Fingerprint of what the text depends on. The clock and the listener count
/// drift all the time, so they are not part of it: a block would never stay
/// ready long enough to play.
pub(super) fn context_key(template: &Template, context: &RenderContext) -> String {
    let Template { row, usage } = template;
    let parts = serde_json::json!([
        row.kind,
        row.content,
        row.language,
        *row.voices,
        context.station,
        usage.prev.then_some(&context.prev),
        usage.next.then_some(&context.next),
        usage.upcoming.then_some(&context.upcoming),
        usage.playlist.then_some(&context.playlist),
    ]);
    hex::encode(Sha256::digest(parts.to_string()))
}

/// The texts a rule will need for the songs of its chart that follow
/// `last_queued` and are not in the queue yet, with their estimated air time.
/// `starts_at` is when the queued songs end, `None` while nothing plays.
pub(super) async fn chart_texts(
    conn: &mut PgConnection,
    station_id: Uuid,
    rule: &Rule,
    template: &Template,
    playlist_id: Uuid,
    last_queued: Uuid,
    starts_at: Option<DateTime<Local>>,
) -> Result<Vec<(String, DateTime<Local>)>, AppError> {
    let station = load_station(&mut *conn, station_id).await?;
    let airs_on = air_date(starts_at.unwrap_or_else(Local::now));
    let Some((mut playlist, songs)) = load_playlists(conn, &[playlist_id], None, airs_on).await?.remove(&playlist_id) else {
        return Ok(Vec::new());
    };
    let (contexts, songs): (Vec<SongContext>, Vec<&Song>) =
        playlist.songs.iter().cloned().zip(&songs).filter(|(_, song)| !song.missing).unzip();
    playlist.songs.truncate(PLAYLIST_SONGS as usize);
    let Some(last) = songs.iter().position(|song| song.id == last_queued) else {
        return Ok(Vec::new());
    };

    let first = last + 1;
    let mut plays_at = Vec::with_capacity(songs.len() - first);
    let mut at = starts_at.unwrap_or_else(Local::now);
    for song in &songs[first..] {
        plays_at.push(at);
        at += chrono::TimeDelta::seconds(song.duration.into());
    }

    let mut context = RenderContext {
        prev: None,
        next: None,
        upcoming: Vec::new(),
        station,
        playlist: Some(playlist),
        listeners: None,
        plays_at: at,
    };
    let mut texts = Vec::new();
    for anchor in future_anchors(rule, &songs, first, starts_at) {
        let next = match rule.settings.placement {
            Placement::Before => anchor,
            Placement::After => anchor + 1,
        };
        context.prev = contexts.get(next - 1).cloned();
        context.next = contexts.get(next).cloned();
        // The neighbour outside the chart is unknown until it is queued.
        if template.usage.next && context.next.is_none() {
            continue;
        }
        context.plays_at = plays_at[anchor - first];
        match template::render(&template.row.content, &context, &template.row.language) {
            Ok(text) => texts.push((text, context.plays_at)),
            Err(error) => {
                tracing::warn!(rule_id = %rule.id, %error, "TTS template cannot be rendered ahead");
                break;
            }
        }
    }
    Ok(texts)
}
