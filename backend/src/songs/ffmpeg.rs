//! Runs ffmpeg, but not for ever: a file it loops on, or a share that stopped
//! answering, must not hold up the songs behind it.

use std::io::{self, ErrorKind, Read};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use autocue_rs::{CueOptions, MeasurePoint};

/// After either of them a program is killed.
#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub total: Duration,
    /// Without any output.
    pub silence: Duration,
}

/// For [`measure`], which writes about every 100 ms of the audio. A mix of an
/// hour takes tens of seconds.
pub(super) const MEASURING: Limits = Limits {
    total: Duration::from_secs(10 * 60),
    silence: Duration::from_secs(30),
};

/// For reading a file without decoding it, with one line at the end.
pub(super) const READING: Limits = Limits {
    total: Duration::from_secs(2 * 60),
    silence: Duration::from_secs(2 * 60),
};

/// Runs a program and returns how it ended and what it wrote to its standard
/// output. The error for one that was killed is [`ErrorKind::TimedOut`].
pub(super) fn run(command: &mut Command, limits: Limits) -> io::Result<(ExitStatus, Vec<u8>)> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let result = wait(&mut child, limits);
    if result.is_err() {
        let _ = child.kill();
        // A process that waits for a dead share cannot die, so nobody else
        // waits for that.
        std::thread::spawn(move || child.wait());
    }
    result
}

fn wait(child: &mut Child, Limits { total, silence }: Limits) -> io::Result<(ExitStatus, Vec<u8>)> {
    let deadline = Instant::now() + total;
    // `None` once the total is used up, also by a program that never pauses.
    let patience = || {
        let left = deadline.saturating_duration_since(Instant::now());
        (!left.is_zero()).then_some(left.min(silence))
    };
    let too_long = || {
        io::Error::new(
            ErrorKind::TimedOut,
            format!("not finished within {total:?}, or silent for {silence:?}"),
        )
    };

    let mut stdout = child.stdout.take().expect("the output is piped");
    let (sender, pieces) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let piece = match stdout.read(&mut buffer) {
                Ok(0) => return,
                Ok(length) => Ok(buffer[..length].to_vec()),
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => Err(error),
            };
            let failed = piece.is_err();
            if sender.send(piece).is_err() || failed {
                return;
            }
        }
    });
    let mut output = Vec::new();
    loop {
        match pieces.recv_timeout(patience().ok_or_else(too_long)?) {
            Ok(piece) => output.extend_from_slice(&piece?),
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => return Err(too_long()),
        }
    }
    // Its output ends a moment before the program does.
    let deadline = Instant::now() + patience().ok_or_else(too_long)?;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok((status, output));
        }
        if Instant::now() >= deadline {
            return Err(too_long());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The same as [`autocue_rs::measure()`], which knows no limit. Ignores
/// `options.nice`: ffmpeg inherits the priority of the calling thread.
pub(super) fn measure(path: &Path, options: &CueOptions, limits: Limits) -> io::Result<Vec<MeasurePoint>> {
    let filter = format!(
        "ebur128=target={}:peak=true:metadata=1,ametadata=mode=print:file=-",
        options.target_lufs
    );
    let mut command = Command::new(&options.ffmpeg_path);
    command
        .args(["-v", "quiet", "-nostdin", "-y", "-i"])
        .arg(path)
        .args(["-vn", "-af", &filter, "-f", "null", "null"]);
    let (status, output) = run(&mut command, limits)?;
    if !status.success() {
        return Err(io::Error::other(format!("ffmpeg failed: {status}")));
    }
    Ok(autocue_rs::measure::parse(&String::from_utf8_lossy(&output)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(30);
    const SHORT: Duration = Duration::from_millis(200);

    fn shell(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn output_and_status_are_returned() {
        // More than a pipe holds.
        let (status, output) = run(
            &mut shell("head -c 300000 /dev/zero; exit 3"),
            Limits {
                total: LONG,
                silence: LONG,
            },
        )
        .unwrap();
        assert_eq!((status.code(), output.len()), (Some(3), 300_000));
    }

    #[test]
    fn silence_is_given_up_long_before_the_total() {
        let started = Instant::now();
        let limits = Limits {
            total: Duration::from_secs(60),
            silence: SHORT,
        };
        let error = run(&mut shell("echo begun; exec sleep 60"), limits).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        assert!(started.elapsed() < LONG);
    }

    #[test]
    fn a_program_may_take_longer_than_the_silence() {
        let limits = Limits {
            total: LONG,
            silence: Duration::from_secs(1),
        };
        let (status, output) = run(&mut shell("for i in 1 2 3 4 5 6; do echo $i; sleep 0.2; done"), limits).unwrap();
        assert!(status.success());
        assert_eq!(output, b"1\n2\n3\n4\n5\n6\n");
    }

    #[test]
    fn a_program_that_never_pauses_is_given_up() {
        let limits = Limits {
            total: SHORT,
            silence: LONG,
        };
        let error = run(&mut shell("while :; do echo again; done"), limits).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
    }

    #[test]
    fn a_program_that_does_not_end_is_killed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pid");
        // The second one has closed its output.
        for script in ["echo $$ > \"$0\"; exec sleep 60", "echo $$ > \"$0\"; exec sleep 60 >&-"] {
            let started = Instant::now();
            let error = run(
                shell(script).arg(&file),
                Limits {
                    total: SHORT,
                    silence: LONG,
                },
            )
            .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::TimedOut);
            assert!(started.elapsed() < Duration::from_secs(30));
            // Without a number it was killed before it wrote one.
            if let Ok(pid) = std::fs::read_to_string(&file).unwrap_or_default().trim().parse::<i32>() {
                // SAFETY: signal 0 only asks whether the process exists.
                while unsafe { libc::kill(pid, 0) } == 0 {
                    assert!(started.elapsed() < Duration::from_secs(30), "still running");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            let _ = std::fs::remove_file(&file);
        }
    }
}
