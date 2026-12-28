//! Follows what a station plays, piece by piece, and keeps its shows: the file
//! and what was played in it. All decisions go by the times of the pieces, not
//! by the clock, so they are right even when this is far behind.

use std::collections::VecDeque;
use std::future::{pending, Future};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, Local, TimeDelta, Utc};
use sqlx::PgPool;
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{sleep, sleep_until, timeout, Instant};
use uuid::Uuid;

use super::journal::{Entry, Journal, Note};
use super::repository::{self, Item, Place, Plan, Subject, Track};
use super::splice::{frames_of, Splicer};
use crate::broadcast::capture::{Piece, Pieces, Source};
use crate::broadcast::format::EncoderSpec;
use crate::broadcast::SAMPLE_RATE;
use crate::errors::AppError;
use crate::events::StationEvents;
use crate::live::recorder::{check_space, free_bytes, FreeBytes, Recorder};
use crate::live::repository::StoredRecording;
use crate::live::LiveStatus;

/// A longer pause ends the run of a playlist.
const MAX_SILENCE_MINUTES: i64 = 15;
/// An endless playlist must not make an endless file.
const MAX_LENGTH_HOURS: i64 = 24;
/// How long the database may take before the program goes on without an
/// answer. Pieces wait for about 10 s before they are dropped.
const PATIENCE: Duration = Duration::from_secs(5);
/// Between further attempts to find out what is on air, or to store it.
const RETRY: Duration = Duration::from_secs(5);
/// How long an encoder or a disk that is behind may take to catch up.
const MAX_BACKLOG: Duration = Duration::from_secs(10);
/// How often the disk is checked during a recording.
const CHECK_SECONDS: i64 = 30;
/// A disk that hangs must not keep the station from stopping.
const FINISH_TIMEOUT: Duration = Duration::from_secs(10);

/// What the pieces do not tell.
#[derive(Debug)]
pub(crate) struct Notice {
    pub at: DateTime<Utc>,
    pub news: News,
}

#[derive(Debug)]
pub(crate) enum News {
    /// What the DJ on air sends is called so from now on, or since they came
    /// on air. The moment may be still to come, because they are heard later.
    Title { broadcast_id: Uuid, title: String },
    /// Nothing is left of this DJ.
    Over(Uuid),
    /// Somebody changed what is recorded.
    Settings,
    /// Where the recordings go.
    Folder(PathBuf),
}

impl News {
    pub fn title(live: &LiveStatus) -> Self {
        Self::Title {
            broadcast_id: live.broadcast_id,
            title: live.title.clone(),
        }
    }
}

/// Keeps the shows of one station.
pub(crate) struct ShowRecorder {
    notices: mpsc::UnboundedSender<Notice>,
    /// Taken by [`Self::finish`].
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl ShowRecorder {
    /// Keeps track lists only until [`Self::configure`] says where files go.
    /// Ends with the stream of pieces. Must be called within a tokio runtime.
    pub fn new(events: StationEvents, db: PgPool, pieces: Pieces) -> Self {
        Self::follow(events, db, pieces, free_bytes(), RETRY)
    }

    fn follow(events: StationEvents, db: PgPool, program: impl Program, free_bytes: FreeBytes, retry: Duration) -> Self {
        let (notices, receiver) = mpsc::unbounded_channel();
        let worker = Worker {
            events,
            db,
            program,
            free_bytes,
            retry,
            root: None,
            may_record: false,
            source: Source::Nothing,
            quiet: None,
            heard: Source::Nothing,
            began: Place {
                at: DateTime::UNIX_EPOCH,
                offset_ms: None,
            },
            until: DateTime::UNIX_EPOCH,
            lookup: None,
            title: None,
            show: None,
            journals: JoinSet::new(),
        };
        Self {
            notices,
            worker: Mutex::new(Some(tokio::spawn(worker.run(receiver)))),
        }
    }

    /// For whoever knows what the pieces do not tell.
    pub fn notices(&self) -> mpsc::UnboundedSender<Notice> {
        self.notices.clone()
    }

    pub fn configure(&self, recordings_dir: PathBuf) {
        self.notify(News::Folder(recordings_dir));
    }

    /// Reads the settings again. Turning a recording off ends its file, all
    /// others apply to the next show.
    pub fn refresh(&self) {
        self.notify(News::Settings);
    }

    fn notify(&self, news: News) {
        let _ = self.notices.send(Notice { at: Utc::now(), news });
    }

    /// Resolves once everything is stored. The program must have ended.
    pub fn finish(&self) -> impl Future<Output = ()> + Send + 'static {
        let worker = self.worker.lock().unwrap_or_else(|error| error.into_inner()).take();
        async move {
            if let Some(worker) = worker {
                if timeout(FINISH_TIMEOUT, worker).await.is_err() {
                    tracing::warn!("the recording of a show takes long to complete");
                }
            }
        }
    }
}

/// Where the pieces come from.
trait Program: Send + 'static {
    /// `None` once the station is stopped. May be dropped while it waits
    /// without losing a piece.
    fn next_piece(&mut self) -> impl Future<Output = Option<Piece>> + Send;
    fn want_audio(&self, wanted: bool);
}

impl Program for Pieces {
    fn next_piece(&mut self) -> impl Future<Output = Option<Piece>> + Send {
        self.next()
    }

    fn want_audio(&self, wanted: bool) {
        Pieces::want_audio(self, wanted);
    }
}

/// The file of a show.
struct File {
    recorder: Recorder,
    splicer: Splicer,
    root: PathBuf,
    is_clean: bool,
    /// What it contains, with the audio that is still held back.
    frames: u64,
    checked_at: DateTime<Utc>,
}

impl File {
    fn position_ms(&self) -> i64 {
        (self.frames * 1000 / u64::from(SAMPLE_RATE)) as i64
    }

    /// Fails with the reason, unless the recorder knows it.
    async fn write(&mut self, piece: Piece, free_bytes: &FreeBytes) -> Result<(), Option<String>> {
        if piece.at - self.checked_at >= TimeDelta::seconds(CHECK_SECONDS) {
            self.checked_at = piece.at;
            let checked = check_space(free_bytes.clone(), self.root.clone()).await;
            checked.map_err(|problem| Some(problem.detail().to_owned()))?;
        }
        if piece.missed_frames > 0 {
            self.splicer.cut();
        }
        let is_clean = self.is_clean;
        match piece.audio.and_then(|audio| if is_clean { audio.clean } else { Some(audio.full) }) {
            Some(block) => {
                self.frames += frames_of(&block) as u64;
                self.splicer.push(&block);
            }
            None => self.splicer.cut(),
        }
        while let Some(block) = self.splicer.pop() {
            // Meanwhile the pieces wait.
            let deadline = Instant::now() + MAX_BACKLOG;
            while self.recorder.is_behind() {
                if Instant::now() >= deadline {
                    return Err(Some("the disk is too slow for the recording".into()));
                }
                sleep(Duration::from_millis(20)).await;
            }
            if !self.recorder.push(&block) {
                return Err(None);
            }
        }
        Ok(())
    }

    /// With everything in it.
    fn into_recorder(mut self) -> Recorder {
        self.splicer.end();
        while let Some(block) = self.splicer.pop() {
            if !self.recorder.push(&block) {
                break;
            }
        }
        self.recorder
    }
}

struct Show {
    id: Uuid,
    subject: Subject,
    started_at: DateTime<Utc>,
    tracklist: bool,
    /// `None` when it is not recorded, or not any more.
    file: Option<File>,
    /// Of a file that ended before the show.
    length_ms: Option<i64>,
    missed_frames: u64,
    /// The last title of the DJ.
    line: String,
    journal: mpsc::UnboundedSender<Entry>,
}

impl Show {
    fn note(&self, note: Note) {
        let _ = self.journal.send(Entry::Note(note));
    }

    fn playlist(&self) -> Option<Uuid> {
        match self.subject {
            Subject::Playlist(id) => Some(id),
            Subject::Live(_) => None,
        }
    }

    fn position_ms(&self) -> Option<i64> {
        self.file.as_ref().map(File::position_ms)
    }

    /// Whatever track is on air ends. It may have outlived the file.
    fn end_track(&self, at: DateTime<Utc>) {
        if self.tracklist {
            let offset_ms = self.position_ms().or(self.length_ms);
            self.note(Note::TrackOver(Place { at, offset_ms }));
        }
    }

    fn close_file(&mut self, reason: Option<String>) {
        if let Some(file) = self.file.take() {
            self.length_ms = Some(file.position_ms());
            let _ = self.journal.send(Entry::File(file.into_recorder(), reason));
        }
    }
}

struct Quiet {
    since: DateTime<Utc>,
    /// When it is too long for the show to go on. No piece may ever come.
    ends: Instant,
}

/// What the database knows about a source.
enum Found {
    Item(Item),
    Live(Plan),
    Nothing,
}

struct Lookup {
    db: PgPool,
    station_id: Uuid,
    source: Source,
    /// The playlist of the running show.
    running: Option<Uuid>,
}

impl Lookup {
    async fn run(&self) -> Result<Found, AppError> {
        Ok(match self.source {
            Source::Item(id) => {
                let item = repository::find_item(&self.db, self.station_id, id, self.running).await?;
                item.map_or(Found::Nothing, Found::Item)
            }
            Source::Live(id) => {
                let plan = repository::find_live(&self.db, self.station_id, id).await?;
                plan.map_or(Found::Nothing, Found::Live)
            }
            Source::Nothing => Found::Nothing,
        })
    }

    /// Until there is an answer.
    async fn insist(self) -> Found {
        loop {
            sleep(RETRY).await;
            if let Ok(found) = self.run().await {
                return found;
            }
        }
    }
}

/// The answer to a lookup that took too long.
async fn late_answer(lookup: &mut Option<JoinHandle<Found>>) -> Found {
    let answer = match lookup.as_mut() {
        Some(task) => task.await,
        None => pending().await,
    };
    *lookup = None;
    match answer {
        Ok(found) => found,
        Err(_) => pending().await,
    }
}

/// Never without a moment to wait for.
async fn reached(moment: Option<Instant>) {
    match moment {
        Some(moment) if moment > Instant::now() => sleep_until(moment).await,
        Some(_) => {}
        None => pending().await,
    }
}

/// Keeps them in the order in which they matter.
fn queue_notice(waiting: &mut VecDeque<Notice>, notice: Notice) {
    let index = waiting.partition_point(|other| other.at <= notice.at);
    waiting.insert(index, notice);
}

struct Worker<P> {
    events: StationEvents,
    db: PgPool,
    program: P,
    free_bytes: FreeBytes,
    /// Between attempts to store what happened.
    retry: Duration,
    /// Nothing is recorded without it.
    root: Option<PathBuf>,
    /// Whether the next show could be recorded. Audio is wanted from then on,
    /// so that its beginning is not lost.
    may_record: bool,
    source: Source,
    /// Set while nothing is heard.
    quiet: Option<Quiet>,
    /// The last source that was not nothing.
    heard: Source,
    /// Where `heard` began, in the show that was running then.
    began: Place,
    /// Where the last piece ends.
    until: DateTime<Utc>,
    /// Asks what `heard` is, when the database did not answer in time.
    lookup: Option<JoinHandle<Found>>,
    /// The last title of a DJ, and when they sent it. May come before the first
    /// piece of their show.
    title: Option<(Uuid, String, DateTime<Utc>)>,
    show: Option<Show>,
    /// One for every show that is not stored completely.
    journals: JoinSet<()>,
}

impl<P: Program> Worker<P> {
    async fn run(mut self, mut notices: mpsc::UnboundedReceiver<Notice>) {
        let mut waiting = VecDeque::new();
        loop {
            let due = waiting.front().and_then(|notice| self.when_to_hear(notice));
            let silence = self.quiet.as_ref().filter(|_| self.playlist().is_some()).map(|quiet| quiet.ends);
            tokio::select! {
                // A notice may be about something that is still to come, so
                // the pieces go first.
                biased;
                piece = self.program.next_piece() => {
                    let Some(piece) = piece else { break };
                    while let Ok(notice) = notices.try_recv() {
                        queue_notice(&mut waiting, notice);
                    }
                    while waiting.front().is_some_and(|notice| notice.at <= piece.at) {
                        if let Some(notice) = waiting.pop_front() {
                            self.hear(notice).await;
                        }
                    }
                    self.follow(piece).await;
                }
                Some(notice) = notices.recv() => queue_notice(&mut waiting, notice),
                () = reached(due) => {
                    if let Some(notice) = waiting.pop_front() {
                        self.hear(notice).await;
                    }
                }
                found = late_answer(&mut self.lookup) => self.resolve(found, self.until, self.until).await,
                () = reached(silence) => self.end_silent_show(),
            }
        }
        while let Ok(notice) = notices.try_recv() {
            queue_notice(&mut waiting, notice);
        }
        // Without audio there was no piece for a while.
        let stopped = if self.is_recording() {
            self.until
        } else {
            self.until.max(Utc::now())
        };
        for notice in waiting {
            // What was still to come was never heard, and the settings do not
            // matter any more.
            if notice.at <= stopped && matches!(notice.news, News::Title { .. } | News::Over(_)) {
                self.hear(notice).await;
            }
        }
        self.forget_lookup();
        let end = self.quiet.as_ref().map_or(stopped, |quiet| quiet.since);
        self.end_show(end);
        while self.journals.join_next().await.is_some() {}
    }

    /// `None`: with the pieces. The place of a title in a recording is known
    /// once the audio has got that far, which is not the case while it is
    /// buffered.
    fn when_to_hear(&self, notice: &Notice) -> Option<Instant> {
        let now = Instant::now();
        if !matches!(notice.news, News::Title { .. }) || notice.at <= self.until {
            return Some(now);
        }
        if self.is_recording() && self.playlist().is_none() {
            return None;
        }
        Some(now + (notice.at - Utc::now()).to_std().unwrap_or_default())
    }

    async fn hear(&mut self, notice: Notice) {
        let Notice { at, news } = notice;
        match news {
            News::Title { broadcast_id, title } => {
                self.title = Some((broadcast_id, title, at));
                self.note_title();
            }
            News::Over(broadcast_id) => {
                if self.heard == Source::Live(broadcast_id) {
                    self.forget_lookup();
                }
                if self.show.as_ref().is_some_and(|show| show.subject == Subject::Live(broadcast_id)) {
                    self.end_show(self.quiet.as_ref().map_or(at, |quiet| quiet.since));
                }
            }
            News::Settings => self.refresh(at).await,
            News::Folder(root) => {
                self.root = Some(root);
                self.refresh(at).await;
            }
        }
    }

    async fn refresh(&mut self, at: DateTime<Utc>) {
        let may_record = timeout(PATIENCE, repository::may_record(&self.db, self.events.station_id)).await;
        // Listening in vain costs less than the beginning of a show.
        self.may_record = !matches!(may_record, Ok(Ok(false)));
        if let Some(playlist) = self.playlist().filter(|_| self.is_recording()) {
            let is_recorded = timeout(PATIENCE, repository::is_recorded(&self.db, playlist)).await;
            if matches!(is_recorded, Ok(Ok(false))) {
                self.stop_recording(at);
            }
        }
        self.listen();
    }

    /// The track list goes on.
    fn stop_recording(&mut self, at: DateTime<Utc>) {
        if let Some(show) = &mut self.show {
            show.close_file(None);
            if !show.tracklist {
                self.end_show(at);
            }
        }
    }

    fn listen(&self) {
        self.program
            .want_audio(self.root.is_some() && (self.may_record || self.is_recording()));
    }

    fn is_recording(&self) -> bool {
        self.show.as_ref().is_some_and(|show| show.file.is_some())
    }

    /// The playlist of the running show.
    fn playlist(&self) -> Option<Uuid> {
        self.show.as_ref().and_then(Show::playlist)
    }

    async fn follow(&mut self, piece: Piece) {
        if piece.source != self.source {
            self.change(piece.source, piece.at).await;
        }
        let frames = piece.audio.as_ref().map_or(0, |audio| frames_of(&audio.full));
        self.until = piece.at + TimeDelta::microseconds(frames as i64 * 1_000_000 / i64::from(SAMPLE_RATE));
        let Some(show) = &mut self.show else { return };
        show.missed_frames += piece.missed_frames;
        let Some(file) = &mut show.file else { return };
        if let Err(reason) = file.write(piece, &self.free_bytes).await {
            show.close_file(reason);
            self.listen();
        }
    }

    async fn change(&mut self, source: Source, at: DateTime<Utc>) {
        self.source = source;
        if source == Source::Nothing {
            self.quiet = Some(Quiet {
                since: at,
                ends: Instant::now() + Duration::from_secs(MAX_SILENCE_MINUTES as u64 * 60),
            });
            return;
        }
        // Where the source before ended.
        let ended = self.quiet.take().map_or(at, |quiet| quiet.since);
        if at - ended > TimeDelta::minutes(MAX_SILENCE_MINUTES) {
            self.end_silent_show_at(ended);
        }
        if source == self.heard {
            // After a pause.
            return;
        }
        self.heard = source;
        self.forget_lookup();
        if let Some(show) = &self.show {
            show.end_track(ended);
        }
        // Only the run of a playlist may go on, and only with an item.
        if matches!(source, Source::Live(_)) || self.playlist().is_none() {
            self.end_show(ended);
        }
        self.began = Place {
            at,
            offset_ms: self.show.as_ref().and_then(Show::position_ms),
        };
        let lookup = Lookup {
            db: self.db.clone(),
            station_id: self.events.station_id,
            source,
            running: self.playlist(),
        };
        match timeout(PATIENCE, lookup.run()).await {
            Ok(Ok(found)) => self.resolve(found, ended, at).await,
            Ok(Err(_)) | Err(_) => {
                tracing::warn!(station_id = %lookup.station_id, "the database does not tell what is on air; shows go on as they are");
                self.lookup = Some(tokio::spawn(lookup.insist()));
            }
        }
    }

    /// Acts on what `heard` is. A show that does not go on ended at `ended`,
    /// and a new one begins at `at`.
    async fn resolve(&mut self, found: Found, ended: DateTime<Utc>, at: DateTime<Utc>) {
        match found {
            Found::Nothing => {}
            Found::Live(plan) => {
                self.begin_show(plan, at).await;
                self.note_title();
            }
            Found::Item(item) => {
                let mut next = item.origin;
                if let Some(show) = &self.show {
                    let going_on = show.playlist().filter(|playlist| item.continues(*playlist));
                    if going_on.is_none() || at - show.started_at >= TimeDelta::hours(MAX_LENGTH_HOURS) {
                        next = going_on.or(next);
                        self.end_show(ended);
                    }
                }
                if self.show.is_none() {
                    if let Some(plan) = next.and_then(|id| item.playlist(id)).map(|playlist| playlist.plan()) {
                        self.begin_show(plan, at).await;
                    }
                }
                if let Some(song) = item.song {
                    self.note_song(song);
                }
            }
        }
    }

    async fn begin_show(&mut self, plan: Plan, at: DateTime<Utc>) {
        let recording = plan.recording.zip(self.root.clone());
        if recording.is_none() && !plan.tracklist {
            return;
        }
        let id = match plan.subject {
            Subject::Live(id) => id,
            Subject::Playlist(_) => Uuid::new_v4(),
        };
        let (journal, entries) = mpsc::unbounded_channel();
        let mut show = Show {
            id,
            subject: plan.subject,
            started_at: at,
            tracklist: plan.tracklist,
            file: None,
            length_ms: None,
            missed_frames: 0,
            line: String::new(),
            journal,
        };
        if let Some((spec, root)) = recording {
            self.program.want_audio(true);
            match open_file(&self.free_bytes, root, self.events.station_id, &plan, spec, at).await {
                Ok(file) => {
                    show.note(Note::Recording(file.recorder.in_progress()));
                    show.file = Some(file);
                }
                Err(error) => {
                    tracing::error!(broadcast_id = %id, error, "a show is not recorded");
                    show.note(Note::Recording(StoredRecording {
                        path: None,
                        format: spec.format,
                        bytes: 0,
                        error: Some(error),
                        duration_ms: None,
                    }));
                }
            }
        }
        self.show = Some(show);
        self.listen();

        while self.journals.try_join_next().is_some() {}
        let journal = Journal {
            db: self.db.clone(),
            events: self.events.clone(),
            id,
            plan,
            started_at: at,
            retry: self.retry,
        };
        self.journals.spawn(journal.write(entries));
    }

    fn end_show(&mut self, at: DateTime<Utc>) {
        let Some(mut show) = self.show.take() else { return };
        show.end_track(at);
        show.note(Note::Over(at));
        show.close_file(None);
        if show.missed_frames > 0 {
            let missing_ms = show.missed_frames * 1000 / u64::from(SAMPLE_RATE);
            tracing::warn!(broadcast_id = %show.id, missing_ms, "the server is too slow; parts of a show were not recorded");
        }
        self.listen();
    }

    fn end_silent_show(&mut self) {
        if let Some(since) = self.quiet.as_ref().map(|quiet| quiet.since) {
            self.end_silent_show_at(since);
        }
    }

    /// Whatever is heard next begins anew, even the same item.
    fn end_silent_show_at(&mut self, since: DateTime<Utc>) {
        if self.playlist().is_some() {
            self.end_show(since);
            self.heard = Source::Nothing;
        }
    }

    fn note_song(&self, song: Track) {
        let Some(show) = self.show.as_ref().filter(|show| show.tracklist) else {
            return;
        };
        let began = if show.started_at < self.began.at {
            self.began
        } else {
            // The show began with this song.
            Place {
                at: show.started_at,
                offset_ms: show.position_ms(),
            }
        };
        show.note(Note::Track(song, began));
    }

    fn note_title(&mut self) {
        let Some((broadcast_id, title, at)) = &self.title else {
            return;
        };
        let Some(show) = self.show.as_mut().filter(|show| show.tracklist) else {
            return;
        };
        if show.subject != Subject::Live(*broadcast_id) || title.trim().is_empty() || *title == show.line {
            return;
        }
        show.line.clone_from(title);
        let began = Place {
            at: show.started_at.max(*at),
            offset_ms: show.position_ms(),
        };
        show.note(Note::Line(title.clone(), began));
    }

    fn forget_lookup(&mut self) {
        if let Some(lookup) = self.lookup.take() {
            lookup.abort();
        }
    }
}

async fn open_file(
    free_bytes: &FreeBytes,
    root: PathBuf,
    station_id: Uuid,
    plan: &Plan,
    spec: EncoderSpec,
    at: DateTime<Utc>,
) -> Result<File, String> {
    check_space(free_bytes.clone(), root.clone())
        .await
        .map_err(|problem| problem.detail().to_owned())?;
    Ok(File {
        recorder: Recorder::start(&root, station_id, &plan.name, at.with_timezone(&Local), spec).await?,
        splicer: Splicer::default(),
        root,
        is_clean: plan.is_clean,
        frames: 0,
        checked_at: at,
    })
}

#[cfg(test)]
mod tests;
