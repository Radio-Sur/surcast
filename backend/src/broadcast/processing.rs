//! Sends the program through an external program and decides, block by block,
//! whether listeners hear its answer or the original.
//!
//! Everything counts in blocks. The external program answers block for block,
//! so its n-th answer is the processed version of the n-th block it was sent.
//! Once its answers are heard, the station runs a constant delay behind the
//! mixer. When they run out, the original takes over with the same delay, so
//! nothing is lost or repeated.

use std::collections::VecDeque;
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use super::{BLOCK_FRAMES, BLOCK_SAMPLES, CHANNELS};

pub(crate) type Samples = [i16; BLOCK_SAMPLES];

const BLOCK_MS: u64 = 20;
/// 2 s. A program that needs more is too slow.
const MAX_DELAY: u64 = 100;
/// Blocks that are remembered: the longest delay and room for a crossfade.
const HISTORY: usize = 128;
/// Length of a crossfade.
const FADE: u64 = 3;
/// The delay exceeds the slowest answer by this much, so that a short hiccup
/// is not heard. Doubles whenever it was not enough.
const RESERVE: u64 = 5;
/// The slowest answer in this many blocks counts.
const WINDOW: u32 = 25;
/// How much two windows in a row may differ once the program has caught up.
const STEADY: u64 = 2;

/// The engine's end of a running program. Its queues must hold what
/// accumulates while the program starts.
pub(crate) struct Link {
    /// Tells it from the links before.
    pub id: u64,
    pub input: mpsc::Sender<Samples>,
    pub output: mpsc::Receiver<Samples>,
}

pub(crate) enum Command {
    /// Replaces the link before.
    Connect(Link),
    /// Back to the original without a delay.
    Off,
}

/// What listeners hear.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Heard {
    /// Behind the mixer.
    pub delay: Duration,
    /// The link whose answers are heard; `None` for the original.
    pub link: Option<u64>,
}

/// Runs on the audio thread. Costs nothing while the processing is off.
pub(crate) struct Processor {
    commands: mpsc::UnboundedReceiver<Command>,
    heard: watch::Sender<Heard>,
    active: Option<Active>,
}

impl Processor {
    pub fn new() -> (Self, mpsc::UnboundedSender<Command>, watch::Receiver<Heard>) {
        let (sender, commands) = mpsc::unbounded_channel();
        let (heard, receiver) = watch::channel(Heard::default());
        let processor = Self {
            commands,
            heard,
            active: None,
        };
        (processor, sender, receiver)
    }

    /// Replaces a block of the program by the one that is heard now. Never
    /// waits for the external program.
    pub fn process(&mut self, samples: &mut Samples) {
        while let Ok(command) = self.commands.try_recv() {
            match command {
                Command::Connect(link) => self.active.get_or_insert_with(Active::new).connect(link),
                Command::Off => {
                    if let Some(active) = &mut self.active {
                        active.link = None;
                        active.ending = true;
                    }
                }
            }
        }
        let Some(active) = &mut self.active else { return };
        active.render(samples);
        let heard = Heard {
            delay: Duration::from_millis(active.source.delay * BLOCK_MS),
            link: active.source.link,
        };
        self.heard.send_if_modified(|current| {
            let changed = *current != heard;
            *current = heard;
            changed
        });
        if active.ending && active.fade.is_none() && active.source == Source::DIRECT {
            self.active = None;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Source {
    link: Option<u64>,
    delay: u64,
}

impl Source {
    const DIRECT: Self = Self { link: None, delay: 0 };
}

struct Fade {
    from: Source,
    /// Blocks rendered so far.
    done: u64,
}

struct Active {
    /// Number of the block that is rendered.
    now: u64,
    original: Vec<Samples>,
    answers: Vec<Samples>,
    /// The number of the block in each slot of `answers`.
    answered: [u64; HISTORY],
    link: Option<Connection>,
    ending: bool,
    source: Source,
    fade: Option<Fade>,
    reserve: u64,
}

struct Connection {
    link: Link,
    /// Number of the first block that was sent.
    first: u64,
    /// Number of the block that is answered next.
    next: u64,
    latency: Latency,
}

impl Active {
    fn new() -> Self {
        Self {
            // Later than any block that is looked back at, so that the zeros
            // in `answered` mean "none".
            now: HISTORY as u64,
            original: vec![[0; BLOCK_SAMPLES]; HISTORY],
            answers: vec![[0; BLOCK_SAMPLES]; HISTORY],
            answered: [0; HISTORY],
            link: None,
            ending: false,
            source: Source::DIRECT,
            fade: None,
            reserve: RESERVE,
        }
    }

    fn connect(&mut self, link: Link) {
        self.ending = false;
        self.link = Some(Connection {
            link,
            first: self.now,
            next: self.now,
            latency: Latency::default(),
        });
    }

    fn render(&mut self, samples: &mut Samples) {
        self.original[slot(self.now)] = *samples;
        self.exchange();
        if self.fade.is_none() {
            let target = self.target();
            if target != self.source {
                self.fade = Some(Fade {
                    from: self.source,
                    done: 0,
                });
                self.source = target;
            }
        }
        *samples = *self.block(self.source);
        if let Some(Fade { from, done }) = self.fade {
            crossfade(self.block(from), samples, done);
            self.fade = (done + 1 < FADE).then_some(Fade { from, done: done + 1 });
        }
        self.now += 1;
    }

    /// Sends the new block to the program and collects what it answered.
    fn exchange(&mut self) {
        let Some(connection) = &mut self.link else { return };
        while let Ok(answer) = connection.link.output.try_recv() {
            let slot = slot(connection.next);
            self.answers[slot] = answer;
            self.answered[slot] = connection.next;
            connection.next += 1;
        }
        // Fails when the program is gone, or has not read for so long that
        // the queue is full.
        if connection.link.input.try_send(self.original[slot(self.now)]).is_err() {
            self.link = None;
        }
    }

    /// What should be heard from now on.
    fn target(&mut self) -> Source {
        if self.ending {
            return Source::DIRECT;
        }
        let original = Source { link: None, ..self.source };
        let Some(connection) = &mut self.link else { return original };
        let latency = self.now - connection.next.min(self.now);
        if self.source.link == Some(connection.link.id) {
            // Checked ahead, so that enough is left to fade out.
            if self.source.delay >= latency + FADE {
                return self.source;
            }
            self.reserve = (self.reserve * 2).min(MAX_DELAY);
            connection.latency = Latency::default();
            return original;
        }
        // Still plays answers of the program before, or has none yet.
        if self.source.link.is_some() || connection.next == connection.first {
            return original;
        }
        match connection.latency.observe(latency) {
            Some(latency) if latency + self.reserve + FADE <= MAX_DELAY => Source {
                link: Some(connection.link.id),
                // A longer delay than needed stays: every change is heard.
                delay: self.source.delay.max(latency + self.reserve + FADE),
            },
            _ => original,
        }
    }

    fn block(&self, source: Source) -> &Samples {
        let number = self.now - source.delay;
        let slot = slot(number);
        if source.link.is_some() && self.answered[slot] == number {
            &self.answers[slot]
        } else {
            &self.original[slot]
        }
    }
}

fn slot(number: u64) -> usize {
    number as usize % HISTORY
}

/// Both blocks carry nearly the same signal, so the gains add up to 1.
fn crossfade(from: &Samples, to: &mut Samples, done: u64) {
    const LENGTH: i32 = FADE as i32 * BLOCK_FRAMES as i32;
    let start = done as i32 * BLOCK_FRAMES as i32;
    let (from, _) = from.as_chunks::<CHANNELS>();
    let (to, _) = to.as_chunks_mut::<CHANNELS>();
    for ((from, to), position) in from.iter().zip(to).zip(start..) {
        for (from, to) in from.iter().zip(to) {
            *to = ((i32::from(*from) * (LENGTH - position) + i32::from(*to) * position) / LENGTH) as i16;
        }
    }
}

/// Measures how far the answers are behind.
#[derive(Default)]
struct Latency {
    blocks: u32,
    worst: u64,
    previous: Option<u64>,
}

impl Latency {
    /// `Some` once the program has caught up with what accumulated while it
    /// started.
    fn observe(&mut self, latency: u64) -> Option<u64> {
        self.worst = self.worst.max(latency);
        self.blocks += 1;
        if self.blocks < WINDOW {
            return None;
        }
        let worst = std::mem::take(&mut self.worst);
        self.blocks = 0;
        let previous = self.previous.replace(worst)?;
        (previous.abs_diff(worst) <= STEADY).then_some(worst.max(previous))
    }
}

/// Follows `values` with the delay the listeners have at that moment.
pub(crate) fn delayed<T: Clone + Send + Sync + 'static>(
    mut values: watch::Receiver<T>,
    mut heard: watch::Receiver<Heard>,
) -> watch::Receiver<T> {
    let (sender, receiver) = watch::channel(values.borrow_and_update().clone());
    tokio::spawn(async move {
        let mut waiting: VecDeque<(Instant, T)> = VecDeque::new();
        loop {
            let delay = heard.borrow_and_update().delay;
            let due = waiting.front().map(|(at, _)| *at + delay);
            tokio::select! {
                biased;
                changed = values.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    waiting.push_back((Instant::now(), values.borrow_and_update().clone()));
                }
                Ok(()) = heard.changed() => {}
                () = tokio::time::sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {
                    if let Some((_, value)) = waiting.pop_front() {
                        sender.send_replace(value);
                    }
                }
            }
        }
    });
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A station whose program is numbered: block `n` consists of `n`s, and
    /// its processed version of `-n`s.
    struct Station {
        processor: Processor,
        commands: mpsc::UnboundedSender<Command>,
        heard: watch::Receiver<Heard>,
        now: i16,
        links: u64,
    }

    /// The program's end of a link.
    struct Program {
        input: mpsc::Receiver<Samples>,
        output: mpsc::Sender<Samples>,
        pending: VecDeque<Samples>,
    }

    impl Program {
        /// Answers everything but the last `latency` blocks.
        fn answer(&mut self, latency: usize) {
            while let Ok(mut block) = self.input.try_recv() {
                block.iter_mut().for_each(|sample| *sample = -*sample);
                self.pending.push_back(block);
            }
            while self.pending.len() > latency {
                self.output.try_send(self.pending.pop_front().unwrap()).unwrap();
            }
        }
    }

    impl Station {
        fn new() -> Self {
            let (processor, commands, heard) = Processor::new();
            Self {
                processor,
                commands,
                heard,
                now: 0,
                links: 0,
            }
        }

        fn connect(&mut self) -> Program {
            let (input, program_input) = mpsc::channel(500);
            let (program_output, output) = mpsc::channel(500);
            self.links += 1;
            let id = self.links;
            assert!(self.commands.send(Command::Connect(Link { id, input, output })).is_ok());
            Program {
                input: program_input,
                output: program_output,
                pending: VecDeque::new(),
            }
        }

        /// The first and the last sample of what is heard next.
        fn tick(&mut self) -> (i16, i16) {
            self.now += 1;
            let mut samples = [self.now; BLOCK_SAMPLES];
            self.processor.process(&mut samples);
            (samples[0], samples[BLOCK_SAMPLES - 1])
        }

        /// Ticks until the source changes, and returns the delay from then on.
        fn until(&mut self, link: Option<u64>, mut each: impl FnMut()) -> i16 {
            for _ in 0..300 {
                self.tick();
                each();
                if self.heard.borrow().link == link {
                    (1..FADE).for_each(|_| {
                        self.tick();
                        each();
                    });
                    return (self.heard.borrow().delay.as_millis() as u64 / BLOCK_MS) as i16;
                }
            }
            panic!("{link:?} is never heard");
        }
    }

    #[test]
    fn answers_are_heard_with_a_constant_delay_until_it_is_turned_off() {
        let mut station = Station::new();
        assert_eq!(station.tick(), (1, 1));
        let mut program = station.connect();
        for _ in 0..WINDOW {
            let now = station.now + 1;
            assert_eq!(
                station.tick(),
                (now, now),
                "the original without a delay until the answers are steady"
            );
            program.answer(4);
        }
        let delay = station.until(Some(1), || program.answer(4));
        // An answer is collected with the block after it.
        assert_eq!(delay as u64, 4 + RESERVE + FADE);
        for _ in 0..300 {
            let heard = -(station.now + 1 - delay);
            assert_eq!(station.tick(), (heard, heard));
            program.answer(4);
        }

        station.commands.send(Command::Off).ok().unwrap();
        assert_eq!(station.until(None, || {}), 0);
        let now = station.now + 1;
        assert_eq!(station.tick(), (now, now));
        assert!(station.processor.active.is_none(), "it must cost nothing while it is off");
        assert!(program.output.is_closed());
    }

    #[test]
    fn the_original_continues_at_the_same_place_when_answers_stop() {
        let mut station = Station::new();
        let mut program = station.connect();
        let delay = station.until(Some(1), || program.answer(4));

        // It hangs, but takes its input.
        assert_eq!(station.until(None, || {}), delay);
        for _ in 0..20 {
            let heard = station.now + 1 - delay;
            assert_eq!(station.tick(), (heard, heard));
        }
        // It comes back. The hiccup was too long for the old delay.
        let longer = station.until(Some(1), || program.answer(4));
        assert!(longer > delay, "{longer}");

        // It dies.
        drop(program);
        assert_eq!(station.until(None, || {}), longer);
        let heard = station.now + 1 - longer;
        assert_eq!(station.tick(), (heard, heard));

        // The next one fits into the delay, so there is no other jump.
        let mut program = station.connect();
        assert_eq!(station.until(Some(2), || program.answer(3)), longer);
    }

    #[test]
    fn a_replaced_program_is_not_mistaken_for_the_new_one() {
        let mut station = Station::new();
        let mut first = station.connect();
        let delay = station.until(Some(1), || first.answer(4));
        let mut second = station.connect();
        // Quick enough to answer while the last answers of the first play.
        assert_eq!(station.until(None, || second.answer(0)), delay);
        assert_eq!(station.until(Some(2), || second.answer(0)), delay);
        for _ in 0..50 {
            let heard = -(station.now + 1 - delay);
            assert_eq!(station.tick(), (heard, heard));
            second.answer(0);
        }
    }

    #[test]
    fn what_accumulates_while_a_program_starts_does_not_count_as_delay() {
        let mut station = Station::new();
        let mut program = station.connect();
        for _ in 0..200 {
            station.tick();
        }
        let delay = station.until(Some(1), || program.answer(2));
        assert_eq!(delay as u64, 2 + RESERVE + FADE);
    }

    #[test]
    fn a_program_that_is_too_slow_is_never_heard() {
        let mut station = Station::new();
        let mut program = station.connect();
        for _ in 0..400 {
            let now = station.now + 1;
            assert_eq!(station.tick(), (now, now));
            program.answer(MAX_DELAY as usize - 2);
        }
    }

    #[test]
    fn a_program_that_reads_nothing_is_disconnected_when_the_queue_is_full() {
        let mut station = Station::new();
        let program = station.connect();
        for _ in 0..600 {
            let now = station.now + 1;
            assert_eq!(station.tick(), (now, now));
        }
        assert!(program.output.is_closed());
        assert_eq!(program.input.len(), 500);
    }

    #[test]
    fn a_crossfade_leads_evenly_from_one_signal_to_the_other() {
        let (from, to) = ([10_000; BLOCK_SAMPLES], [-20_000; BLOCK_SAMPLES]);
        let faded: Vec<i16> = (0..FADE)
            .flat_map(|done| {
                let mut block = to;
                crossfade(&from, &mut block, done);
                block
            })
            .collect();
        assert_eq!((faded[0], faded[1]), (10_000, 10_000));
        for pair in faded.as_chunks::<CHANNELS>().0.windows(2) {
            assert!((0..=20).contains(&(pair[0][0] - pair[1][0])), "{pair:?}");
        }
        assert!(*faded.last().unwrap() < -19_900);
    }

    #[tokio::test]
    async fn titles_arrive_with_the_audio() {
        let (title, titles) = watch::channel("Zero");
        let (heard, delay) = watch::channel(Heard::default());
        let mut delayed = delayed(titles, delay);
        assert_eq!(*delayed.borrow_and_update(), "Zero");
        let started = Instant::now();
        let mut expect = async |title: &str, at: u64| {
            tokio::time::timeout(Duration::from_secs(5), delayed.changed())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(*delayed.borrow_and_update(), title);
            let elapsed = started.elapsed();
            let at = Duration::from_millis(at);
            assert!(
                (at..at + Duration::from_millis(150)).contains(&elapsed),
                "{title} after {elapsed:?}"
            );
        };

        title.send_replace("One");
        expect("One", 0).await;
        heard.send_replace(Heard {
            delay: Duration::from_millis(400),
            link: Some(1),
        });
        title.send_replace("Two");
        tokio::time::sleep(Duration::from_millis(200)).await;
        title.send_replace("Three");
        expect("Two", 400).await;
        expect("Three", 600).await;

        // Without the delay it is heard at once.
        title.send_replace("Four");
        tokio::time::sleep(Duration::from_millis(100)).await;
        heard.send_replace(Heard::default());
        expect("Four", 700).await;
    }
}
