//! Starts the Stereo Tool command line version and checks an uploaded one.

use std::ffi::OsStr;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{mpsc, LazyLock};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::runtime::Handle;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::tts::python::ProcessGroup;

/// Reads and writes WAV through pipes. Given a WAV header it leaves out the
/// samples that only stem from its own delay; raw input would lose its
/// beginning. Low latency makes it write small pieces instead of filling
/// 32 KiB first.
const OPTIONS: [&str; 7] = ["-", "-", "--quiet", "--samplerate", "44100", "--lowlatency", "2048"];
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a program that closed its pipes may take to exit.
const EXIT_TIMEOUT: Duration = Duration::from_secs(1);
const ERROR_BYTES: usize = 8 * 1024;
const MAX_ERROR_CHARS: usize = 300;

const KEY_OPTION: &str = "--key";
/// What the process list shows instead of the licence key.
const HIDDEN_KEY: &str = "<hidden>";
const KEY_VARIABLE: &str = "SURCAST_LICENSE_KEY";

/// What a run depends on.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Software {
    pub program: PathBuf,
    /// Where it may keep files of its own.
    pub home: PathBuf,
    /// Empty: none.
    pub license_key: String,
}

/// A running program. Dropping it kills it.
pub(super) struct Running {
    child: Child,
    group: ProcessGroup,
    /// The end of what it printed.
    messages: JoinHandle<Vec<u8>>,
    license_key: String,
}

impl Running {
    /// Processes audio with the settings in `preset`, or with its own.
    pub async fn start(software: &Software, preset: Option<&Path>) -> io::Result<Self> {
        let mut args: Vec<&OsStr> = OPTIONS.iter().map(OsStr::new).collect();
        if let Some(preset) = preset {
            args.extend([OsStr::new("--sts"), preset.as_os_str()]);
        }
        Self::launch(software, &args).await
    }

    async fn launch(software: &Software, args: &[&OsStr]) -> io::Result<Self> {
        let launch = Launch {
            program: software.program.clone(),
            home: software.home.clone(),
            args: args.iter().map(|arg| arg.to_os_string()).collect(),
            license_key: software.license_key.clone(),
        };
        let runtime = Handle::current();
        let (sender, started) = oneshot::channel();
        STARTER
            .send(Box::new(move || {
                let _guard = runtime.enter();
                let _ = sender.send(launch.start());
            }))
            .unwrap_or_else(|_| unreachable!("the thread never ends"));
        let mut child = started.await.map_err(io::Error::other)??;
        let messages = child.stderr.take().expect("piped");
        Ok(Self {
            group: ProcessGroup::of(&child),
            messages: tokio::spawn(read_tail(messages)),
            child,
            license_key: software.license_key.clone(),
        })
    }

    pub fn pipes(&mut self) -> Option<(ChildStdin, ChildStdout)> {
        self.child.stdin.take().zip(self.child.stdout.take())
    }

    /// Kills it and waits until it is gone.
    pub async fn stop(self) {
        let Self { mut child, group, .. } = self;
        drop(group);
        let _ = child.wait().await;
    }

    /// Why it ended by itself, for people. Kills it if it did not.
    pub async fn explain(self) -> Ended {
        let Self {
            mut child,
            group,
            messages,
            license_key,
        } = self;
        let exit = tokio::time::timeout(EXIT_TIMEOUT, child.wait()).await;
        drop(group);
        let messages = tokio::time::timeout(EXIT_TIMEOUT, messages).await;
        let messages = messages.ok().and_then(Result::ok).unwrap_or_default();
        let messages = String::from_utf8_lossy(&messages);
        if !license_key.is_empty() && messages.lines().any(|line| line.contains(": Key ") && line.contains("is invalid")) {
            return Ended::KeyRejected;
        }
        let exit = match exit {
            Ok(Ok(status)) => status.to_string(),
            Ok(Err(error)) => error.to_string(),
            Err(_) => "it closed its output".to_owned(),
        };
        let message = last_message(&messages);
        Ended::Other(if message.is_empty() {
            exit
        } else {
            redact(&format!("{message} ({exit})"), &license_key)
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Ended {
    KeyRejected,
    Other(String),
}

#[derive(Debug)]
pub(super) enum CheckError {
    KeyRejected,
    /// With the reason for people.
    Unusable(String),
}

/// Asks the program for its version. Also proves that it knows the options
/// that are used later and accepts the licence key.
pub(super) async fn check(software: &Software) -> Result<String, CheckError> {
    let mut args: Vec<&OsStr> = OPTIONS.iter().map(OsStr::new).collect();
    args.push(OsStr::new("--help"));
    let start = async {
        let mut attempts = 0;
        loop {
            match Running::launch(software, &args).await {
                // Another child that is being started right now holds a copy
                // of the handle the file was written with.
                Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy && attempts < 20 => {
                    attempts += 1;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                result => return result,
            }
        }
    };
    let mut running = start.await.map_err(|error| CheckError::Unusable(error.to_string()))?;
    // Nothing to read, and nobody waits for what it writes.
    drop(running.pipes());
    let Ok(exit) = tokio::time::timeout(CHECK_TIMEOUT, running.child.wait()).await else {
        running.stop().await;
        return Err(CheckError::Unusable(format!("no answer within {} s", CHECK_TIMEOUT.as_secs())));
    };
    if exit.is_ok_and(|status| status.success()) {
        let Running { group, messages, .. } = running;
        drop(group);
        let printed = messages.await.unwrap_or_default();
        return version(&String::from_utf8_lossy(&printed)).ok_or_else(|| CheckError::Unusable("it is a different program".to_owned()));
    }
    Err(match running.explain().await {
        Ended::KeyRejected => CheckError::KeyRejected,
        Ended::Other(reason) => CheckError::Unusable(reason),
    })
}

/// From `THIMEO STEREO TOOL 11.08 CONSOLE APPLICATION`.
fn version(printed: &str) -> Option<String> {
    let (_, rest) = printed.split_once("STEREO TOOL ")?;
    let version = rest.split_whitespace().next()?;
    (version.starts_with(|first: char| first.is_ascii_digit()) && version.len() <= 32).then(|| version.to_owned())
}

/// The line that says what went wrong, or the last one.
fn last_message(printed: &str) -> String {
    let lines = || {
        printed
            .split(['\n', '\r'])
            .map(|line| line.trim_matches(|c: char| c.is_whitespace() || c.is_control()))
    };
    let line = lines()
        .find_map(|line| line.strip_prefix("Error: "))
        .or_else(|| lines().rfind(|line| !line.is_empty()))
        .unwrap_or_default();
    line.chars().filter(|c| !c.is_control()).take(MAX_ERROR_CHARS).collect()
}

fn redact(message: &str, license_key: &str) -> String {
    if license_key.is_empty() {
        return message.to_owned();
    }
    message.replace(license_key, HIDDEN_KEY)
}

/// Reads to the end and keeps the last few kilobytes.
async fn read_tail(mut pipe: impl AsyncRead + Unpin) -> Vec<u8> {
    let mut tail = Vec::new();
    while matches!(pipe.read_buf(&mut tail).await, Ok(1..)) {
        if tail.len() > 2 * ERROR_BYTES {
            tail.drain(..tail.len() - ERROR_BYTES);
        }
    }
    tail
}

type Job = Box<dyn FnOnce() + Send>;

/// Starts every program. The kernel kills them when the thread that started
/// them ends, so it has to be one that lasts as long as the server.
static STARTER: LazyLock<mpsc::Sender<Job>> = LazyLock::new(|| {
    let (sender, jobs) = mpsc::channel::<Job>();
    std::thread::Builder::new()
        .name("stereo-tool-start".into())
        .spawn(move || {
            for job in jobs {
                job();
            }
        })
        .expect("a thread can be started");
    sender
});

struct Launch {
    program: PathBuf,
    home: PathBuf,
    args: Vec<std::ffi::OsString>,
    license_key: String,
}

impl Launch {
    fn start(&self) -> io::Result<Child> {
        if self.license_key.is_empty() {
            return self.command(&[]).spawn();
        }
        self.start_with_hidden_key().or_else(|error| {
            // Tracing is forbidden on some hosts.
            let child = self.command(&[KEY_OPTION, &self.license_key]).spawn()?;
            tracing::warn!(%error, "The Stereo Tool licence key cannot be hidden from the process list");
            Ok(child)
        })
    }

    /// The key comes first, because the program obeys `--help` before it reads
    /// on. Passes on no variables: the server's own hold secrets.
    fn command(&self, key: &[&str]) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(key)
            .args(&self.args)
            .env_clear()
            .env("HOME", &self.home)
            .env("LANG", "C.UTF-8")
            .current_dir(&self.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        // SAFETY: only makes a system call.
        unsafe {
            command.pre_exec(|| match libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) {
                0 => Ok(()),
                _ => Err(io::Error::last_os_error()),
            });
        }
        command
    }

    /// The program takes its licence key only as an argument, and arguments
    /// are visible to every account of the machine. Environment variables are
    /// not, so the key goes there; before the program runs its first
    /// instruction, its argument is pointed to the variable.
    fn start_with_hidden_key(&self) -> io::Result<Child> {
        let mut command = self.command(&[KEY_OPTION, HIDDEN_KEY]);
        command.env(KEY_VARIABLE, &self.license_key);
        // SAFETY: only makes a system call. A traced process stops once its
        // program is loaded.
        unsafe {
            command.pre_exec(|| match libc::ptrace(libc::PTRACE_TRACEME, 0, 0, 0) {
                0 => Ok(()),
                _ => Err(io::Error::last_os_error()),
            });
        }
        let child = command.spawn()?;
        let pid = child.id().and_then(|pid| pid.try_into().ok()).ok_or(io::ErrorKind::NotFound)?;
        point_to_key(pid)?;
        Ok(child)
    }
}

/// Redirects the key argument of a process that is stopped before its first
/// instruction, and lets it run. Must be called on the thread that started it.
fn point_to_key(pid: libc::pid_t) -> io::Result<()> {
    wait_for_stop(pid)?;
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    // The second field is the name, which can contain anything.
    let fields: Vec<&str> = stat
        .rsplit_once(") ")
        .map(|(_, rest)| rest.split(' ').collect())
        .unwrap_or_default();
    // Numbered from 1 in proc_pid_stat(5).
    let field = |number: usize| {
        fields
            .get(number - 3)
            .and_then(|field| field.parse::<u64>().ok())
            .ok_or_else(|| io::Error::other("unexpected /proc/pid/stat"))
    };
    let (stack, variables_start, variables_end) = (field(28)?, field(50)?, field(51)?);

    let memory = std::fs::File::options().read(true).write(true).open(format!("/proc/{pid}/mem"))?;
    let mut variables = vec![0; usize::try_from(variables_end - variables_start).map_err(io::Error::other)?];
    memory.read_exact_at(&mut variables, variables_start)?;
    let name = format!("{KEY_VARIABLE}=");
    let position = variables
        .split_inclusive(|byte| *byte == 0)
        .scan(0, |start, variable| {
            let position = *start;
            *start += variable.len();
            Some((position, variable))
        })
        .find_map(|(position, variable)| variable.starts_with(name.as_bytes()).then_some(position + name.len()))
        .ok_or_else(|| io::Error::other("the variable is missing"))?;

    // The stack begins with the number of arguments, followed by their
    // addresses: the program itself, the option and the key.
    let key = stack + 3 * size_of::<usize>() as u64;
    let address = variables_start as usize + position;
    memory.write_all_at(&address.to_ne_bytes(), key)?;

    // SAFETY: takes plain integers; the process is stopped and traced by this
    // thread.
    match unsafe { libc::ptrace(libc::PTRACE_DETACH, pid, 0, 0) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Leaves the exit status of a process that ended instead for its owner.
fn wait_for_stop(pid: libc::pid_t) -> io::Result<()> {
    loop {
        // SAFETY: an all-zero siginfo_t is valid, and the call only writes to it.
        let (result, info) = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            let options = libc::WEXITED | libc::WSTOPPED | libc::WNOWAIT;
            (libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, options), info)
        };
        if result == 0 {
            return if info.si_code == libc::CLD_TRAPPED {
                Ok(())
            } else {
                Err(io::Error::other("it ended at once"))
            };
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// Whether the beginning of a file is that of a program for this machine:
/// format, word size, byte order and processor are those of the server.
pub(super) fn is_program_for_this_machine(file: &[u8], server: &[u8]) -> bool {
    /// Offset of the word size and byte order, and of the processor.
    const IDENTITY: [std::ops::Range<usize>; 2] = [0..6, 18..20];
    let kind = file.get(16..18).map(|kind| u16::from_ne_bytes([kind[0], kind[1]]));
    // Programs with and without a fixed address; the rest are libraries' parts
    // and memory dumps.
    matches!(kind, Some(libc::ET_EXEC | libc::ET_DYN))
        && IDENTITY
            .into_iter()
            .all(|range| file.get(range.clone()).is_some_and(|bytes| Some(bytes) == server.get(range)))
}

/// Sections with settings of the machine instead of the sound: a web server,
/// files and network streams to write to, presets to load by the clock. The
/// person who uploads a preset for a station must not control those.
fn is_machine_section(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("stereo tool") || name.contains("configuration") || name.contains("micrompx")
}

/// The sound settings of an `.sts` file; `None` if it is something else.
pub(super) fn sound_settings(file: &[u8]) -> Option<Vec<u8>> {
    if file.contains(&0) {
        return None;
    }
    let mut kept = Vec::with_capacity(file.len());
    let mut keep = false;
    for line in file.split_inclusive(|byte| *byte == b'\n') {
        let trimmed = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line).trim_ascii();
        if let Some(name) = trimmed.strip_prefix(b"[").and_then(|name| name.strip_suffix(b"]")) {
            keep = !is_machine_section(&String::from_utf8_lossy(name));
        }
        if keep {
            kept.extend_from_slice(line);
        }
    }
    (!kept.is_empty()).then_some(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_comes_from_the_banner() {
        let banner = "Creating processing objects...\nWarning: Cannot set realtime priority\n     THIMEO STEREO TOOL 11.08 CONSOLE APPLICATION - (C) \n";
        assert_eq!(version(banner).as_deref(), Some("11.08"));
        assert_eq!(version("STEREO TOOL is not here"), None);
        assert_eq!(version("usage: something else"), None);
    }

    #[test]
    fn messages_are_readable_and_never_contain_the_key() {
        let printed = "Creating processing objects...\n\u{8}\u{8}\nError: Unknown option --foo specified\n\nUsage:\n";
        assert_eq!(last_message(printed), "Unknown option --foo specified");
        assert_eq!(
            last_message("libasound.so.2: cannot open shared object file\n\n"),
            "libasound.so.2: cannot open shared object file"
        );
        assert_eq!(
            redact("Key <abc> is in use (exit status: 1)", "<abc>"),
            "Key <hidden> is in use (exit status: 1)"
        );
        assert_eq!(redact("no key", ""), "no key");
    }

    #[test]
    fn only_programs_for_this_machine_pass() {
        let server = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let accepts = |change: &dyn Fn(&mut Vec<u8>)| {
            let mut file = server[..64].to_vec();
            change(&mut file);
            is_program_for_this_machine(&file, &server)
        };
        assert!(accepts(&|_| {}));
        assert!(!accepts(&|file| file[18] ^= 0xff), "another processor");
        assert!(!accepts(&|file| file[4] = 1), "32 bit");
        assert!(!accepts(&|file| file[16] = 1), "an object file");
        assert!(!accepts(&|file| file.truncate(10)));
        assert!(!is_program_for_this_machine(b"#!/bin/sh\necho 11.08 # long enough", &server));
        assert!(!is_program_for_this_machine(b"MZ\x90\0 a program for Windows    ", &server));
    }

    #[test]
    fn presets_keep_the_sound_and_lose_the_machine() {
        let file = b"\xef\xbb\xbf[Bass Boost]\r\nOn=1\r\n[Stereo Tool Configuration]\r\nEnable web interface=1\r\nRegistration key=<abc>\r\n\
            [Thimeo MicroMPX]\r\nFile name=/etc/passwd\r\n[True Bass]\r\nName=\xe9\r\n[Stereo Tool Dynamic Settings]\r\nPoll STS File name=/x\r\n";
        assert_eq!(
            sound_settings(file).as_deref(),
            Some(&b"\xef\xbb\xbf[Bass Boost]\r\nOn=1\r\n[True Bass]\r\nName=\xe9\r\n"[..])
        );
        assert_eq!(sound_settings(b"just text\n"), None);
        assert_eq!(sound_settings(b"[Stereo Tool Configuration]\nPort=8080\n"), None);
        assert_eq!(sound_settings(b"[A]\n\0\0"), None);
        assert_eq!(sound_settings(b""), None);
    }
}
