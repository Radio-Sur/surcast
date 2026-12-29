//! Renders the program block by block at real-time pace and hands it to the
//! outputs.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::Utc;
use gstreamer as gst;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use super::capture::{Parts, Tap};
use super::clip::{self, ClipSource};
use super::deck::DeckClip;
use super::emergency::{Demand, EmergencyTrack};
use super::mastering::{self, Prepared};
use super::mixer::{LiveTransition, MixerEvent, PcmSource, ProgramMixer};
use super::overlay::{Cue, Overlay};
use super::{pcm_block, PcmBlock, BLOCK_FRAMES, BLOCK_SAMPLES, SAMPLE_RATE};
use crate::live::LiveStatus;

const BLOCK_DURATION: Duration = Duration::from_nanos(BLOCK_FRAMES as u64 * 1_000_000_000 / SAMPLE_RATE as u64);
/// A longer interruption is skipped instead of caught up with.
const MAX_LAG: Duration = Duration::from_secs(1);

/// A DJ who passed authentication.
#[derive(Clone, Debug)]
pub(crate) struct LiveSession {
    /// The `live_broadcasts` row of this connection.
    pub broadcast_id: Uuid,
    pub streamer_id: Uuid,
    pub streamer_name: String,
    pub transition: LiveTransition,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LiveRefused {
    /// Another DJ is on air.
    Busy,
    /// The station is shutting down.
    Stopped,
    /// This DJ was disconnected from the panel a moment ago.
    Dismissed,
}

/// The DJ's end of the program. Dropping it means the DJ left: what is still
/// buffered is played, then AutoDJ returns.
pub(crate) struct LiveInput {
    shared: Arc<Shared>,
    broadcast_id: Uuid,
    /// Closes when the DJ must go.
    kicked: watch::Receiver<()>,
}

impl LiveInput {
    /// Adds decoded program samples as they arrive. Never blocks.
    pub fn push(&self, samples: &[i16]) {
        let mut control = self.shared.lock();
        if control.is_connected(self.broadcast_id) {
            control.mixer.push(samples);
        }
    }

    /// Resolves when the DJ must be disconnected: kicked from the panel, or
    /// the station stopped.
    pub async fn closed(&self) {
        let mut kicked = self.kicked.clone();
        while kicked.changed().await.is_ok() {}
    }
}

impl Drop for LiveInput {
    fn drop(&mut self) {
        let mut control = self.shared.lock();
        if control.is_connected(self.broadcast_id) {
            control.disconnect();
        }
    }
}

/// What the station has to act on, in the order it was heard.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum EngineEvent {
    /// The DJ is heard. Answer with [`ProgramEngine::playout_held`].
    OnAir(LiveStatus),
    /// The DJ on air left; the next song may be prepared.
    PlayoutNeeded,
    /// Sent for DJs who are not heard yet, too. `ahead` is how long it takes
    /// until the audio is heard that comes with it.
    Title {
        broadcast_id: Uuid,
        title: String,
        ahead: Duration,
    },
    /// Nothing is left of this DJ. Sent for DJs who were never heard, too.
    Over(Uuid),
    /// This clip will be heard, very soon or after the one that is heard now.
    OverlayTaken(Uuid),
    /// This clip is heard over the program.
    OverlayBegun(Uuid),
    /// This clip is over, was cut off, or did not get its turn in time.
    OverlayOver(Uuid),
    /// The jingle with this title, started by hand, is heard over everything.
    DeckBegun(String),
    /// It is over. Always follows `DeckBegun`.
    DeckOver,
    /// This song is heard because the playout delivers nothing.
    EmergencyBegun(Arc<EmergencyTrack>),
    /// The playout is heard again, or a DJ, or nothing because of a pause.
    /// Follows the last `EmergencyBegun`.
    EmergencyOver,
    /// The last event.
    Stopped,
}

/// A DJ of whom something is still to be heard.
struct Dj {
    session: LiveSession,
    title: String,
    /// `None` once they left or were kicked.
    connection: Option<watch::Sender<()>>,
}

/// Held by the audio thread while it renders a block, so every other holder
/// must be quick.
struct Control {
    mixer: ProgramMixer,
    /// In the order they are heard. Only the last one can be connected.
    djs: Vec<Dj>,
    /// Of the jingle started last, until it is heard.
    deck_title: String,
    /// Goes to whoever picks the songs for an emergency.
    demands: Option<mpsc::UnboundedSender<Demand>>,
    stopped: bool,
    /// What was left of the DJ on air then, for the recording.
    unheard: Option<(Uuid, VecDeque<i16>)>,
    events: mpsc::UnboundedSender<EngineEvent>,
}

impl Control {
    fn is_connected(&self, broadcast_id: Uuid) -> bool {
        self.djs
            .last()
            .is_some_and(|dj| dj.connection.is_some() && dj.session.broadcast_id == broadcast_id)
    }

    fn disconnect(&mut self) {
        if let Some(dj) = self.djs.last_mut() {
            dj.connection = None;
            self.mixer.leave();
        }
    }

    fn send(&self, event: EngineEvent) {
        let _ = self.events.send(event);
    }

    fn demand(&self, demand: Demand) {
        if let Some(demands) = &self.demands {
            let _ = demands.send(demand);
        }
    }

    fn report(&mut self, event: MixerEvent) {
        match event {
            MixerEvent::OnAir(id) => {
                let position = self.djs.iter().position(|dj| dj.session.broadcast_id == id);
                self.djs.drain(..position.expect("the mixer only knows DJs from this list"));
                let Dj { session, title, .. } = &self.djs[0];
                self.send(EngineEvent::OnAir(LiveStatus {
                    broadcast_id: id,
                    streamer_id: session.streamer_id,
                    streamer_name: session.streamer_name.clone(),
                    title: title.clone(),
                    started_at: Utc::now(),
                }));
            }
            MixerEvent::PlayoutNeeded => self.send(EngineEvent::PlayoutNeeded),
            MixerEvent::Over(id) => {
                self.djs.retain(|dj| dj.session.broadcast_id != id);
                self.send(EngineEvent::Over(id));
            }
            MixerEvent::OverlayTaken(id) => self.send(EngineEvent::OverlayTaken(id)),
            MixerEvent::OverlayBegun(id) => self.send(EngineEvent::OverlayBegun(id)),
            MixerEvent::OverlayOver(id) => self.send(EngineEvent::OverlayOver(id)),
            MixerEvent::DeckBegun => {
                let title = std::mem::take(&mut self.deck_title);
                self.send(EngineEvent::DeckBegun(title));
            }
            MixerEvent::DeckOver => self.send(EngineEvent::DeckOver),
            MixerEvent::EmergencyNeeded => self.demand(Demand::Song),
            MixerEvent::EmergencyUnplayable => self.demand(Demand::Replacement),
            MixerEvent::EmergencyBegun => {
                if let Some(track) = self.mixer.emergency.track() {
                    self.send(EngineEvent::EmergencyBegun(track));
                }
            }
            MixerEvent::EmergencyOver => self.send(EngineEvent::EmergencyOver),
        }
    }
}

struct Shared(Mutex<Control>);

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Control> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }
}

/// Mixes the playout and the DJ on a thread of its own until it is stopped.
pub(crate) struct ProgramEngine {
    shared: Arc<Shared>,
}

impl ProgramEngine {
    /// `process` may change every block before `output` receives it, but not
    /// what goes to `capture`. None of them may block.
    pub fn start(
        playout: Box<dyn PcmSource>,
        capture: Tap,
        process: impl FnMut(&mut [i16; BLOCK_SAMPLES]) + Send + 'static,
        output: impl FnMut(&PcmBlock) + Send + 'static,
    ) -> Result<(Self, mpsc::UnboundedReceiver<EngineEvent>), String> {
        gst::init().map_err(|error| error.to_string())?;
        let (events, receiver) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared(Mutex::new(Control {
            mixer: ProgramMixer::new(),
            djs: Vec::new(),
            deck_title: String::new(),
            demands: None,
            stopped: false,
            unheard: None,
            events,
        })));
        std::thread::Builder::new()
            .name("program".into())
            .spawn({
                let shared = shared.clone();
                move || run(&shared, playout, capture, process, output)
            })
            .map_err(|error| error.to_string())?;
        Ok((Self { shared }, receiver))
    }

    pub fn connect(&self, session: LiveSession) -> Result<LiveInput, LiveRefused> {
        let mut control = self.shared.lock();
        if control.stopped {
            return Err(LiveRefused::Stopped);
        }
        if control.djs.last().is_some_and(|dj| dj.connection.is_some()) {
            return Err(LiveRefused::Busy);
        }
        let (connection, kicked) = watch::channel(());
        let broadcast_id = session.broadcast_id;
        control.mixer.connect(broadcast_id, session.transition);
        control.djs.push(Dj {
            session,
            title: String::new(),
            connection: Some(connection),
        });
        Ok(LiveInput {
            shared: self.shared.clone(),
            broadcast_id,
            kicked,
        })
    }

    /// The DJ whose software is connected, heard or not.
    pub fn connected_streamer(&self) -> Option<Uuid> {
        let control = self.shared.lock();
        let dj = control.djs.last().filter(|dj| dj.connection.is_some())?;
        Some(dj.session.streamer_id)
    }

    /// Ignored unless something of this broadcast is still to be heard.
    pub fn set_title(&self, broadcast_id: Uuid, title: String) {
        let mut control = self.shared.lock();
        let Some(dj) = control.djs.iter_mut().find(|dj| dj.session.broadcast_id == broadcast_id) else {
            return;
        };
        if dj.title != title {
            dj.title.clone_from(&title);
            let ahead = control.mixer.until_heard(broadcast_id);
            control.send(EngineEvent::Title {
                broadcast_id,
                title,
                ahead,
            });
        }
    }

    /// Disconnects the DJ; what is buffered is still played. `false` when
    /// there is no DJ.
    pub fn kick(&self) -> bool {
        let mut control = self.shared.lock();
        control.disconnect();
        !control.djs.is_empty()
    }

    /// The playout dropped the song that the DJ interrupted. Until then it
    /// is not read, or a DJ who leaves at once would bring that song back.
    pub fn playout_held(&self) {
        self.shared.lock().mixer.playout_held();
    }

    /// Lays a clip over the program when it is due, with the program turned
    /// down to `duck` (linear). Its file is decoded from now on. `keep` says
    /// whether it is part of a clean recording.
    pub fn add_overlay(&self, id: Uuid, source: ClipSource, cue: Cue, duck: f32, keep: bool) {
        match clip::decode(source) {
            Ok(clip) => {
                let mut control = self.shared.lock();
                if !control.stopped {
                    control.mixer.add_overlay(Overlay { id, cue, duck, keep, clip });
                }
            }
            Err(error) => {
                tracing::error!(%id, %error, "cannot start to decode a clip");
                self.shared.lock().send(EngineEvent::OverlayOver(id));
            }
        }
    }

    /// Takes back a clip. One that is heard goes on, and so does one that will
    /// be for certain.
    pub fn remove_overlay(&self, id: Uuid) {
        let removed = self.shared.lock().mixer.remove_overlay(id);
        // Not under the lock.
        drop(removed);
    }

    /// Plays a clip at once over whatever is on air, a DJ included, with
    /// everything else turned down to `duck` (linear). Replaces the one
    /// started before. `keep` says whether it is part of a clean recording.
    pub fn play_on_deck(&self, title: String, source: ClipSource, duck: f32, keep: bool) -> std::io::Result<()> {
        let clip = clip::decode(source)?;
        let mut control = self.shared.lock();
        if control.stopped {
            return Ok(());
        }
        control.deck_title = title;
        let replaced = control.mixer.deck.play(DeckClip { duck, keep, clip });
        // Not under the lock.
        drop(control);
        drop(replaced);
        Ok(())
    }

    /// Fades out what was started with [`Self::play_on_deck`], if anything.
    pub fn stop_deck(&self) {
        let stopped = self.shared.lock().mixer.deck.stop();
        // Not under the lock.
        drop(stopped);
    }

    /// Where to ask for songs that stand in for the playout. Answer every
    /// demand with [`Self::supply_emergency`].
    pub fn attach_emergency(&self, demands: mpsc::UnboundedSender<Demand>) {
        let mut control = self.shared.lock();
        if !control.stopped {
            control.demands = Some(demands);
        }
    }

    /// After how much silence songs stand in for the playout. `None`: never.
    pub fn configure_emergency(&self, after: Option<Duration>) {
        self.shared.lock().mixer.emergency.configure(after);
    }

    /// Turns master_me on or off, or changes its settings, while it plays. See
    /// [`Prepared::new`].
    pub fn configure_mastering(&self, values: Option<Vec<f32>>) {
        let prepared = Prepared::new(values);
        let unused = self.shared.lock().mixer.mastering.configure(prepared);
        // Not under the lock.
        drop(unused);
    }

    pub fn mastering_status(&self) -> mastering::Status {
        self.shared.lock().mixer.mastering.status()
    }

    /// Whether the silence of the playout is wanted.
    pub fn set_paused(&self, is_paused: bool) {
        self.shared.lock().mixer.emergency.set_paused(is_paused);
    }

    /// Decodes the song that was asked for from now on.
    pub fn supply_emergency(&self, track: Arc<EmergencyTrack>, source: ClipSource) -> std::io::Result<()> {
        let clip = clip::decode(source)?;
        let unwanted = self.shared.lock().mixer.emergency.supply(track, clip);
        // Not under the lock.
        drop(unwanted);
        Ok(())
    }

    /// Ends the program at once and disconnects the DJ. A recording still gets
    /// what they sent.
    pub fn stop(&self) {
        let mut control = self.shared.lock();
        if control.stopped {
            return;
        }
        control.stopped = true;
        control.djs.clear();
        control.demands = None;
        control.unheard = control.mixer.take_unheard();
        let mixer = std::mem::replace(&mut control.mixer, ProgramMixer::new());
        control.send(EngineEvent::Stopped);
        // Not under the lock.
        drop(control);
        drop(mixer);
    }
}

fn run(
    shared: &Shared,
    mut playout: Box<dyn PcmSource>,
    mut capture: Tap,
    mut process: impl FnMut(&mut [i16; BLOCK_SAMPLES]),
    mut output: impl FnMut(&PcmBlock),
) {
    let mut schedule = Schedule { due: Instant::now() };
    let mut samples = [0; BLOCK_SAMPLES];
    let mut parts = Parts::new();
    let mut events = Vec::new();
    loop {
        let at = Utc::now();
        parts.begin(capture.wants_audio());
        {
            let mut control = shared.lock();
            if control.stopped {
                let unheard = control.unheard.take();
                drop(control);
                if let Some((dj, samples)) = unheard {
                    capture.finish(dj, samples, at);
                }
                return;
            }
            control.mixer.render(&mut *playout, &mut samples, &mut parts, &mut events);
            for event in events.drain(..) {
                control.report(event);
            }
        }
        capture.push(&parts, at);
        process(&mut samples);
        output(&pcm_block(&samples));
        std::thread::sleep(schedule.next(Instant::now()));
    }
}

/// When the blocks are due. Counting from the start instead of from the
/// previous block keeps delays from adding up.
struct Schedule {
    due: Instant,
}

impl Schedule {
    /// How long to wait for the next block.
    fn next(&mut self, now: Instant) -> Duration {
        self.due += BLOCK_DURATION;
        if now.saturating_duration_since(self.due) > MAX_LAG {
            self.due = now;
        }
        self.due.saturating_duration_since(now)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::mpsc as blocks;

    use super::*;
    use crate::broadcast::capture::{self, Source};
    use crate::broadcast::mixer::Silence;
    use crate::broadcast::CHANNELS;
    use crate::streamer::testsupport::write_wav;

    const SONG: i16 = 1_000;

    struct Song;

    impl PcmSource for Song {
        fn read(&mut self, out: &mut [i16]) -> usize {
            out.fill(SONG);
            out.len()
        }
    }

    fn start() -> (ProgramEngine, mpsc::UnboundedReceiver<EngineEvent>, blocks::Receiver<PcmBlock>) {
        let (sender, output) = blocks::channel();
        let (engine, events) = ProgramEngine::start(
            Box::new(Song),
            capture::channel().0,
            |_| {},
            move |block| {
                let _ = sender.send(block.clone());
            },
        )
        .unwrap();
        (engine, events, output)
    }

    fn session(name: &str) -> LiveSession {
        LiveSession {
            broadcast_id: Uuid::new_v4(),
            streamer_id: Uuid::new_v4(),
            streamer_name: name.into(),
            transition: LiveTransition {
                buffer: BLOCK_DURATION,
                before: None,
                after: None,
            },
        }
    }

    async fn next(events: &mut mpsc::UnboundedReceiver<EngineEvent>) -> EngineEvent {
        tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("an event in time")
            .expect("the engine keeps the channel open")
    }

    async fn closes(input: &LiveInput) {
        tokio::time::timeout(Duration::from_secs(5), input.closed())
            .await
            .expect("the DJ must be told to leave");
    }

    fn samples(block: &PcmBlock) -> Vec<i16> {
        let bytes = block.map_readable().unwrap();
        bytes
            .chunks_exact(2)
            .map(|bytes| i16::from_le_bytes([bytes[0], bytes[1]]))
            .collect()
    }

    #[test]
    fn the_schedule_catches_up_with_a_hiccup_and_skips_a_long_gap() {
        let start = Instant::now();
        let mut schedule = Schedule { due: start };
        assert_eq!(schedule.next(start + Duration::from_millis(5)), Duration::from_millis(15));

        // 480 ms late: 24 blocks follow without a pause, then the original
        // rhythm continues.
        let now = start + Duration::from_millis(505);
        let immediate = std::iter::repeat_with(|| schedule.next(now)).take_while(Duration::is_zero).count();
        assert_eq!(immediate, 24);
        assert_eq!(schedule.due, start + Duration::from_millis(520));

        let now = schedule.due + Duration::from_millis(1_500);
        assert_eq!(schedule.next(now), Duration::ZERO);
        assert_eq!(schedule.next(now), BLOCK_DURATION, "the gap must not be caught up with");
    }

    #[test]
    fn blocks_follow_the_clock_even_after_a_stalled_output() {
        let (sender, output) = blocks::channel();
        let started = Instant::now();
        let mut first = true;
        let (engine, _events) = ProgramEngine::start(
            Box::new(Song),
            capture::channel().0,
            |_| {},
            move |block| {
                if std::mem::take(&mut first) {
                    std::thread::sleep(Duration::from_millis(300));
                }
                let _ = sender.send((Instant::now(), samples(block)));
            },
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(800));
        engine.stop();

        let blocks: Vec<_> = output.into_iter().collect();
        for (count, (at, samples)) in blocks.iter().enumerate() {
            assert_eq!(samples, &[SONG; BLOCK_SAMPLES]);
            assert!(*at >= started + BLOCK_DURATION * count as u32, "block {count} came too early");
        }
        assert!(blocks.len() >= 35, "only {} of 40 blocks", blocks.len());
    }

    #[tokio::test]
    async fn a_dj_who_drops_the_input_is_heard_to_the_end() {
        let (engine, mut events, output) = start();
        let dj = session("Ana");
        let (broadcast_id, streamer_id) = (dj.broadcast_id, dj.streamer_id);
        let input = engine.connect(dj).unwrap();
        engine.set_title(broadcast_id, "Early title".into());
        assert_eq!(engine.connected_streamer(), Some(streamer_id));
        input.push(&[-5; 3 * BLOCK_SAMPLES]);
        input.push(&[-5; 100 * CHANNELS]);
        drop(input);
        assert_eq!(engine.connected_streamer(), None);

        // It is heard once the buffer is filled.
        assert_eq!(
            next(&mut events).await,
            EngineEvent::Title {
                broadcast_id,
                title: "Early title".into(),
                ahead: BLOCK_DURATION
            }
        );
        let EngineEvent::OnAir(live) = next(&mut events).await else {
            panic!("the DJ must be heard")
        };
        assert_eq!(live.title, "Early title", "a title sent before the DJ was heard must not be lost");
        assert_eq!((live.broadcast_id, live.streamer_name.as_str()), (broadcast_id, "Ana"));
        assert_eq!(next(&mut events).await, EngineEvent::PlayoutNeeded);
        assert_eq!(next(&mut events).await, EngineEvent::Over(broadcast_id));
        engine.playout_held();
        tokio::time::sleep(BLOCK_DURATION * 3).await;
        engine.stop();

        let program: Vec<i16> = output.into_iter().flat_map(|block| samples(&block)).collect();
        assert_eq!(
            program.iter().filter(|sample| **sample == -5).count(),
            3 * BLOCK_SAMPLES + 100 * CHANNELS
        );
        assert_eq!(program.last(), Some(&SONG), "the playout must return");
    }

    #[tokio::test]
    async fn a_jingle_of_the_deck_is_heard_over_a_dj_and_ends_when_stopped() {
        let file = tempfile::NamedTempFile::new().unwrap();
        write_wav(file.path(), Duration::from_secs(10), 2_000);
        let source = |path: &Path| ClipSource {
            path: path.into(),
            start: Duration::ZERO,
            length: Duration::from_secs(10),
            gain: 1.0,
        };
        let (engine, mut events, output) = start();
        let input = engine.connect(session("Ana")).unwrap();
        input.push(&[-500; 200 * BLOCK_SAMPLES]);
        assert!(matches!(next(&mut events).await, EngineEvent::OnAir(_)));

        // One that cannot be decoded is never heard, nor is its title kept.
        engine
            .play_on_deck("Gone".into(), source(Path::new("/gone/jingle.wav")), 0.5, false)
            .unwrap();
        tokio::time::sleep(BLOCK_DURATION * 5).await;
        engine.play_on_deck("Applause".into(), source(file.path()), 1.0, false).unwrap();
        assert_eq!(next(&mut events).await, EngineEvent::DeckBegun("Applause".into()));
        tokio::time::sleep(BLOCK_DURATION * 5).await;
        engine.stop_deck();
        assert_eq!(next(&mut events).await, EngineEvent::DeckOver);
        engine.stop();
        engine.play_on_deck("Late".into(), source(file.path()), 1.0, false).unwrap();
        assert_eq!(next(&mut events).await, EngineEvent::Stopped);

        let program: Vec<i16> = output.into_iter().flat_map(|block| samples(&block)).collect();
        // The decoder may round.
        let together = program.iter().filter(|sample| (1_499..=1_501).contains(*sample)).count();
        assert!(together >= 3 * BLOCK_SAMPLES, "only {together} samples of the jingle over the DJ");
    }

    #[tokio::test]
    async fn the_pieces_are_the_program_before_the_processing_and_end_with_the_engine() {
        let (tap, mut pieces) = capture::channel();
        pieces.want_audio(true);
        let process = |block: &mut [i16; BLOCK_SAMPLES]| block.fill(0);
        let (engine, mut events) = ProgramEngine::start(Box::new(Silence), tap, process, |_| {}).unwrap();
        let dj = session("Ana");
        let broadcast_id = dj.broadcast_id;
        let input = engine.connect(dj).unwrap();
        input.push(&[-5; 3 * BLOCK_SAMPLES]);
        drop(input);
        while next(&mut events).await != EngineEvent::Over(broadcast_id) {}
        engine.stop();

        let mut sources = Vec::new();
        let mut heard = Vec::new();
        while let Some(piece) = tokio::time::timeout(Duration::from_secs(5), pieces.next()).await.expect("an end") {
            sources.push(piece.source);
            heard.extend(piece.audio.iter().flat_map(|audio| samples(&audio.full)));
        }
        sources.dedup();
        assert_eq!(sources.last(), Some(&Source::Nothing), "the DJ has left");
        assert!(sources.contains(&Source::Live(broadcast_id)));
        assert_eq!(heard, [-5; 3 * BLOCK_SAMPLES]);
    }

    #[tokio::test]
    async fn a_stop_leaves_the_recording_everything_the_dj_on_air_sent() {
        let (tap, mut pieces) = capture::channel();
        pieces.want_audio(true);
        let (engine, mut events) = ProgramEngine::start(Box::new(Silence), tap, |_| {}, |_| {}).unwrap();
        let patient = |name: &str| {
            let mut dj = session(name);
            dj.transition.buffer = Duration::from_secs(10);
            dj
        };
        let numbers = |seconds: usize| -> Vec<i16> {
            let samples = seconds * SAMPLE_RATE as usize * CHANNELS;
            (0..samples).map(|index| (index % 30_000) as i16 + 1).collect()
        };
        let ana = patient("Ana");
        let ana_id = ana.broadcast_id;
        // More than the queue of the reader holds.
        let sent = numbers(12);
        let input = engine.connect(ana).unwrap();
        input.push(&sent);
        assert!(matches!(next(&mut events).await, EngineEvent::OnAir(_)));
        // The next one is connected, but not heard yet.
        drop(input);
        let waiting = engine.connect(patient("Ben")).unwrap();
        waiting.push(&numbers(1));
        engine.stop();

        let (mut full, mut clean) = (Vec::new(), Vec::new());
        while let Some(piece) = tokio::time::timeout(Duration::from_secs(5), pieces.next()).await.expect("an end") {
            assert_eq!(piece.missed_frames, 0);
            let Some(audio) = piece.audio else { continue };
            assert_eq!(piece.source, Source::Live(ana_id));
            full.extend(samples(&audio.full));
            clean.extend(samples(&audio.clean.expect("all of it is the DJ")));
        }
        assert!(full == sent, "{} of {} samples", full.len(), sent.len());
        assert!(clean == sent);
    }

    #[tokio::test]
    async fn a_song_stands_in_for_a_silent_playout_unless_it_is_paused() {
        let file = tempfile::NamedTempFile::new().unwrap();
        write_wav(file.path(), Duration::from_secs(5), 2_000);
        let track = |title: &str| {
            Arc::new(EmergencyTrack {
                song_id: Uuid::new_v4(),
                title: title.into(),
                artist: String::new(),
                artists: Vec::new(),
                album: String::new(),
                duration: 5,
                has_cover: false,
            })
        };
        let source = |path: &Path| ClipSource {
            path: path.into(),
            start: Duration::ZERO,
            length: Duration::from_secs(5),
            gain: 1.0,
        };
        let (sender, output) = blocks::channel();
        let (engine, mut events) = ProgramEngine::start(
            Box::new(Silence),
            capture::channel().0,
            |_| {},
            move |block| {
                let _ = sender.send(block.clone());
            },
        )
        .unwrap();
        let (demands, mut demanded) = mpsc::unbounded_channel();
        engine.attach_emergency(demands);
        let mut demand = async || {
            tokio::time::timeout(Duration::from_secs(10), demanded.recv())
                .await
                .expect("a demand in time")
        };

        engine.set_paused(true);
        engine.configure_emergency(Some(Duration::from_millis(200)));
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(events.try_recv().is_err());
        engine.set_paused(false);
        assert_eq!(demand().await, Some(Demand::Song));
        engine.supply_emergency(track("Gone"), source(Path::new("/gone/song.wav"))).unwrap();
        assert_eq!(demand().await, Some(Demand::Replacement));
        engine.supply_emergency(track("Calm"), source(file.path())).unwrap();
        let EngineEvent::EmergencyBegun(heard) = next(&mut events).await else {
            panic!("the song must be heard")
        };
        assert_eq!(heard.title, "Calm");
        assert_eq!(demand().await, Some(Demand::Song), "the one after it");
        tokio::time::sleep(BLOCK_DURATION * 5).await;
        engine.set_paused(true);
        assert_eq!(next(&mut events).await, EngineEvent::EmergencyOver);
        engine.stop();
        assert_eq!(demand().await, None, "nobody asks after the end");

        let program: Vec<i16> = output.into_iter().flat_map(|block| samples(&block)).collect();
        // The decoder may round.
        let heard = program.iter().filter(|sample| (1_999..=2_001).contains(*sample)).count();
        assert!(heard >= 3 * BLOCK_SAMPLES, "only {heard} samples of the song");
    }

    #[tokio::test]
    async fn a_kicked_dj_is_cut_off_and_makes_room_for_the_next() {
        let (engine, mut events, _output) = start();
        assert!(!engine.kick(), "nobody is there");
        let dj = session("Ana");
        let broadcast_id = dj.broadcast_id;
        let input = engine.connect(dj).unwrap();
        assert_eq!(engine.connect(session("Ben")).err(), Some(LiveRefused::Busy));

        // Kicked before being heard: only what was sent until then counts.
        input.push(&[-5; 10 * CHANNELS]);
        assert!(engine.kick());
        closes(&input).await;
        input.push(&[-5; 20 * BLOCK_SAMPLES]);
        assert!(matches!(next(&mut events).await, EngineEvent::OnAir(_)));
        assert_eq!(next(&mut events).await, EngineEvent::PlayoutNeeded);
        assert_eq!(next(&mut events).await, EngineEvent::Over(broadcast_id));

        let ben = session("Ben");
        let ben_id = ben.streamer_id;
        let _ben = engine.connect(ben).unwrap();
        // The late goodbye of the first DJ must not disconnect the second.
        drop(input);
        assert_eq!(engine.connected_streamer(), Some(ben_id));
        engine.stop();
    }

    #[tokio::test]
    async fn stopping_disconnects_the_dj_and_ends_the_program() {
        let (engine, mut events, output) = start();
        let input = engine.connect(session("Ana")).unwrap();
        input.push(&[-5; 5 * BLOCK_SAMPLES]);
        assert!(matches!(next(&mut events).await, EngineEvent::OnAir(_)));

        engine.stop();
        engine.stop();
        closes(&input).await;
        input.push(&[-5; BLOCK_SAMPLES]);
        assert_eq!(engine.connect(session("Ben")).err(), Some(LiveRefused::Stopped));
        assert_eq!(next(&mut events).await, EngineEvent::Stopped);
        assert!(events.try_recv().is_err(), "nothing may follow");
        // Ends only when the audio thread is gone.
        assert!(output.into_iter().count() < 10);
    }
}
