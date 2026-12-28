//! Fills the queue: AutoDJ and the slots of the schedule.

use std::collections::HashMap;
use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use chrono::{DateTime, Local, NaiveDate, TimeDelta, Utc};
use rand::rngs::StdRng;
use rand::SeedableRng;
use sqlx::types::Json;
use sqlx::PgConnection;
use uuid::Uuid;

use super::chart::{self, ChartRun, ChartSong};
use super::picks::{self, AutoPick, Undo};
use super::rotation;
use super::selection::{draw, key_columns, Airings, Breach, Candidate, Rules, SongKeys, SongRow};
use super::slots::ActiveSlot;
use crate::blocks::queue::CLOCK_BLOCKS;
use crate::errors::{AppError, DbResult};
use crate::jingles;
use crate::playlists::models::PlaylistMode;
use crate::scheduling::models::{AutoDjMode, ClockItem, ClockSource, Rotation, SourceType, StationAutoFill};
use crate::scheduling::repository;
use crate::scheduling::validity::{air_date, valid_on, Validity};

/// `run_key` of the station's own AutoDJ.
const AUTO_FILL_RUN: &str = "auto_fill";

pub(crate) async fn lock_station_queue(connection: &mut PgConnection, station_id: Uuid) -> Result<(), AppError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(station_id.to_string())
        .execute(connection)
        .await
        .db_error("failed to lock AutoDJ queue")?;
    Ok(())
}

pub(crate) async fn count_upcoming(connection: &mut PgConnection, station_id: Uuid) -> Result<i64, AppError> {
    sqlx::query_scalar(
        "SELECT COUNT(*)
         FROM station_queue sq
         JOIN stations st ON st.id = sq.station_id
         WHERE sq.station_id = $1
           AND sq.song_id IS NOT NULL
           AND sq.id <> ALL(st.consumed_queue_item_ids)
           AND (
               (st.current_queue_item_id IS NULL AND sq.position > st.current_song_index)
               OR (st.current_queue_item_id IS NOT NULL AND sq.id IS DISTINCT FROM st.current_queue_item_id)
           )",
    )
    .bind(station_id)
    .fetch_one(connection)
    .await
    .db_error("failed to count upcoming songs")
}

async fn fill_demand(connection: &mut PgConnection, station_id: Uuid, target: i64) -> Result<i64, AppError> {
    let upcoming = count_upcoming(&mut *connection, station_id).await?;
    if upcoming >= target {
        return Ok(0);
    }

    // Without an unconsumed current row, the first inserted song becomes
    // current and does not count toward the requested upcoming window.
    // Blocks only matter here while one of them is current.
    let queue_empty: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS (
             SELECT 1 FROM station_queue sq
             JOIN stations st ON st.id = sq.station_id
             WHERE sq.station_id = $1
               AND (sq.song_id IS NOT NULL OR sq.id = st.current_queue_item_id)
               AND sq.id <> ALL(st.consumed_queue_item_ids)
         )",
    )
    .bind(station_id)
    .fetch_one(&mut *connection)
    .await
    .db_error("failed to check whether the queue is empty")?;

    let needed = target - upcoming + i64::from(queue_empty);
    tracing::debug!(station_id = %station_id, target, upcoming, queue_empty, needed, "AutoDJ fill demand");
    Ok(needed)
}

/// Must run before a song of `playlist_id` (`None`: a song outside any playlist
/// run) is appended. Marks the end of the run the queue ends with when the new
/// song does not continue it; charts mark their own last song. Songs of a
/// rotation play in between and end nothing. Returns whether the newest other
/// song comes from `playlist_id`.
async fn close_previous_run(connection: &mut PgConnection, station_id: Uuid, playlist_id: Option<Uuid>) -> Result<bool, AppError> {
    let newest = sqlx::query_as::<_, (Uuid, Option<Uuid>, bool)>(
        "SELECT sq.id, sq.origin_playlist_id, COALESCE(p.mode = 'standard' AND NOT sq.playlist_last, false)
         FROM station_queue sq
         LEFT JOIN playlists p ON p.id = sq.origin_playlist_id
         WHERE sq.station_id = $1 AND sq.song_id IS NOT NULL AND COALESCE(sq.auto_pick->>'rotation', 'false') = 'false'
         ORDER BY sq.position DESC
         LIMIT 1",
    )
    .bind(station_id)
    .fetch_optional(&mut *connection)
    .await
    .db_error("failed to find newest queued song")?;

    let Some((item_id, origin_playlist_id, open)) = newest else {
        return Ok(false);
    };
    if origin_playlist_id == playlist_id {
        return Ok(true);
    }
    if open {
        sqlx::query("UPDATE station_queue SET playlist_last = true WHERE id = $1")
            .bind(item_id)
            .execute(connection)
            .await
            .db_error("failed to mark the end of a playlist run")?;
    }
    Ok(false)
}

/// The station's AutoDJ window, with the legacy default of five.
fn station_songs_ahead(config: Option<&StationAutoFill>) -> i32 {
    config.map_or(5, |config| config.songs_ahead)
}

/// Songs without an order of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Source {
    Playlist(Uuid),
    StationLibrary,
    GlobalLibrary,
}

impl Source {
    fn playlist_id(self) -> Option<Uuid> {
        match self {
            Self::Playlist(id) => Some(id),
            Self::StationLibrary | Self::GlobalLibrary => None,
        }
    }
}

/// The key progress is stored under.
impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Playlist(id) => write!(f, "playlist:{id}"),
            Self::StationLibrary => f.write_str("station_library"),
            Self::GlobalLibrary => f.write_str("global_library"),
        }
    }
}

#[derive(Clone, Copy)]
enum ProgramSource {
    Songs(Source),
    /// A playlist in its own order.
    InOrder(Uuid),
    Weighted,
    Clock(Uuid),
}

/// What the queue is topped up with.
#[derive(Clone, Copy)]
struct Program<'a> {
    source: ProgramSource,
    mode: AutoDjMode,
    /// The scheduled playlist the songs are queued as a run of, or the one of
    /// a rotation; `None` for the station's own AutoDJ.
    origin_playlist_id: Option<Uuid>,
    /// Its songs play between others, without a start or an end.
    is_rotation: bool,
    /// False for a playlist that a slot plays as it is.
    is_auto_dj: bool,
    artist_gap: usize,
    run: ChartRun<'a>,
}

/// A song that was chosen but not queued yet, and what choosing it changes.
struct Choice {
    song: Candidate,
    /// The playlist it was chosen from.
    playlist_id: Option<Uuid>,
    breach: Breach,
    progress: Progress,
}

enum Progress {
    None,
    Shuffle { source: Source, cycle: i32 },
    Sequence { source: Source, mode: AutoDjMode, index: i32 },
    Chart(ChartSong),
}

/// One row to append to the queue.
struct NewSong {
    song: Candidate,
    origin_playlist_id: Option<Uuid>,
    /// See [`AutoPick::playlist`].
    playlist_id: Option<Uuid>,
    is_auto_dj: bool,
    is_rotation: bool,
    /// Edges of the run. `None`: decided by the queue.
    edges: Option<(bool, bool)>,
    undo: Vec<Undo>,
}

struct ClockProgress {
    run_key: String,
    item_position: i32,
    taken: i32,
}

/// One top-up of a station's queue. Everything the choice depends on is read
/// once and kept up to date here, so that a song costs no queries per
/// candidate. Expects `lock_station_queue`.
pub(super) struct Fill<'a> {
    station_id: Uuid,
    slot: Option<&'a ActiveSlot>,
    config: Option<StationAutoFill>,
    now: DateTime<Local>,
    /// The slot begins now: it gets at least one song, however long the queue
    /// is, and the first one is its own.
    takes_over: bool,
    /// The item the runtime plays, which the stored cursor may not know yet.
    on_air: Option<Uuid>,
    /// Songs added so far.
    added: Vec<Uuid>,
    /// The slot's own program gave some of them, not the AutoDJ behind it.
    by_slot: bool,
    timeline: Option<Timeline>,
    /// Made by the airings of `timeline`, see [`Airings::candidate`].
    songs: HashMap<(Source, bool, NaiveDate), Arc<Vec<Candidate>>>,
    cycles: HashMap<Source, HashMap<Uuid, i32>>,
    rng: StdRng,
}

pub(super) struct Filled {
    pub song_ids: Vec<Uuid>,
    /// False when the slot had nothing to play and AutoDJ stood in for it.
    pub by_slot: bool,
}

struct Timeline {
    airings: Airings,
    /// When the next appended song will start.
    airs_at: DateTime<Utc>,
    whole_history: bool,
    rotations: Vec<Rotation>,
    /// Rows that will air outside the dates of their song.
    out_of_date: Vec<Uuid>,
    /// What the first song of a slot is put in front of, until it is chosen.
    waiting: Vec<(Option<Candidate>, TimeDelta)>,
}

#[derive(sqlx::FromRow)]
struct QueuedSong {
    id: Uuid,
    song_id: Option<Uuid>,
    #[sqlx(flatten)]
    validity: Validity,
    #[sqlx(flatten)]
    keys: SongKeys,
    seconds: i32,
    is_current: bool,
    is_played: bool,
    /// Placed by the clock: a slot begins behind it.
    is_due: bool,
}

#[derive(sqlx::FromRow)]
struct AiredSong {
    song_id: Option<Uuid>,
    #[sqlx(flatten)]
    keys: SongKeys,
    started_at: DateTime<Utc>,
    on_air: bool,
}

impl<'a> Fill<'a> {
    pub async fn new(
        connection: &mut PgConnection,
        station_id: Uuid,
        slot: Option<&'a ActiveSlot>,
        now: DateTime<Local>,
        takes_over: bool,
        on_air: Option<Uuid>,
    ) -> Result<Self, AppError> {
        let rng = match slot.filter(|_| takes_over) {
            // A slot is rehearsed before it begins: the start has to choose
            // the same songs, or the wrong ones were announced.
            Some(slot) => {
                let mut hasher = DefaultHasher::new();
                slot.run_key.hash(&mut hasher);
                StdRng::seed_from_u64(hasher.finish())
            }
            None => rand::make_rng(),
        };
        Ok(Self {
            station_id,
            slot,
            config: repository::find_auto_fill_config(connection, station_id).await?,
            now,
            takes_over,
            on_air,
            added: Vec::new(),
            by_slot: false,
            timeline: None,
            songs: HashMap::new(),
            cycles: HashMap::new(),
            rng,
        })
    }

    /// Removes songs chosen automatically that will be outside their dates when
    /// they air, and what was chosen after the first of them: the choices are
    /// taken back in order. Returns whether there were any.
    pub async fn drop_out_of_date(&mut self, connection: &mut PgConnection) -> Result<bool, AppError> {
        let on_air = self.on_air;
        if !picks::has_dated(&mut *connection, self.station_id, on_air).await? {
            return Ok(false);
        }
        let timeline = self.load_timeline(&mut *connection).await?;
        let dropped = picks::drop_from_first_of(connection, self.station_id, on_air, &timeline.out_of_date).await?;
        if !dropped {
            self.timeline = Some(timeline);
        }
        Ok(dropped)
    }

    /// Tops the queue up for the slot, or else from the station's AutoDJ.
    pub async fn run(mut self, connection: &mut PgConnection) -> Result<Filled, AppError> {
        match self.slot {
            Some(slot) => self.fill_slot(connection, slot).await?,
            None => {
                self.fill_from_auto_dj(connection, None).await?;
            }
        }
        Ok(Filled {
            song_ids: self.added,
            by_slot: self.by_slot,
        })
    }

    async fn fill_slot(&mut self, connection: &mut PgConnection, slot: &ActiveSlot) -> Result<(), AppError> {
        let settings = &slot.program;
        let playlist_mode: Option<PlaylistMode> = match (settings.source_type, settings.playlist_id) {
            (SourceType::Playlist, Some(playlist_id)) => playlist_mode(&mut *connection, playlist_id).await?,
            _ => None,
        };
        let as_it_is = playlist_mode == Some(PlaylistMode::Standard) && settings.auto_dj_mode.is_none();
        let source = match (settings.source_type, settings.playlist_id, settings.clock_id) {
            (SourceType::Playlist, Some(playlist_id), _) if as_it_is || playlist_mode == Some(PlaylistMode::Chart) => {
                Some(ProgramSource::InOrder(playlist_id))
            }
            (SourceType::Playlist, Some(playlist_id), _) => Some(ProgramSource::Songs(Source::Playlist(playlist_id))),
            (SourceType::StationLibrary, ..) => Some(ProgramSource::Songs(Source::StationLibrary)),
            (SourceType::GlobalLibrary, ..) => Some(ProgramSource::Songs(Source::GlobalLibrary)),
            (SourceType::WeightedPlaylists, ..) => Some(ProgramSource::Weighted),
            (SourceType::Clock, _, Some(clock_id)) => Some(ProgramSource::Clock(clock_id)),
            // The playlist or the clock was deleted.
            (SourceType::Playlist | SourceType::Clock, ..) => None,
        };
        // The slot's own setting wins over the station's.
        let songs_ahead = match (settings.auto_dj_songs_ahead, settings.auto_dj_mode) {
            (Some(songs_ahead), _) => songs_ahead,
            (None, None) => station_songs_ahead(self.config.as_ref()),
            (None, Some(_)) => 5,
        };
        // A chart plays once per occurrence, then AutoDJ takes the rest of the
        // slot. Any other playlist starts over.
        let once = source.map(|source| Program {
            source,
            mode: settings.auto_dj_mode.unwrap_or_default(),
            origin_playlist_id: settings.playlist_id.filter(|_| settings.source_type == SourceType::Playlist),
            is_rotation: false,
            is_auto_dj: !as_it_is,
            artist_gap: artist_gap(
                settings.auto_dj_avoid_repeat.unwrap_or(false),
                settings.auto_dj_min_gap.unwrap_or(3),
            ),
            run: ChartRun {
                key: &slot.run_key,
                slot_key: None,
                looping: as_it_is || settings.source_type == SourceType::Clock,
            },
        });
        if let Some(program) = once {
            let filled = self.top_up(&mut *connection, program, songs_ahead).await?;
            self.by_slot = !self.added.is_empty();
            if filled {
                return Ok(());
            }
        }
        let added = self.added.len();
        self.fill_from_auto_dj(&mut *connection, Some((slot, songs_ahead))).await?;
        if let Some(program) = once.filter(|_| self.added.len() == added) {
            // AutoDJ has nothing to play: repeating the chart beats silence.
            let again = Program {
                run: ChartRun {
                    looping: true,
                    ..program.run
                },
                ..program
            };
            self.top_up(connection, again, songs_ahead).await?;
        }
        Ok(())
    }

    /// Fills from the station's AutoDJ configuration. `slot` is set when AutoDJ
    /// takes over the rest of a schedule slot, with the slot's window.
    async fn fill_from_auto_dj(&mut self, connection: &mut PgConnection, slot: Option<(&ActiveSlot, i32)>) -> Result<(), AppError> {
        let station_id = self.station_id;
        let Some(config) = self.config.clone() else {
            tracing::warn!(station_id = %station_id, "AutoDJ: no config row found");
            return Ok(());
        };
        if !config.enabled {
            tracing::warn!(station_id = %station_id, "AutoDJ: disabled");
            return Ok(());
        }
        let source = match (config.source_type, config.source_playlist_id, config.clock_id) {
            (SourceType::Playlist, Some(playlist_id), _) => {
                if playlist_mode(&mut *connection, playlist_id).await? == Some(PlaylistMode::Chart) {
                    ProgramSource::InOrder(playlist_id)
                } else {
                    ProgramSource::Songs(Source::Playlist(playlist_id))
                }
            }
            (SourceType::StationLibrary, ..) => ProgramSource::Songs(Source::StationLibrary),
            (SourceType::GlobalLibrary, ..) => ProgramSource::Songs(Source::GlobalLibrary),
            (SourceType::WeightedPlaylists, ..) => ProgramSource::Weighted,
            (SourceType::Clock, _, Some(clock_id)) => ProgramSource::Clock(clock_id),
            (SourceType::Playlist | SourceType::Clock, ..) => {
                tracing::warn!(station_id = %station_id, "AutoDJ: the source was deleted");
                return Ok(());
            }
        };
        let program = Program {
            source,
            mode: config.mode,
            origin_playlist_id: None,
            is_rotation: false,
            is_auto_dj: true,
            artist_gap: artist_gap(config.avoid_artist_repeat, config.min_song_gap),
            run: ChartRun {
                key: AUTO_FILL_RUN,
                slot_key: slot.map(|(slot, _)| slot.run_key.as_str()),
                looping: true,
            },
        };
        let songs_ahead = slot.map_or(config.songs_ahead, |(_, songs_ahead)| songs_ahead);
        let mut filled = self.top_up(&mut *connection, program, songs_ahead).await?;
        if !filled && matches!(source, ProgramSource::Clock(_)) {
            // There is no other AutoDJ to fall back to.
            let library = Program {
                source: ProgramSource::Songs(Source::StationLibrary),
                ..program
            };
            filled = self.top_up(connection, library, songs_ahead).await?;
        }
        if !filled {
            tracing::warn!(station_id = %station_id, source_type = %config.source_type, "AutoDJ: no playable songs in the source");
        }
        Ok(())
    }

    /// Tops the queue up to `songs_ahead`. Returns false when it stopped short
    /// because the program has no more songs.
    async fn top_up(&mut self, connection: &mut PgConnection, program: Program<'_>, songs_ahead: i32) -> Result<bool, AppError> {
        let demand = fill_demand(&mut *connection, self.station_id, i64::from(songs_ahead)).await?;
        let at_least = i64::from(self.takes_over && self.added.is_empty());
        for _ in 0..demand.max(at_least) {
            if self.timeline.is_none() {
                self.timeline = Some(self.load_timeline(&mut *connection).await?);
            }
            if !self.add_song(&mut *connection, program).await? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn timeline(&mut self) -> &mut Timeline {
        self.timeline.as_mut().expect("loaded before the first song")
    }

    /// The date the next song has to be valid on.
    fn airs_on(&self) -> NaiveDate {
        if self.takes_over && self.added.is_empty() {
            // It will be moved in front of what was queued by hand.
            return air_date(self.now);
        }
        let timeline = self.timeline.as_ref().expect("loaded before the first song");
        air_date(timeline.airs_at)
    }

    fn rules(&self, artist_gap: usize) -> Rules {
        let minutes = |minutes: fn(&StationAutoFill) -> i32| {
            let minutes = self.config.as_ref().map_or(0, minutes);
            TimeDelta::minutes(minutes.into())
        };
        Rules {
            song: minutes(|config| config.song_separation_minutes),
            artist: minutes(|config| config.artist_separation_minutes),
            album: minutes(|config| config.album_separation_minutes),
            artist_gap,
        }
    }

    /// Reads what was on air as far back as a rule reaches, and what is queued.
    async fn load_timeline(&self, connection: &mut PgConnection) -> Result<Timeline, AppError> {
        let now = self.now.with_timezone(&Utc);
        let rules = self.rules(0);
        let since = now - rules.song.max(rules.artist).max(rules.album);
        let aired: Vec<AiredSong> = sqlx::query_as(&format!(
            "SELECT h.song_id, {}, h.started_at, h.ended_at IS NULL AS on_air
             FROM play_history h
             WHERE h.station_id = $1 AND h.kind = 'song'
               AND h.started_at >= LEAST($2, (SELECT MAX(started_at) FROM play_history WHERE station_id = $1 AND kind = 'song'))
             ORDER BY h.started_at",
            key_columns("h")
        ))
        .bind(self.station_id)
        .bind(since)
        .fetch_all(&mut *connection)
        .await
        .db_error("failed to load the play history")?;
        let queue: Vec<QueuedSong> = sqlx::query_as(&format!(
            "SELECT sq.id, sq.song_id, s.valid_from, s.valid_until, {},
                    CASE COALESCE(b.mode, jb.mode, 'insert')
                        WHEN 'overlay' THEN 0
                        -- As long as the next item waits for it.
                        WHEN 'bridge' THEN CEIL(GREATEST(COALESCE(c.duration_ms, j.duration_ms, 0) - COALESCE(b.lead_in_ms, jb.lead_in_ms)
                                                         - COALESCE(b.lead_out_ms, jb.lead_out_ms), 0) / 1000.0)::int
                        ELSE COALESCE(s.duration, CEIL(COALESCE(c.duration_ms, j.duration_ms) / 1000.0)::int, 0) END AS seconds,
                    sq.id IS NOT DISTINCT FROM st.current_queue_item_id AS is_current,
                    (sq.id = ANY(st.consumed_queue_item_ids)
                     OR (st.current_queue_cursor_format = 0 AND sq.position < st.current_song_index)) AS is_played,
                    sq.id IN ({CLOCK_BLOCKS}) AS is_due
             FROM station_queue sq
             JOIN stations st ON st.id = sq.station_id
             LEFT JOIN songs s ON s.id = sq.song_id
             LEFT JOIN tts_blocks b ON b.queue_item_id = sq.id
             LEFT JOIN tts_clips c ON c.id = b.clip_id
             LEFT JOIN jingle_blocks jb ON jb.queue_item_id = sq.id
             LEFT JOIN station_jingles j ON j.id = jb.jingle_id
             WHERE sq.station_id = $1
             ORDER BY sq.position",
            key_columns("s")
        ))
        .bind(self.station_id)
        .fetch_all(&mut *connection)
        .await
        .db_error("failed to load the queue")?;

        let mut airings = Airings::default();
        for song in &aired {
            let keys = &song.keys;
            airings.record(song.song_id, keys.song_key(), keys.artists(), keys.album_key, song.started_at);
        }
        if let Some(last) = aired.last().and_then(|song| song.song_id) {
            airings.exclude(last);
        }
        let mut airs_at = now;
        let mut out_of_date = Vec::new();
        let mut waiting = Vec::new();
        for row in &queue {
            let song = row.song_id.map(|id| airings.candidate(id, &row.keys, row.seconds));
            if row.is_played {
                if let Some(song) = &song {
                    airings.played(song);
                }
                continue;
            }
            if self.takes_over && !row.is_current && !row.is_due && self.on_air != Some(row.id) {
                waiting.push((song, TimeDelta::seconds(row.seconds.into())));
                continue;
            }
            // The history may not know yet that the current song began.
            let began = aired
                .last()
                .filter(|last| row.is_current && last.on_air && last.song_id == row.song_id)
                .map(|last| last.started_at);
            let starts_at = began.unwrap_or(airs_at);
            if let Some(song) = &song {
                airings.queue(song, starts_at);
            }
            if !row.is_current && !row.validity.includes(air_date(starts_at)) {
                out_of_date.push(row.id);
            }
            airs_at = (starts_at + TimeDelta::seconds(row.seconds.into())).max(now);
        }
        let mut after = TimeDelta::zero();
        for (song, length) in &waiting {
            if let Some(song) = song {
                airings.wait(song, after, &rules, airs_at + after);
            }
            after += *length;
        }
        Ok(Timeline {
            airings,
            airs_at,
            whole_history: false,
            rotations: repository::list_rotations(connection, self.station_id).await?,
            out_of_date,
            waiting,
        })
    }

    /// Queues the next song of the program, or the one of a rotation that is
    /// due before it. Returns false when the program has none.
    async fn add_song(&mut self, connection: &mut PgConnection, program: Program<'_>) -> Result<bool, AppError> {
        let fixed = matches!(program.source, ProgramSource::InOrder(_));
        let opens_slot = self.takes_over && self.added.is_empty();
        if !fixed && !opens_slot && self.add_rotation_song(&mut *connection, program).await? {
            return Ok(true);
        }
        let (choice, clock) = match program.source {
            ProgramSource::Songs(source) => (self.choose(&mut *connection, source, program.mode, program.artist_gap).await?, None),
            ProgramSource::InOrder(playlist_id) => (self.choose_in_order(&mut *connection, playlist_id, program).await?, None),
            ProgramSource::Weighted => (self.choose_weighted(&mut *connection, program).await?, None),
            ProgramSource::Clock(clock_id) => match self.choose_by_clock(&mut *connection, clock_id, program).await? {
                Some((choice, undo)) => (Some(choice), Some(undo)),
                None => (None, None),
            },
        };
        let Some(choice) = choice else {
            return Ok(false);
        };
        let mut undo: Vec<Undo> = clock.into_iter().collect();
        if !fixed && !self.timeline().rotations.is_empty() {
            undo.push(self.count_for_rotations(&mut *connection).await?);
        }
        self.queue_choice(connection, choice, program, undo).await?;
        Ok(true)
    }

    /// Several that are due come one after another, by position.
    async fn add_rotation_song(&mut self, connection: &mut PgConnection, program: Program<'_>) -> Result<bool, AppError> {
        let timeline = self.timeline();
        let airs_at = timeline.airs_at;
        let due: Vec<usize> = (0..timeline.rotations.len())
            .filter(|index| rotation::is_due(&timeline.rotations[*index], airs_at.with_timezone(&Local)))
            .collect();
        for index in due {
            let Rotation {
                id,
                playlist_id,
                mode,
                songs_counter,
                last_fired_at,
                ..
            } = self.timeline().rotations[index];
            let program = program.for_rotation(playlist_id);
            let choice = if playlist_mode(&mut *connection, playlist_id).await? == Some(PlaylistMode::Chart) {
                self.choose_in_order(&mut *connection, playlist_id, program).await?
            } else {
                self.choose(&mut *connection, Source::Playlist(playlist_id), mode, program.artist_gap)
                    .await?
            };
            let Some(choice) = choice else { continue };
            sqlx::query("UPDATE station_rotations SET songs_counter = 0, last_fired_at = $2 WHERE id = $1")
                .bind(id)
                .bind(airs_at)
                .execute(&mut *connection)
                .await
                .db_error("failed to save rotation progress")?;
            let fired = &mut self.timeline().rotations[index];
            fired.songs_counter = 0;
            fired.last_fired_at = Some(airs_at);
            let undo = Undo::Rotation {
                id,
                songs_counter,
                last_fired_at,
            };
            self.queue_choice(connection, choice, program, vec![undo]).await?;
            return Ok(true);
        }
        Ok(false)
    }

    async fn count_for_rotations(&mut self, connection: &mut PgConnection) -> Result<Undo, AppError> {
        sqlx::query("UPDATE station_rotations SET songs_counter = songs_counter + 1 WHERE station_id = $1")
            .bind(self.station_id)
            .execute(connection)
            .await
            .db_error("failed to count a song for rotations")?;
        for rotation in &mut self.timeline().rotations {
            rotation.songs_counter += 1;
        }
        Ok(Undo::RotationsCounted)
    }

    /// The next song of `source`. `None` when it has no playable song.
    async fn choose(
        &mut self,
        connection: &mut PgConnection,
        source: Source,
        mode: AutoDjMode,
        artist_gap: usize,
    ) -> Result<Option<Choice>, AppError> {
        let songs = self.songs(&mut *connection, source, mode).await?;
        if mode == AutoDjMode::Oldest && !self.timeline().whole_history {
            self.load_whole_history(&mut *connection).await?;
        }
        let rules = self.rules(artist_gap);
        match mode {
            AutoDjMode::Random | AutoDjMode::Oldest => Ok(self.select(&*songs, mode, &rules).map(|(breach, song)| Choice {
                song,
                playlist_id: source.playlist_id(),
                breach,
                progress: Progress::None,
            })),
            AutoDjMode::Shuffle => {
                self.load_cycles(connection, source).await?;
                let cycles = &self.cycles[&source];
                let running = cycles.values().copied().max().unwrap_or(1);
                let to_come: Vec<Candidate> = songs
                    .iter()
                    .filter(|song| cycles.get(&song.id) != Some(&running))
                    .copied()
                    .collect();
                let (pool, cycle) = if to_come.is_empty() {
                    (&*songs, running + 1)
                } else {
                    (&to_come, running)
                };
                Ok(self.select(pool, mode, &rules).map(|(breach, song)| Choice {
                    song,
                    playlist_id: source.playlist_id(),
                    breach,
                    progress: Progress::Shuffle { source, cycle },
                }))
            }
            AutoDjMode::Sequential | AutoDjMode::Reverse => {
                let last = load_sequence(connection, self.station_id, source, mode).await?;
                let order = sequence_from(songs.iter().map(|song| song.id), last, mode == AutoDjMode::Reverse);
                let chosen = self.select(order.iter().map(|index| &songs[*index]), mode, &rules);
                Ok(chosen.map(|(breach, song)| {
                    let index = songs.iter().position(|other| other.id == song.id).unwrap_or_default();
                    Choice {
                        song,
                        playlist_id: source.playlist_id(),
                        breach,
                        progress: Progress::Sequence {
                            source,
                            mode,
                            index: index as i32,
                        },
                    }
                }))
            }
        }
    }

    fn select<'s>(
        &mut self,
        pool: impl IntoIterator<Item = &'s Candidate>,
        mode: AutoDjMode,
        rules: &Rules,
    ) -> Option<(Breach, Candidate)> {
        let timeline = self.timeline.as_ref().expect("loaded before the first song");
        timeline.airings.select(pool, mode, rules, timeline.airs_at, &mut self.rng)
    }

    async fn choose_in_order(
        &mut self,
        connection: &mut PgConnection,
        playlist_id: Uuid,
        program: Program<'_>,
    ) -> Result<Option<Choice>, AppError> {
        let airs_on = self.airs_on();
        let rules = self.rules(program.artist_gap);
        let station_id = self.station_id;
        let timeline = self.timeline();
        let next = chart::next_song(connection, station_id, playlist_id, program.run, airs_on, &mut timeline.airings).await?;
        Ok(next.map(|next| Choice {
            song: next.song,
            playlist_id: Some(playlist_id),
            breach: timeline.airings.check(&next.song, &rules, timeline.airs_at),
            progress: Progress::Chart(next),
        }))
    }

    /// Lets every playlist propose a song and draws by weight among those that
    /// break the least important rule.
    async fn choose_weighted(&mut self, connection: &mut PgConnection, program: Program<'_>) -> Result<Option<Choice>, AppError> {
        let weighted = sqlx::query_as::<_, (Uuid, i32, PlaylistMode)>(
            "SELECT safp.playlist_id, safp.weight, p.mode
             FROM station_auto_fill_playlists safp
             JOIN playlists p ON p.id = safp.playlist_id
             WHERE safp.station_id = $1 AND safp.weight > 0",
        )
        .bind(self.station_id)
        .fetch_all(&mut *connection)
        .await
        .db_error("failed to load weighted playlists")?;

        let mut proposals = Vec::with_capacity(weighted.len());
        for (playlist_id, weight, mode) in weighted {
            let choice = if mode == PlaylistMode::Chart {
                self.choose_in_order(&mut *connection, playlist_id, program).await?
            } else {
                self.choose(&mut *connection, Source::Playlist(playlist_id), program.mode, program.artist_gap)
                    .await?
            };
            proposals.extend(choice.map(|choice| (weight, choice.breach, choice)));
        }
        Ok(draw(proposals, &mut self.rng))
    }

    /// The next song of the clock; the jingles that come before it are queued
    /// right away. `None` when no item of the clock has a playable song, in
    /// which case nothing was queued.
    async fn choose_by_clock(
        &mut self,
        connection: &mut PgConnection,
        clock_id: Uuid,
        program: Program<'_>,
    ) -> Result<Option<(Choice, Undo)>, AppError> {
        let items = repository::find_clock_items(&mut *connection, &[clock_id]).await?;
        if items.is_empty() {
            return Ok(None);
        }
        let stored = load_clock_progress(&mut *connection, self.station_id, clock_id).await?;
        let (mut position, mut taken) = stored
            .as_ref()
            .filter(|progress| progress.run_key == program.run.key)
            .map_or((0, 0), |progress| (progress.item_position as usize, progress.taken));
        // The clock may have become shorter.
        if position >= items.len() {
            (position, taken) = (0, 0);
        }

        // A round visits every item in full, wherever it begins.
        let mut moves = 0;
        let mut jingle_sets = Vec::new();
        let choice = loop {
            if moves > items.len() {
                return Ok(None);
            }
            let item = &items[position];
            if taken < item.count {
                match self.choose_clock_item(&mut *connection, item, program).await? {
                    ClockChoice::Song(choice) => {
                        taken += 1;
                        break *choice;
                    }
                    ClockChoice::Jingle(set_id) => {
                        taken += 1;
                        jingle_sets.push(set_id);
                        continue;
                    }
                    ClockChoice::Nothing => {}
                }
            }
            position = (position + 1) % items.len();
            taken = 0;
            moves += 1;
        };

        let airs_on = self.airs_on();
        for set_id in jingle_sets {
            // An empty set is passed over.
            if jingles::append_to_queue(&mut *connection, self.station_id, set_id, airs_on).await? {
                self.mark_newest_row(&mut *connection).await?;
            }
        }
        sqlx::query(
            "INSERT INTO station_clock_progress (station_id, clock_id, run_key, item_position, taken)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (station_id, clock_id)
             DO UPDATE SET run_key = $3, item_position = $4, taken = $5, updated_at = NOW()",
        )
        .bind(self.station_id)
        .bind(clock_id)
        .bind(program.run.key)
        .bind(position as i32)
        .bind(taken)
        .execute(connection)
        .await
        .db_error("failed to save clock progress")?;
        let undo = Undo::Clock {
            clock_id,
            last: stored.map(|progress| (progress.run_key, progress.item_position, progress.taken)),
        };
        Ok(Some((choice, undo)))
    }

    async fn choose_clock_item(
        &mut self,
        connection: &mut PgConnection,
        item: &ClockItem,
        program: Program<'_>,
    ) -> Result<ClockChoice, AppError> {
        let source = match (item.source_type, item.playlist_id, item.jingle_set_id) {
            (ClockSource::JingleSet, _, Some(set_id)) => return Ok(ClockChoice::Jingle(set_id)),
            (ClockSource::Playlist, Some(playlist_id), _) => Source::Playlist(playlist_id),
            (ClockSource::GlobalLibrary, ..) => Source::GlobalLibrary,
            // The table lets only this one be without an id.
            _ => Source::StationLibrary,
        };
        let choice = match source {
            Source::Playlist(playlist_id) if playlist_mode(&mut *connection, playlist_id).await? == Some(PlaylistMode::Chart) => {
                self.choose_in_order(connection, playlist_id, program).await?
            }
            _ => self.choose(connection, source, item.mode, program.artist_gap).await?,
        };
        Ok(choice.map_or(ClockChoice::Nothing, |choice| ClockChoice::Song(Box::new(choice))))
    }

    /// Marks the row a jingle was just queued as, so that it goes when its slot
    /// is replaced.
    async fn mark_newest_row(&self, connection: &mut PgConnection) -> Result<(), AppError> {
        sqlx::query(
            "UPDATE station_queue SET auto_pick = $2
             WHERE id = (SELECT id FROM station_queue WHERE station_id = $1 ORDER BY position DESC LIMIT 1)",
        )
        .bind(self.station_id)
        .bind(self.auto_pick(false, None, Vec::new()))
        .execute(connection)
        .await
        .db_error("failed to mark a jingle of a clock")?;
        Ok(())
    }

    fn auto_pick(&self, rotation: bool, playlist: Option<Uuid>, undo: Vec<Undo>) -> Json<AutoPick> {
        Json(AutoPick {
            run: self.slot.map(|slot| slot.run_key.clone()),
            rotation,
            playlist,
            undo,
        })
    }

    /// Saves the progress of the choice and appends its song.
    async fn queue_choice(
        &mut self,
        connection: &mut PgConnection,
        choice: Choice,
        program: Program<'_>,
        mut undo: Vec<Undo>,
    ) -> Result<(), AppError> {
        let mut new = NewSong {
            song: choice.song,
            origin_playlist_id: program.origin_playlist_id,
            playlist_id: choice.playlist_id.filter(|_| program.origin_playlist_id.is_none()),
            is_auto_dj: program.is_auto_dj,
            is_rotation: program.is_rotation,
            edges: None,
            undo: Vec::new(),
        };
        match choice.progress {
            Progress::None => {}
            Progress::Shuffle { source, cycle } => {
                undo.push(self.save_cycle(&mut *connection, source, choice.song.id, cycle).await?);
            }
            Progress::Sequence { source, mode, index } => {
                undo.push(save_sequence(&mut *connection, self.station_id, source, mode, choice.song.id, index).await?);
            }
            Progress::Chart(chart) => {
                new.origin_playlist_id = Some(chart.playlist_id);
                new.edges = Some((chart.first, chart.last));
                undo.push(chart::advance(&mut *connection, self.station_id, chart, program.run).await?);
            }
        }
        new.undo = undo;
        self.append(connection, new).await
    }

    async fn append(&mut self, connection: &mut PgConnection, new: NewSong) -> Result<(), AppError> {
        let (first, last) = if new.is_rotation {
            (false, false)
        } else {
            let continues = close_previous_run(&mut *connection, self.station_id, new.origin_playlist_id).await?;
            new.edges.unwrap_or((new.origin_playlist_id.is_some() && !continues, false))
        };
        sqlx::query(
            "INSERT INTO station_queue (station_id, song_id, position, origin_playlist_id, is_auto_dj, playlist_first, playlist_last, auto_pick)
             SELECT $1, $2, COALESCE(MAX(position), -1) + 1, $3, $4, $5, $6, $7 FROM station_queue WHERE station_id = $1",
        )
        .bind(self.station_id)
        .bind(new.song.id)
        .bind(new.origin_playlist_id)
        .bind(new.is_auto_dj)
        .bind(first)
        .bind(last)
        .bind(self.auto_pick(new.is_rotation, new.playlist_id, new.undo))
        .execute(connection)
        .await
        .db_error("failed to queue song")?;
        let timeline = self.timeline();
        timeline.airings.queue(&new.song, timeline.airs_at);
        timeline.airs_at += TimeDelta::seconds(new.song.seconds.into());
        timeline.airings.stop_waiting();
        for (song, length) in std::mem::take(&mut timeline.waiting) {
            if let Some(song) = &song {
                timeline.airings.queue(song, timeline.airs_at);
            }
            timeline.airs_at += length;
        }
        self.added.push(new.song.id);
        Ok(())
    }

    /// The songs of the source that can be played on the date the next song
    /// airs, in its order for the modes that follow one.
    async fn songs(&mut self, connection: &mut PgConnection, source: Source, mode: AutoDjMode) -> Result<Arc<Vec<Candidate>>, AppError> {
        let ordered = matches!(mode, AutoDjMode::Sequential | AutoDjMode::Reverse);
        let airs_on = self.airs_on();
        if let Some(songs) = self.songs.get(&(source, ordered, airs_on)) {
            return Ok(songs.clone());
        }
        // As the panel lists them.
        let (from, order) = match source {
            Source::Playlist(_) => (
                "playlist_songs ps JOIN songs s ON s.id = ps.song_id WHERE ps.playlist_id = $1 AND",
                "ps.position, s.id",
            ),
            Source::StationLibrary => (
                "station_songs ss JOIN songs s ON s.id = ss.song_id WHERE ss.station_id = $1 AND",
                "ss.position, s.title, s.id",
            ),
            Source::GlobalLibrary => ("songs s WHERE $1::uuid IS NOT NULL AND", "s.artist, s.album, s.title, s.id"),
        };
        let order = if ordered { format!("ORDER BY {order}") } else { String::new() };
        let rows: Vec<SongRow> = sqlx::query_as(&format!(
            "SELECT s.id, {}, s.duration AS seconds FROM {from} s.missing_since IS NULL AND {} {order}",
            key_columns("s"),
            valid_on("s", "$2")
        ))
        .bind(match source {
            Source::Playlist(playlist_id) => playlist_id,
            Source::StationLibrary | Source::GlobalLibrary => self.station_id,
        })
        .bind(airs_on)
        .fetch_all(connection)
        .await
        .db_error("failed to load the songs of a source")?;
        let airings = &mut self.timeline().airings;
        let songs = rows.iter().map(|song| airings.candidate(song.id, &song.keys, song.seconds));
        let songs: Arc<Vec<Candidate>> = Arc::new(songs.collect());
        self.songs.insert((source, ordered, airs_on), songs.clone());
        Ok(songs)
    }

    async fn load_whole_history(&mut self, connection: &mut PgConnection) -> Result<(), AppError> {
        let aired: Vec<AiredSong> = sqlx::query_as(&format!(
            "SELECT s.id AS song_id, {}, h.started_at, false AS on_air
             FROM (SELECT song_id, MAX(started_at) AS started_at FROM play_history
                   WHERE station_id = $1 AND song_id IS NOT NULL GROUP BY song_id) h
             JOIN songs s ON s.id = h.song_id",
            key_columns("s")
        ))
        .bind(self.station_id)
        .fetch_all(connection)
        .await
        .db_error("failed to load the play history")?;
        let timeline = self.timeline();
        for song in aired {
            timeline
                .airings
                .record(song.song_id, song.keys.song_key(), None, None, song.started_at);
        }
        timeline.whole_history = true;
        Ok(())
    }

    async fn load_cycles(&mut self, connection: &mut PgConnection, source: Source) -> Result<(), AppError> {
        if self.cycles.contains_key(&source) {
            return Ok(());
        }
        let cycles: Vec<(Uuid, i32)> =
            sqlx::query_as("SELECT song_id, cycle FROM station_shuffle_played WHERE station_id = $1 AND source_key = $2")
                .bind(self.station_id)
                .bind(source.to_string())
                .fetch_all(connection)
                .await
                .db_error("failed to load shuffle progress")?;
        self.cycles.insert(source, cycles.into_iter().collect());
        Ok(())
    }

    async fn save_cycle(&mut self, connection: &mut PgConnection, source: Source, song_id: Uuid, cycle: i32) -> Result<Undo, AppError> {
        sqlx::query(
            "INSERT INTO station_shuffle_played (station_id, source_key, song_id, cycle) VALUES ($1, $2, $3, $4)
             ON CONFLICT (station_id, source_key, song_id) DO UPDATE SET cycle = $4",
        )
        .bind(self.station_id)
        .bind(source.to_string())
        .bind(song_id)
        .bind(cycle)
        .execute(connection)
        .await
        .db_error("failed to save shuffle progress")?;
        Ok(Undo::Shuffle {
            source: source.to_string(),
            song_id,
            cycle: self.cycles.entry(source).or_default().insert(song_id, cycle),
        })
    }
}

enum ClockChoice {
    Song(Box<Choice>),
    Jingle(Uuid),
    Nothing,
}

impl Program<'_> {
    /// For the songs of a rotation: a chart among them keeps its place across
    /// slots.
    fn for_rotation(self, playlist_id: Uuid) -> Self {
        Program {
            origin_playlist_id: Some(playlist_id),
            is_rotation: true,
            is_auto_dj: true,
            run: ChartRun {
                key: AUTO_FILL_RUN,
                slot_key: self.run.slot_key,
                looping: true,
            },
            ..self
        }
    }
}

fn artist_gap(avoid_repeat: bool, min_gap: i32) -> usize {
    if avoid_repeat {
        usize::try_from(min_gap).unwrap_or(0)
    } else {
        0
    }
}

async fn playlist_mode(connection: &mut PgConnection, playlist_id: Uuid) -> Result<Option<PlaylistMode>, AppError> {
    sqlx::query_scalar("SELECT mode FROM playlists WHERE id = $1")
        .bind(playlist_id)
        .fetch_optional(connection)
        .await
        .db_error("failed to load playlist mode")
}

/// The indices of `songs` in the order they are due, from the one after `last`
/// (a song and its former index) once around.
pub(super) fn sequence_from(mut songs: impl ExactSizeIterator<Item = Uuid>, last: Option<(Uuid, i32)>, reverse: bool) -> Vec<usize> {
    let count = songs.len();
    // The songs behind a removed one moved up to its index.
    let start = last.map_or(0, |(song_id, index)| {
        songs
            .position(|song| song == song_id)
            .map_or(index as usize, |index| if reverse { index } else { index + 1 })
            .min(count)
    });
    if reverse {
        (0..start).rev().chain((start..count).rev()).collect()
    } else {
        (start..count).chain(0..start).collect()
    }
}

async fn load_sequence(
    connection: &mut PgConnection,
    station_id: Uuid,
    source: Source,
    mode: AutoDjMode,
) -> Result<Option<(Uuid, i32)>, AppError> {
    sqlx::query_as("SELECT last_song_id, last_index FROM station_sequence_progress WHERE station_id = $1 AND source_key = $2 AND mode = $3")
        .bind(station_id)
        .bind(source.to_string())
        .bind(mode)
        .fetch_optional(connection)
        .await
        .db_error("failed to load the place in a source")
}

async fn save_sequence(
    connection: &mut PgConnection,
    station_id: Uuid,
    source: Source,
    mode: AutoDjMode,
    song_id: Uuid,
    index: i32,
) -> Result<Undo, AppError> {
    let last = load_sequence(&mut *connection, station_id, source, mode).await?;
    sqlx::query(
        "INSERT INTO station_sequence_progress (station_id, source_key, mode, last_song_id, last_index) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (station_id, source_key, mode) DO UPDATE SET last_song_id = $4, last_index = $5",
    )
    .bind(station_id)
    .bind(source.to_string())
    .bind(mode)
    .bind(song_id)
    .bind(index)
    .execute(connection)
    .await
    .db_error("failed to save the place in a source")?;
    Ok(Undo::Sequence {
        source: source.to_string(),
        mode,
        last,
    })
}

async fn load_clock_progress(connection: &mut PgConnection, station_id: Uuid, clock_id: Uuid) -> Result<Option<ClockProgress>, AppError> {
    let progress: Option<(String, i32, i32)> =
        sqlx::query_as("SELECT run_key, item_position, taken FROM station_clock_progress WHERE station_id = $1 AND clock_id = $2")
            .bind(station_id)
            .bind(clock_id)
            .fetch_optional(connection)
            .await
            .db_error("failed to load clock progress")?;
    Ok(progress.map(|(run_key, item_position, taken)| ClockProgress {
        run_key,
        item_position,
        taken,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_in_a_source_survives_changes_of_the_source() {
        let next = |ids: &[u128], last: Option<(u128, i32)>, reverse| {
            let songs = ids.iter().map(|id| Uuid::from_u128(*id));
            let order = sequence_from(songs, last.map(|(id, index)| (Uuid::from_u128(id), index)), reverse);
            assert_eq!(order.len(), ids.len());
            ids[order[0]]
        };
        let all = [1, 2, 3, 4];
        assert_eq!((next(&all, None, false), next(&all, None, true)), (1, 4));
        assert_eq!((next(&all, Some((2, 1)), false), next(&all, Some((2, 1)), true)), (3, 1));
        assert_eq!((next(&all, Some((4, 3)), false), next(&all, Some((1, 0)), true)), (1, 4));
        // Song 2 was removed, or moved to the end.
        assert_eq!(
            (next(&[1, 3, 4], Some((2, 1)), false), next(&[1, 3, 4], Some((2, 1)), true)),
            (3, 1)
        );
        assert_eq!(
            (next(&[1, 3, 4, 2], Some((2, 1)), false), next(&[1, 3, 4, 2], Some((2, 1)), true)),
            (1, 4)
        );
        // The last song was removed.
        assert_eq!(
            (next(&[1, 2, 3], Some((4, 3)), false), next(&[2, 3, 4], Some((1, 0)), true)),
            (1, 4)
        );
    }
}
