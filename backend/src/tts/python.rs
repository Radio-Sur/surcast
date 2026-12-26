//! The managed Python environment: a virtualenv below `TTS_DIR` holding the
//! TTS client libraries, scraping libraries and whatever the panel adds.
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgPool;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::OwnedMutexGuard;
use tokio::task::JoinHandle;

use crate::errors::{AppError, DbResult};

/// `jedi` completes scripts in the panel's editor, the rest is for providers
/// and scripts.
const BUILTINS: [&str; 7] = ["edge-tts", "gTTS", "requests", "beautifulsoup4", "lxml", "feedparser", "jedi"];

/// Ignores the working directory, user site-packages and `PYTHON*` variables.
const ISOLATED: [&str; 3] = ["-I", "-X", "utf8"];

/// Present only while no pip or venv run is in progress, so an environment
/// left behind by a killed process is recognized and rebuilt.
const MARKER: &str = ".complete";

const RETRY_AFTER: Duration = Duration::from_secs(60);
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const VENV_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const PIP_TIMEOUT: Duration = Duration::from_secs(15 * 60);

const SCRIPT_OUTPUT_LIMIT: usize = 64 * 1024;
const HELPER_OUTPUT_LIMIT: usize = 20 * 1024 * 1024;
const STDERR_LIMIT: usize = 8 * 1024;
const MESSAGE_CHARS: usize = 2000;

const PROBE: &str = r#"
import importlib.metadata, json, platform, re
packages, required = {}, set()
for dist in importlib.metadata.distributions():
    name = dist.metadata["Name"]
    if name:
        packages.setdefault(name, dist.version)
    for requirement in dist.requires or ():
        if "extra ==" not in requirement:
            required.add(re.match(r"[\w.-]+", requirement).group())
print(json.dumps({"python": platform.python_version(), "packages": packages, "required": sorted(required)}))
"#;

/// Executes the script as a real `__main__` module and reports only the line
/// of the script an exception came from, not the library frames below it.
const RUNNER: &str = r#"
import json, sys, types
job = json.load(sys.stdin)
runner = sys.modules["__main__"]
main = types.ModuleType("__main__")
main.context = job["context"]
sys.modules["__main__"] = main
sys.argv = ["script"]
try:
    exec(compile(job["script"], "<script>", "exec", dont_inherit=True), main.__dict__)
except Exception as error:
    syntax = isinstance(error, SyntaxError)
    line = error.lineno if syntax else None
    trace = error.__traceback__
    while trace:
        if trace.tb_frame.f_code.co_filename == "<script>":
            line = trace.tb_lineno
        trace = trace.tb_next
    message = error.msg if syntax else error
    print(f"line {line}: {type(error).__name__}: {message}", file=sys.stderr)
    sys.exit(1)
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PythonError(pub String);

impl std::fmt::Display for PythonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PythonError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PythonState {
    /// No virtualenv yet.
    Missing,
    /// pip or venv is running.
    Installing,
    Ready,
    /// The last operation failed, see `error`.
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct PythonPackage {
    pub name: String,
    /// Empty while a requested package is not installed.
    pub version: String,
    /// Part of the default set; cannot be removed.
    pub builtin: bool,
    /// Requested in the panel (as opposed to a transitive dependency).
    pub requested: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PythonStatus {
    pub state: PythonState,
    pub python_version: Option<String>,
    pub packages: Vec<PythonPackage>,
    pub error: Option<String>,
}

pub struct PythonEnv {
    inner: Arc<Inner>,
}

struct Inner {
    dir: PathBuf,
    /// Held for the whole duration of a venv or pip operation.
    operation: Arc<tokio::sync::Mutex<()>>,
    state: Mutex<State>,
}

struct State {
    phase: PythonState,
    error: Option<String>,
    installed: Option<Installed>,
    /// `installed` reflects the directory; false until the first look at it.
    inspected: bool,
    /// The built-in libraries were verified by this process. Stays true when
    /// only a library added in the panel failed to install.
    usable: bool,
    /// Automatic attempts wait until then after a failure.
    retry_at: Option<Instant>,
    /// Counts operations, each of which may have changed the packages.
    generation: u64,
}

/// What the interpreter reports, keyed by normalized package name.
struct Installed {
    python: String,
    packages: BTreeMap<String, (String, String)>,
    /// Names some installed package depends on.
    required: BTreeSet<String>,
}

#[derive(Deserialize)]
struct Probe {
    python: String,
    packages: BTreeMap<String, String>,
    required: Vec<String>,
}

#[derive(sqlx::FromRow)]
struct RequestedPackage {
    name: String,
    requirement: String,
}

async fn requested_packages(db: &PgPool) -> Result<Vec<RequestedPackage>, AppError> {
    sqlx::query_as::<_, RequestedPackage>("SELECT name, requirement FROM tts_python_packages ORDER BY name")
        .fetch_all(db)
        .await
        .db_error("Failed to list Python packages")
}

fn settings_unavailable(_: AppError) -> PythonError {
    PythonError("could not access the list of Python packages".to_owned())
}

/// PEP 503 name, the key packages are compared by.
fn normalize_name(name: &str) -> String {
    let mut normalized = String::with_capacity(name.len());
    for part in name.split(['-', '_', '.']).filter(|part| !part.is_empty()) {
        if !normalized.is_empty() {
            normalized.push('-');
        }
        normalized.push_str(&part.to_ascii_lowercase());
    }
    normalized
}

fn is_name(value: &str) -> bool {
    value.starts_with(|c: char| c.is_ascii_alphanumeric())
        && value.ends_with(|c: char| c.is_ascii_alphanumeric())
        && value.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn is_specifier(value: &str) -> bool {
    ["~=", "==", "!=", "<=", ">=", "<", ">"]
        .iter()
        .find_map(|operator| value.strip_prefix(operator))
        .is_some_and(|version| {
            version.starts_with(|c: char| c.is_ascii_alphanumeric())
                && version
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '*' | '+' | '!' | '-' | '_'))
        })
}

/// Accepts `name[extra,...]` followed by version specifiers and nothing else:
/// no options, URLs, paths, markers or inner whitespace. Returns the
/// normalized name.
fn parse_requirement(requirement: &str) -> Option<String> {
    if requirement.len() > 200 {
        return None;
    }
    let name_end = requirement.find(['[', '~', '=', '!', '<', '>']).unwrap_or(requirement.len());
    let (name, mut rest) = requirement.split_at(name_end);
    if !is_name(name) {
        return None;
    }
    if let Some(after) = rest.strip_prefix('[') {
        let (extras, specifiers) = after.split_once(']')?;
        if !extras.split(',').all(is_name) {
            return None;
        }
        rest = specifiers;
    }
    (rest.is_empty() || rest.split(',').all(is_specifier)).then(|| normalize_name(name))
}

/// The last lines of a failed pip or venv run that say what went wrong.
fn pip_error(output: &str) -> String {
    let lines: Vec<&str> = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !["[notice]", "note:", "hint:", "╰─>"].iter().any(|noise| line.starts_with(noise)))
        .collect();
    tail(&lines[lines.len().saturating_sub(4)..].join("\n")).to_owned()
}

fn tail(text: &str) -> &str {
    let text = text.trim();
    match text.char_indices().rev().nth(MESSAGE_CHARS - 1) {
        Some((start, _)) => &text[start..],
        None => text,
    }
}

impl PythonEnv {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            inner: Arc::new(Inner {
                dir,
                operation: Arc::default(),
                state: Mutex::new(State {
                    phase: PythonState::Missing,
                    error: None,
                    installed: None,
                    inspected: false,
                    usable: false,
                    retry_at: None,
                    generation: 0,
                }),
            }),
        }
    }

    /// Creates the environment when missing and installs the built-in and
    /// requested libraries. Single-flight; a no-op when everything is there.
    /// After a failure further calls report it for a minute before retrying.
    pub async fn ensure(&self, db: &PgPool) -> Result<(), PythonError> {
        if self.inner.state().usable {
            return Ok(());
        }
        let guard = self.inner.operation.clone().lock_owned().await;
        {
            let state = self.inner.state();
            if state.usable {
                return Ok(());
            }
            if state.retry_at.is_some_and(|at| at > Instant::now()) {
                return Err(PythonError(state.error.clone().unwrap_or_default()));
            }
        }
        // A task of its own: a caller that gives up must not interrupt pip.
        self.inner
            .start(guard, self.inner.clone().build(db.clone()))
            .await
            .unwrap_or_else(|error| Err(PythonError(error.to_string())))
    }

    /// Builds or repairs the environment in the background, without the
    /// back-off of [`Self::ensure`].
    pub async fn setup(self: &Arc<Self>, db: &PgPool) -> Result<(), AppError> {
        let guard = self.inner.begin()?;
        self.inner.start(guard, self.inner.clone().build(db.clone()));
        Ok(())
    }

    pub async fn status(&self, db: &PgPool) -> Result<PythonStatus, AppError> {
        let requested = requested_packages(db).await?;
        self.inner.inspect_once().await;

        let state = self.inner.state();
        let requested: BTreeSet<String> = requested.into_iter().map(|package| package.name).collect();
        let builtins: BTreeSet<String> = BUILTINS.into_iter().map(normalize_name).collect();
        let packages = builtins
            .iter()
            .chain(requested.difference(&builtins))
            .filter_map(|key| {
                let installed = state.installed.as_ref().and_then(|installed| installed.packages.get(key));
                let is_requested = requested.contains(key);
                let (name, version) = match installed {
                    Some(package) => package.clone(),
                    None if is_requested => (key.clone(), String::new()),
                    None => return None,
                };
                Some(PythonPackage {
                    name,
                    version,
                    builtin: builtins.contains(key),
                    requested: is_requested,
                })
            })
            .collect();
        Ok(PythonStatus {
            state: state.phase,
            python_version: state.installed.as_ref().map(|installed| installed.python.clone()),
            packages,
            error: state.error.clone(),
        })
    }

    /// Validates the requirement and runs pip in the background. The
    /// requirement is stored once pip succeeded.
    pub async fn install(self: &Arc<Self>, db: &PgPool, requirement: &str) -> Result<(), AppError> {
        let requirement = requirement.trim().to_owned();
        let name = parse_requirement(&requirement).ok_or_else(|| {
            AppError::bad_request("Expected a package name with optional extras and version specifiers".to_owned())
                .with_code("TTS_PACKAGE_INVALID")
        })?;
        let guard = self.inner.begin()?;
        let (inner, db) = (self.inner.clone(), db.clone());
        self.inner.start(guard, async move {
            inner
                .build_base(&requested_packages(&db).await.map_err(settings_unavailable)?)
                .await?;
            inner.pip(&["install", "--upgrade"], &[&requirement]).await?;
            sqlx::query(
                "INSERT INTO tts_python_packages (name, requirement) VALUES ($1, $2)
                 ON CONFLICT (name) DO UPDATE SET requirement = EXCLUDED.requirement",
            )
            .bind(&name)
            .bind(&requirement)
            .execute(&db)
            .await
            .db_error("Failed to store Python package")
            .map_err(settings_unavailable)?;
            Ok(())
        });
        Ok(())
    }

    pub async fn uninstall(self: &Arc<Self>, db: &PgPool, name: &str) -> Result<(), AppError> {
        let name = normalize_name(name);
        if BUILTINS.into_iter().any(|builtin| normalize_name(builtin) == name) {
            return Err(AppError::conflict("Built-in packages cannot be removed".to_owned()).with_code("TTS_PACKAGE_BUILTIN"));
        }
        if !requested_packages(db).await?.iter().any(|package| package.name == name) {
            return Err(AppError::not_found("Python package not found".to_owned()));
        }
        let guard = self.inner.begin()?;
        let (inner, db) = (self.inner.clone(), db.clone());
        self.inner.start(guard, async move {
            // A library others depend on only stops being requested.
            let removable = inner
                .inspect()
                .await
                .is_some_and(|installed| installed.packages.contains_key(&name) && !installed.required.contains(&name));
            if removable {
                inner.pip(&["uninstall", "--yes"], &[&name]).await?;
            }
            sqlx::query("DELETE FROM tts_python_packages WHERE name = $1")
                .bind(&name)
                .execute(&db)
                .await
                .db_error("Failed to delete Python package")
                .map_err(settings_unavailable)?;
            Ok(())
        });
        Ok(())
    }

    /// Runs a user script with the context as the global `context`; its
    /// standard output is the text to speak. Needs a preceding `ensure`.
    pub async fn run_script(&self, script: &str, context: &serde_json::Value, timeout: Duration) -> Result<String, PythonError> {
        let input = json!({ "script": script, "context": context });
        let output = self
            .inner
            .python(&["-c", RUNNER], Some(&input), timeout, SCRIPT_OUTPUT_LIMIT)
            .await
            .map_err(|error| PythonError(format!("the script {error}")))?;
        let text = String::from_utf8_lossy(&output);
        let text = text.trim();
        if text.is_empty() {
            return Err(PythonError("the script printed no text".to_owned()));
        }
        Ok(text.to_owned())
    }

    /// Whether the built-in libraries can be used right now, without
    /// installing anything. Looks at the disk only once.
    pub(crate) async fn is_ready(&self) -> bool {
        self.inner.inspect_once().await;
        let state = self.inner.state();
        state.usable || state.phase == PythonState::Ready
    }

    /// Changes whenever the installed packages may have changed, so a
    /// long-lived process knows it is stale.
    pub(crate) fn generation(&self) -> u64 {
        self.inner.state().generation
    }

    /// The isolated interpreter for a long-lived helper, with a cleared
    /// environment and a process group of its own; pair the child with a
    /// [`ProcessGroup`]. Arguments and stdio are up to the caller.
    pub(crate) fn command(&self) -> tokio::process::Command {
        let mut command = self.inner.command(self.inner.interpreter().as_os_str(), &self.inner.dir);
        command.args(ISOLATED);
        command
    }

    /// Runs trusted helper code with `input` as JSON on stdin and returns raw
    /// standard output. Needs a preceding `ensure`.
    pub(crate) async fn run_helper(&self, code: &str, input: &serde_json::Value, timeout: Duration) -> Result<Vec<u8>, PythonError> {
        self.inner
            .python(&["-c", code], Some(input), timeout, HELPER_OUTPUT_LIMIT)
            .await
            .map_err(|error| PythonError(format!("the Python helper {error}")))
    }
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn begin(&self) -> Result<OwnedMutexGuard<()>, AppError> {
        self.operation
            .clone()
            .try_lock_owned()
            .map_err(|_| AppError::conflict("Another Python operation is running".to_owned()).with_code("TTS_PYTHON_BUSY"))
    }

    /// Runs `work` as the current operation and records how it left the
    /// environment. Succeeds whenever the built-in libraries are in place.
    fn start(
        self: &Arc<Self>,
        guard: OwnedMutexGuard<()>,
        work: impl Future<Output = Result<(), PythonError>> + Send + 'static,
    ) -> JoinHandle<Result<(), PythonError>> {
        {
            let mut state = self.state();
            state.phase = PythonState::Installing;
            state.error = None;
            state.usable = false;
        }
        let inner = self.clone();
        tokio::spawn(async move {
            let _guard = guard;
            let error = work.await.err().map(|error| error.0);
            let installed = inner.inspect().await;
            let usable = installed.as_ref().is_some_and(Installed::has_builtins);
            let error = error.or_else(|| (!usable).then(|| "the Python environment is incomplete".to_owned()));
            if let Some(error) = &error {
                tracing::warn!(%error, "Python environment operation failed");
            }

            let mut state = inner.state();
            state.phase = if error.is_some() { PythonState::Failed } else { PythonState::Ready };
            state.installed = installed;
            state.inspected = true;
            state.usable = usable;
            state.generation += 1;
            state.retry_at = (!usable).then(|| Instant::now() + RETRY_AFTER);
            state.error = error.clone();
            if usable {
                Ok(())
            } else {
                Err(PythonError(error.unwrap_or_default()))
            }
        })
    }

    async fn build(self: Arc<Self>, db: PgPool) -> Result<(), PythonError> {
        let requested = requested_packages(&db).await.map_err(settings_unavailable)?;
        let installed = self.build_base(&requested).await?;
        let missing: Vec<&str> = requested
            .iter()
            .filter(|package| !installed.packages.contains_key(&package.name))
            .map(|package| package.requirement.as_str())
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        self.pip(&["install"], &missing).await
    }

    /// Creates the virtualenv if needed and installs missing built-ins, in
    /// the version requested in the panel if there is one.
    async fn build_base(&self, requested: &[RequestedPackage]) -> Result<Installed, PythonError> {
        let installed = match self.inspect().await {
            Some(installed) => installed,
            None => {
                self.create().await?;
                self.inspect()
                    .await
                    .ok_or_else(|| PythonError("the new Python environment does not work".to_owned()))?
            }
        };
        let missing: Vec<&str> = BUILTINS
            .into_iter()
            .filter_map(|builtin| {
                let name = normalize_name(builtin);
                if installed.packages.contains_key(&name) {
                    return None;
                }
                let pinned = requested.iter().find(|package| package.name == name);
                Some(pinned.map_or(builtin, |package| package.requirement.as_str()))
            })
            .collect();
        if missing.is_empty() {
            return Ok(installed);
        }
        self.pip(&["install"], &missing).await?;
        self.inspect()
            .await
            .ok_or_else(|| PythonError("the Python environment is incomplete".to_owned()))
    }

    async fn create(&self) -> Result<(), PythonError> {
        let io_error = |error: std::io::Error| PythonError(format!("could not prepare the Python environment directory: {error}"));
        match tokio::fs::remove_dir_all(&self.dir).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(io_error(error)),
            _ => {}
        }
        let args = [OsStr::new("-m"), OsStr::new("venv"), self.dir.as_os_str()];
        self.run(OsStr::new("python3"), &args, None, VENV_TIMEOUT, HELPER_OUTPUT_LIMIT)
            .await
            .map_err(|error| match error {
                RunError::NotFound => PythonError("python3 is not installed on the server".to_owned()),
                error => PythonError(format!("python3 -m venv {}", error.pip_message())),
            })?;
        tokio::fs::write(self.dir.join(MARKER), b"").await.map_err(io_error)
    }

    async fn pip(&self, command: &[&str], packages: &[&str]) -> Result<(), PythonError> {
        let marker = self.dir.join(MARKER);
        let marker_error = |error: std::io::Error| PythonError(format!("could not update the Python environment: {error}"));
        let mut args = vec!["-m", "pip", "--no-input", "--disable-pip-version-check", "--no-cache-dir"];
        args.extend(command);
        args.push("--");
        args.extend(packages);

        tokio::fs::remove_file(&marker).await.map_err(marker_error)?;
        let result = self.python(&args, None, PIP_TIMEOUT, HELPER_OUTPUT_LIMIT).await;
        // pip rolls back when it fails by itself, not when it gets killed.
        if matches!(result, Ok(_) | Err(RunError::Failed { .. })) {
            tokio::fs::write(&marker, b"").await.map_err(marker_error)?;
        }
        result
            .map(drop)
            .map_err(|error| PythonError(format!("pip {}", error.pip_message())))
    }

    /// Looks at a directory this process has not touched yet.
    async fn inspect_once(&self) {
        let pending = |state: &State| !state.inspected && state.phase == PythonState::Missing;
        if !pending(&self.state()) {
            return;
        }
        let installed = self.inspect().await;
        let mut state = self.state();
        if pending(&state) {
            state.inspected = true;
            if installed.as_ref().is_some_and(Installed::has_builtins) {
                state.phase = PythonState::Ready;
            }
            state.installed = installed;
        }
    }

    /// `None` when there is no working environment: never created, abandoned
    /// halfway, or built for an interpreter that is gone. A different Python
    /// version behind the same path no longer sees pip.
    async fn inspect(&self) -> Option<Installed> {
        if !tokio::fs::try_exists(self.dir.join(MARKER)).await.unwrap_or(false) {
            return None;
        }
        let output = self
            .python(&["-c", PROBE], None, PROBE_TIMEOUT, HELPER_OUTPUT_LIMIT)
            .await
            .inspect_err(|error| tracing::warn!("Python environment is unusable: the interpreter {error}"))
            .ok()?;
        let probe: Probe = serde_json::from_slice(&output).ok()?;
        let installed = Installed {
            python: probe.python,
            packages: probe
                .packages
                .into_iter()
                .map(|(name, version)| (normalize_name(&name), (name, version)))
                .collect(),
            required: probe.required.iter().map(|name| normalize_name(name)).collect(),
        };
        installed.packages.contains_key("pip").then_some(installed)
    }

    /// Runs the interpreter of the virtualenv, isolated from the working
    /// directory and user site-packages.
    async fn python(
        &self,
        args: &[&str],
        input: Option<&serde_json::Value>,
        timeout: Duration,
        output_limit: usize,
    ) -> Result<Vec<u8>, RunError> {
        let args: Vec<&OsStr> = ISOLATED.iter().chain(args).map(OsStr::new).collect();
        self.run(self.interpreter().as_os_str(), &args, input, timeout, output_limit).await
    }

    fn interpreter(&self) -> PathBuf {
        self.dir.join("bin/python")
    }

    /// Passes on nothing but `PATH` and the time zone: the server's own
    /// variables hold secrets.
    fn command(&self, program: &OsStr, home: &Path) -> tokio::process::Command {
        let mut path = OsString::from(self.dir.join("bin"));
        if let Some(inherited) = std::env::var_os("PATH") {
            path.push(":");
            path.push(inherited);
        }
        let mut command = tokio::process::Command::new(program);
        command
            .env_clear()
            .env("PATH", path)
            .env("HOME", home)
            .env("TMPDIR", home)
            .env("LANG", "C.UTF-8")
            .env("PYTHONIOENCODING", "utf-8")
            .current_dir(home)
            .process_group(0)
            .kill_on_drop(true);
        if let Some(zone) = std::env::var_os("TZ") {
            command.env("TZ", zone);
        }
        command
    }

    /// Runs a program in its own process group with a cleared environment and
    /// a throwaway working directory. Nothing it started outlives the call,
    /// also when the future is dropped.
    async fn run(
        &self,
        program: &OsStr,
        args: &[&OsStr],
        input: Option<&serde_json::Value>,
        timeout: Duration,
        output_limit: usize,
    ) -> Result<Vec<u8>, RunError> {
        let work_dir = WorkDir::create().map_err(RunError::Io)?;
        let mut command = self.command(program, &work_dir.0);
        command
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => RunError::NotFound,
            _ => RunError::Io(error),
        })?;
        let group = ProcessGroup::of(&child);
        let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());

        let feed = async {
            if let (Some(mut stdin), Some(input)) = (stdin, input) {
                // A child that exits without reading its input is not an error.
                let _ = stdin.write_all(input.to_string().as_bytes()).await;
            }
            Ok(())
        };
        let exit = async {
            let status = child.wait().await.map_err(RunError::Io)?;
            // Leftover background processes would keep the pipes open.
            drop(group);
            Ok(status)
        };
        let work = async { tokio::try_join!(feed, read_limited(stdout, output_limit), read_tail(stderr), exit) };
        let ((), stdout, stderr, status) = tokio::time::timeout(timeout, work)
            .await
            .map_err(|_| RunError::TimedOut(timeout))??;
        if status.success() {
            return Ok(stdout);
        }
        // venv prints its errors to standard output.
        let output = if stderr.trim_ascii().is_empty() { &stdout } else { &stderr };
        Err(RunError::Failed {
            status,
            output: String::from_utf8_lossy(output).into_owned(),
        })
    }
}

impl Installed {
    fn has_builtins(&self) -> bool {
        BUILTINS.into_iter().all(|name| self.packages.contains_key(&normalize_name(name)))
    }
}

/// Phrased to follow a subject: "the script timed out after 30 s".
enum RunError {
    NotFound,
    Io(std::io::Error),
    TimedOut(Duration),
    OutputLimit(usize),
    Failed { status: std::process::ExitStatus, output: String },
}

impl RunError {
    fn pip_message(&self) -> String {
        match self {
            Self::Failed { output, .. } if !output.trim().is_empty() => format!("failed: {}", pip_error(output)),
            error => error.to_string(),
        }
    }
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("cannot run: the Python environment is not installed"),
            Self::Io(error) => write!(f, "could not be run: {error}"),
            Self::TimedOut(timeout) => write!(f, "timed out after {} s", timeout.as_secs_f32()),
            Self::OutputLimit(limit) => write!(f, "printed more than {} KiB", limit / 1024),
            Self::Failed { status, output } if output.trim().is_empty() => write!(f, "failed ({status})"),
            Self::Failed { output, .. } => write!(f, "failed: {}", tail(output)),
        }
    }
}

async fn read_limited(pipe: Option<impl AsyncRead + Unpin>, limit: usize) -> Result<Vec<u8>, RunError> {
    let mut output = Vec::new();
    if let Some(pipe) = pipe {
        pipe.take(limit as u64 + 1).read_to_end(&mut output).await.map_err(RunError::Io)?;
    }
    if output.len() > limit {
        return Err(RunError::OutputLimit(limit));
    }
    Ok(output)
}

/// Drains the pipe and keeps its end.
async fn read_tail(pipe: Option<impl AsyncRead + Unpin>) -> Result<Vec<u8>, RunError> {
    let mut output = Vec::new();
    if let Some(mut pipe) = pipe {
        while pipe.read_buf(&mut output).await.map_err(RunError::Io)? > 0 {
            if output.len() > 2 * STDERR_LIMIT {
                output.drain(..output.len() - STDERR_LIMIT);
            }
        }
    }
    Ok(output)
}

/// Kills every process of the group when dropped.
pub(crate) struct ProcessGroup(Option<libc::pid_t>);

impl ProcessGroup {
    /// The child must have been started with `process_group(0)`.
    pub(crate) fn of(child: &tokio::process::Child) -> Self {
        Self(child.id().and_then(|pid| pid.try_into().ok()))
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        if let Some(pgid) = self.0 {
            // SAFETY: kill(2) takes plain integers. The child was spawned with
            // process_group(0), so its pid names a group of its own.
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
    }
}

struct WorkDir(PathBuf);

impl WorkDir {
    fn create() -> std::io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let path = std::env::temp_dir().join(format!("surcast-tts-{}", uuid::Uuid::new_v4()));
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Builds an environment that passes for complete without the network: the
/// built-ins exist as metadata only, `modules` provide the code.
#[cfg(test)]
pub(crate) fn fake_environment(dir: &Path, modules: &[(&str, &str)]) {
    let status = std::process::Command::new("python3")
        .args(["-m", "venv", "--without-pip"])
        .arg(dir)
        .status()
        .expect("python3 is required by the TTS tests");
    assert!(status.success());
    let lib = std::fs::read_dir(dir.join("lib")).unwrap().next().unwrap().unwrap().path();
    let site = lib.join("site-packages");
    for name in BUILTINS.into_iter().chain(["pip"]) {
        let info = site.join(format!("{}-1.0.dist-info", name.replace('-', "_")));
        std::fs::create_dir(&info).unwrap();
        std::fs::write(
            info.join("METADATA"),
            format!("Metadata-Version: 2.1\nName: {name}\nVersion: 1.0\n"),
        )
        .unwrap();
    }
    for (name, code) in modules {
        std::fs::write(site.join(format!("{name}.py")), code).unwrap();
    }
    std::fs::write(dir.join(MARKER), b"").unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIMEOUT: Duration = Duration::from_secs(20);

    fn environment() -> (tempfile::TempDir, PythonEnv) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("python");
        fake_environment(&path, &[]);
        (dir, PythonEnv::new(path))
    }

    #[test]
    fn requirements_are_names_with_extras_and_versions_only() {
        for (requirement, name) in [
            ("feedparser", "feedparser"),
            ("lxml[html5]>=5,<6", "lxml"),
            ("Foo__Bar.baz~=1.2", "foo-bar-baz"),
            ("requests[socks,use_chardet_on_py3]==2.*", "requests"),
            ("a!=1.0.post1", "a"),
        ] {
            assert_eq!(parse_requirement(requirement).as_deref(), Some(name), "{requirement}");
        }
        for requirement in [
            "",
            "-r/etc/passwd",
            "--index-url=http://evil",
            "git+https://example.com/x.git",
            "https://example.com/x.whl",
            "pkg@https://example.com/x.whl",
            "pkg @ file:///tmp/x",
            "./local",
            "/abs/path",
            "..",
            "dir/pkg",
            "pkg;python_version>'3'",
            "pkg>=1;os_name=='posix'",
            "pkg --pre",
            "pkg\n--pre",
            "pkg\tother",
            "pkg\u{a0}>=1",
            "pkg>=1 <2",
            "pkg>=",
            "pkg>=1,",
            "pkg===1",
            "pkg[",
            "pkg[]",
            "pkg[a]b",
            "pkg-",
            "pakiet-ż",
        ] {
            assert_eq!(parse_requirement(requirement), None, "{requirement:?}");
        }
    }

    #[tokio::test]
    async fn script_prints_text_from_the_context() {
        let (_dir, python) = environment();
        let script = "import sys\nassert __name__ == '__main__'\nprint('Teraz', context['next']['title'])\nprint('noise', file=sys.stderr)";
        let text = python
            .run_script(script, &json!({ "next": { "title": "Żółć" } }), TIMEOUT)
            .await
            .unwrap();
        assert_eq!(text, "Teraz Żółć");
    }

    #[tokio::test]
    async fn script_errors_name_the_line_of_the_script() {
        let (_dir, python) = environment();
        for (script, expected) in [
            (
                "import json\n\njson.loads('{')\n",
                "the script failed: line 3: JSONDecodeError: Expecting property name enclosed in double quotes: line 1 column 2 (char 1)",
            ),
            (
                "def title():\n    return context['next']\n\nprint(title())",
                "the script failed: line 2: KeyError: 'next'",
            ),
            ("x = 1\nif x\n    pass", "the script failed: line 2: SyntaxError: expected ':'"),
            ("import sys\nsys.exit('no news today')", "the script failed: no news today"),
            ("x = 1", "the script printed no text"),
        ] {
            let error = python.run_script(script, &json!({}), TIMEOUT).await.unwrap_err();
            assert_eq!(error.0, expected);
        }
    }

    #[tokio::test]
    async fn timeout_kills_processes_started_by_the_script() {
        let (dir, python) = environment();
        let pid_file = dir.path().join("pid");
        let script = format!(
            "import subprocess, time\nchild = subprocess.Popen(['sleep', '60'])\nopen({pid_file:?}, 'w').write(str(child.pid))\ntime.sleep(60)"
        );
        let error = python.run_script(&script, &json!({}), Duration::from_secs(2)).await.unwrap_err();
        assert_eq!(error.0, "the script timed out after 2 s");

        let pid = std::fs::read_to_string(pid_file).unwrap();
        // Reaping the orphan is up to init, so a zombie counts as dead.
        let alive = || std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| !stat.contains(") Z "));
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive() {
            assert!(Instant::now() < deadline, "process {pid} outlived the script");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test]
    async fn a_background_process_does_not_delay_a_finished_script() {
        let (_dir, python) = environment();
        let script = "import subprocess\nsubprocess.Popen(['sleep', '60'])\nprint('done')";
        assert_eq!(python.run_script(script, &json!({}), TIMEOUT).await.unwrap(), "done");
    }

    #[tokio::test]
    async fn script_sees_neither_the_server_environment_nor_its_directory() {
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
        let (_dir, python) = environment();
        let script = "import json, os\nprint(json.dumps([sorted(os.environ), os.getcwd(), os.environ['HOME'], os.listdir()]))";
        let text = python.run_script(script, &json!({}), TIMEOUT).await.unwrap();
        let (names, cwd, home, files): (Vec<String>, PathBuf, PathBuf, Vec<String>) = serde_json::from_str(&text).unwrap();
        let allowed = ["HOME", "LANG", "LC_CTYPE", "PATH", "PYTHONIOENCODING", "TMPDIR", "TZ"];
        assert!(names.iter().all(|name| allowed.contains(&name.as_str())), "{names:?}");
        assert_eq!(cwd, home);
        assert!(files.is_empty());
        assert!(!home.exists(), "the working directory must be removed");
    }

    #[tokio::test]
    async fn endless_output_is_cut_off() {
        let (_dir, python) = environment();
        let error = python
            .run_script("while True:\n    print('x' * 1000)", &json!({}), TIMEOUT)
            .await
            .unwrap_err();
        assert_eq!(error.0, "the script printed more than 64 KiB");
    }

    #[tokio::test]
    async fn abandoned_and_orphaned_environments_are_not_trusted() {
        let (dir, python) = environment();
        assert!(python.inner.inspect().await.is_some());

        let root = dir.path().join("python");
        std::fs::remove_file(root.join(MARKER)).unwrap();
        assert!(python.inner.inspect().await.is_none(), "killed while installing");

        std::fs::write(root.join(MARKER), b"").unwrap();
        std::fs::remove_file(root.join("bin/python")).unwrap();
        std::os::unix::fs::symlink("/nonexistent/python3", root.join("bin/python")).unwrap();
        assert!(python.inner.inspect().await.is_none(), "interpreter is gone");
    }
}
