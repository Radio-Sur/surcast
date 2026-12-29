//! Messages on the console. A thread of its own writes them, because a console
//! may stop taking any (Ctrl+S in a terminal, a stopped `docker logs`), and
//! the threads that log must not stop with it.

use std::io::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use tracing_subscriber::fmt::MakeWriter;

/// Messages that wait for the console; more at once are dropped and counted.
const QUEUE: usize = 4096;

enum Message {
    Text(Vec<u8>),
    Flush(mpsc::Sender<()>),
}

#[derive(Clone)]
pub(super) struct Console {
    queue: SyncSender<Message>,
    dropped: Arc<AtomicU64>,
}

impl Console {
    pub(super) fn new(output: impl Write + Send + 'static) -> Self {
        let (sender, queue) = mpsc::sync_channel(QUEUE);
        let dropped = Arc::new(AtomicU64::new(0));
        std::thread::Builder::new()
            .name("console".into())
            .spawn({
                let dropped = dropped.clone();
                move || print(output, &queue, &dropped)
            })
            .expect("a thread can be started");
        Self { queue: sender, dropped }
    }

    /// Waits until everything logged so far is on the console, but no longer
    /// than `patience`. Returns whether it is.
    pub(super) fn flush(&self, patience: Duration) -> bool {
        super::flush_queue(&self.queue, Message::Flush, patience)
    }
}

/// Errors are ignored: there is no place left to report them.
fn print(mut output: impl Write, queue: &Receiver<Message>, dropped: &AtomicU64) {
    loop {
        let message = match queue.try_recv() {
            Ok(message) => message,
            Err(TryRecvError::Disconnected) => return,
            Err(TryRecvError::Empty) => {
                // What was dropped came after everything in the full queue.
                note_missing(&mut output, dropped);
                let Ok(message) = queue.recv() else { return };
                message
            }
        };
        match message {
            Message::Text(text) => {
                let _ = output.write_all(&text);
            }
            Message::Flush(done) => {
                note_missing(&mut output, dropped);
                let _ = output.flush();
                let _ = done.send(());
            }
        }
    }
}

fn note_missing(output: &mut impl Write, dropped: &AtomicU64) {
    let missing = dropped.swap(0, Ordering::Relaxed);
    if missing > 0 {
        let _ = writeln!(output, "The console was too slow, {missing} messages are missing here");
    }
}

impl<'a> MakeWriter<'a> for Console {
    type Writer = &'a Self;

    fn make_writer(&'a self) -> Self::Writer {
        self
    }
}

/// Gets each message in one piece. Never blocks and never fails, because
/// `tracing` would report that on the console.
impl Write for &Console {
    fn write(&mut self, text: &[u8]) -> io::Result<usize> {
        if self.queue.try_send(Message::Text(text.to_vec())).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        Ok(text.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// Takes nothing until the other end of `stopped` is gone.
    struct Terminal {
        asked: mpsc::Sender<()>,
        stopped: Receiver<()>,
        shown: Arc<Mutex<Vec<u8>>>,
    }

    impl Write for Terminal {
        fn write(&mut self, text: &[u8]) -> io::Result<usize> {
            let _ = self.asked.send(());
            let _ = self.stopped.recv();
            self.shown.lock().unwrap().write(text)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_console_that_takes_nothing_stops_nobody() {
        const MESSAGES: usize = QUEUE + 100;
        let (asked, writing) = mpsc::channel();
        let (resume, stopped) = mpsc::channel();
        let shown = Arc::new(Mutex::new(Vec::new()));
        let console = Console::new(Terminal {
            asked,
            stopped,
            shown: shown.clone(),
        });
        for number in 0..MESSAGES {
            console.make_writer().write_all(format!("{number}\n").as_bytes()).unwrap();
            if number == 0 {
                // The thread has it, so the queue is empty again.
                writing.recv().unwrap();
            }
        }
        assert!(!Console::flush(&console, Duration::from_millis(20)));
        assert!(shown.lock().unwrap().is_empty());

        drop(resume);
        assert!(Console::flush(&console, Duration::from_secs(30)));
        let shown = String::from_utf8(shown.lock().unwrap().clone()).unwrap();
        let numbers: Vec<usize> = shown.lines().filter_map(|line| line.parse().ok()).collect();
        assert_eq!(numbers, (0..=QUEUE).collect::<Vec<_>>());
        let missing = format!("The console was too slow, {} messages are missing here", MESSAGES - numbers.len());
        assert_eq!(shown.lines().last(), Some(missing.as_str()), "after the messages before it");
    }
}
