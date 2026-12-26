//! Suggestions for the Python template editor, computed by Jedi in a process
//! that stays warm between keystrokes. Jedi only analyses scripts; nothing in
//! here runs them.
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::Json;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tokio::task::JoinSet;

use super::python::{ProcessGroup, PythonEnv};
use super::{template, TtsService};
use crate::errors::AppError;

const MAX_CODE_BYTES: usize = 100_000;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const IDLE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const REPLY_LIMIT: u64 = 8 * 1024 * 1024;

/// Reads one JSON request per line and answers each with one line. The only
/// argument is a sample context; as the first line of every analysed script it
/// tells Jedi the shape of `context`.
const HELPER: &str = r##"
import json, os, re, sys, time, warnings

# Whatever a library prints must not end up between the replies.
replies = os.fdopen(os.dup(1), "w", encoding="utf-8")
os.dup2(2, 1)
sys.stdout = sys.stderr

import jedi

warnings.simplefilter("ignore")
jedi.settings.dynamic_params_for_other_modules = False
PROJECT = jedi.Project(sys.prefix, smart_sys_path=False)
CONTEXT = "context = " + repr(json.loads(sys.argv[1])) + "\n"
# Jedi loses the type of the elements in the real ones.
SHIMS = """def enumerate(items, start=0):
    for item in items: yield start, item
def sorted(items, **options): return items
"""
KEY = re.compile(r"""([A-Za-z_]\w*(?:\[[^][]*\]|\.get\([^()]*\))*)(?:\[|\.get\(\s*)(["'])(\w*)$""")
GET = re.compile(r"""\.get\(\s*(["']\w+["'])\s*(?:,[^()]*)?\)""")
STRING = re.compile(r""""(?:\\.|[^"\\])*"?|'(?:\\.|[^'\\])*'?""")
KINDS = {
    "module": "module", "namespace": "module", "class": "class", "function": "function",
    "property": "property", "param": "param", "keyword": "keyword",
}
MAX_ITEMS = 200
MAX_TEXT = 2000
MAX_DETAIL = 300
# Seconds a completion spends on details; what is left shows up without.
DETAIL_TIME = 0.3
details = {}


def units(text):
    """Length in UTF-16 code units, which the editor counts in."""
    return len(text.encode("utf-16-le")) // 2


def one_line(text):
    return " ".join(text.split())


def is_context(name):
    return name.name == "context" and name.module_name == "__main__" and name.line == 1


def describe(name):
    if is_context(name):
        return "context: dict"
    if name.type in ("function", "class"):
        signatures = [one_line(signature.to_string()) for signature in name.get_signatures()]
        return "\n".join(signatures) or one_line(name.description)
    if name.type in ("statement", "instance", "property"):
        types = sorted({value.name for value in name.infer()})
        return name.name + (": " + " | ".join(types) if types else "")
    return one_line(name.description).removeprefix("param ")


def detail(name, deadline):
    """Inferring these dominates long lists, so those of libraries are kept."""
    if name.type in ("module", "namespace", "keyword"):
        # Asking a module for its position would parse it.
        return one_line(name.description)
    key = (name.module_name, name.module_path, name.line, name.column, name.name)
    if key in details:
        return details[key]
    if time.monotonic() > deadline:
        return ""
    text = describe(name)[:MAX_DETAIL]
    if name.module_name != "__main__" and name.line is not None:
        if len(details) >= 10000:
            details.clear()
        details[key] = text
    return text


def script(code, preamble=CONTEXT):
    return jedi.Script(preamble + code, project=PROJECT)


def key_items(completions):
    items = {}
    for completion in completions:
        if completion.type != "string":
            continue
        literal = completion.name
        typed = len(literal) - len(completion.complete)
        # The opening quote stays when it is already there.
        start = 1 if typed and literal[0] in "\"'" else 0
        label = literal.strip("\"'")
        items[label] = {
            "label": label,
            "kind": "key",
            "insert_text": literal[start:],
            "replace_length": units(literal[start:typed]),
        }
    return list(items.values())


def simplified_keys(lines, line, before, after, match):
    """Jedi knows neither dict.get() nor quotes nested in an f-string: asks
    again with only the subscripted expression on the line."""
    expression, quote, prefix = match.groups()
    indent = before[:len(before) - len(before.lstrip())]
    last = GET.sub(r"[\1]", indent + expression) + "[" + quote + prefix
    code = "".join(GET.sub(r"[\1]", previous) + "\n" for previous in lines[:line - 1]) + last
    preamble = CONTEXT + SHIMS
    items = key_items(script(code, preamble).complete(preamble.count("\n") + line, len(last)))
    if after.startswith(quote):
        for item in items:
            item["insert_text"] = item["insert_text"].removesuffix(quote)
    return items


def complete(lines, line, column):
    before, after = lines[line - 1][:column], lines[line - 1][column:]
    if "#" in STRING.sub("", before):
        return {}
    completions = script("\n".join(lines)).complete(line + 1, column)
    items = key_items(completions)
    match = KEY.search(before)
    if match and not items:
        items = simplified_keys(lines, line, before, after, match)
    # Paths would list files of the server.
    names = [completion for completion in completions if completion.type not in ("string", "path")]
    names.sort(key=lambda name: (name.name.startswith("_"), name.name.startswith("__")))
    items = items[:MAX_ITEMS]
    deadline = time.monotonic() + DETAIL_TIME
    for name in names[:MAX_ITEMS - len(items)]:
        items.append({
            "label": name.name,
            "kind": KINDS.get(name.type, "variable"),
            "detail": detail(name, deadline),
            "documentation": "" if is_context(name) else name.docstring(raw=True)[:MAX_TEXT],
            "insert_text": name.name,
            "replace_length": units(before[len(before) - name.get_completion_prefix_length():]),
        })
    return {"items": items}


def hover(lines, line, column):
    texts = []
    for name in script("\n".join(lines)).help(line + 1, column):
        # Operators come with whole chapters of the language reference.
        if name.name.isidentifier():
            documentation = "" if is_context(name) else name.docstring(raw=True)
            texts.append((describe(name) + "\n\n" + documentation).strip())
    return {"hover": "\n\n".join(texts)[:MAX_TEXT] or None}


def signature(lines, line, column):
    found = script("\n".join(lines)).get_signatures(line + 1, column)
    active = 0
    if found:
        # Past the last parameter none is active.
        active = len(found[0].params) if found[0].index is None else found[0].index
    return {
        "signatures": [{
            "label": one_line(item.to_string()),
            "documentation": item.docstring(raw=True)[:MAX_TEXT],
            "parameters": [one_line(param.to_string()) for param in item.params],
        } for item in found],
        "active_parameter": active,
    }


def check(lines):
    """Compiles without running, exactly like the script runner does."""
    try:
        compile("\n".join(lines), "<script>", "exec", dont_inherit=True)
        return {}
    except SyntaxError as error:
        message, line, offset = error.msg, error.lineno or 1, error.offset or 1
        end_line, end_offset = error.end_lineno or line, error.end_offset or 0
        in_bytes = error.text is None
    except (ValueError, MemoryError, RecursionError) as error:
        message, line, offset, end_line, end_offset, in_bytes = str(error), 1, 1, 1, 0, False

    def position(line, offset):
        line = min(max(line, 1), len(lines))
        text, index = lines[line - 1], max(offset, 1) - 1
        # Errors found after parsing carry offsets into the UTF-8 text.
        before = text.encode()[:index].decode(errors="ignore") if in_bytes else text[:index]
        return line, units(before) + 1

    start = position(line, offset)
    end = position(end_line, end_offset)
    if end <= start:
        end = start[0], start[1] + 1
    return {"problems": [{
        "line": start[0], "column": start[1], "end_line": end[0], "end_column": end[1], "message": message,
    }]}


def answer(request):
    lines = re.split(r"\r\n|\r|\n", request["code"])
    if request["action"] == "check":
        return check(lines)
    line = min(max(request["line"], 1), len(lines))
    text = lines[line - 1].encode("utf-16-le")[:2 * max(request["column"] - 1, 0)]
    column = len(text.decode("utf-16-le", "ignore"))
    return {"complete": complete, "hover": hover, "signature": signature}[request["action"]](lines, line, column)


for request in sys.stdin:
    request = json.loads(request)
    reply = {"id": request["id"]}
    try:
        reply["result"] = answer(request)
    except Exception as error:
        reply["error"] = f"{type(error).__name__}: {error}"
    print(json.dumps(reply), file=replies, flush=True)
"##;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssistAction {
    Complete,
    Hover,
    Signature,
    Check,
}

/// `line` and `column` are 1-based, columns count UTF-16 code units.
#[derive(Debug, Serialize, Deserialize)]
pub struct AssistRequest {
    pub action: AssistAction,
    pub code: String,
    #[serde(default)]
    pub line: u32,
    #[serde(default)]
    pub column: u32,
}

/// Fields that do not belong to the requested action stay empty.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AssistResponse {
    /// False while the Python environment is not ready.
    pub available: bool,
    pub items: Vec<CompletionItem>,
    pub hover: Option<String>,
    pub signatures: Vec<SignatureItem>,
    pub active_parameter: u32,
    pub problems: Vec<Problem>,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CompletionItem {
    pub label: String,
    pub kind: String,
    pub detail: String,
    pub documentation: String,
    pub insert_text: String,
    /// Characters before the cursor that `insert_text` replaces.
    pub replace_length: u32,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct SignatureItem {
    pub label: String,
    pub documentation: String,
    pub parameters: Vec<String>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Problem {
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
    pub message: String,
}

#[derive(Serialize)]
struct Call<'a> {
    id: u64,
    #[serde(flatten)]
    request: &'a AssistRequest,
}

#[derive(Deserialize)]
struct Reply {
    id: u64,
    result: Option<AssistResponse>,
    error: Option<String>,
}

pub async fn assist(State(tts): State<Arc<TtsService>>, Json(request): Json<AssistRequest>) -> Result<Json<AssistResponse>, AppError> {
    if request.code.len() > MAX_CODE_BYTES {
        return Err(AppError::bad_request("code must not exceed 100 kB".to_owned()).with_code("TTS_TEMPLATE_INVALID"));
    }
    Ok(Json(tts.assistant.answer(&tts.python, request).await))
}

/// Owns the helper process: started on first use, replaced when the installed
/// packages change or it misbehaves, stopped when nobody edits.
pub(crate) struct Assistant {
    helper: &'static str,
    timeout: Duration,
    idle: Duration,
    /// Locked for the length of a request, which serializes them.
    process: Arc<Mutex<Option<Process>>>,
}

struct Process {
    // Dropped first: the group is addressed by the pid of the child.
    _group: ProcessGroup,
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    generation: u64,
    last_id: u64,
    /// The task stopping this process unless another request comes first.
    expiry: JoinSet<()>,
}

impl Default for Assistant {
    fn default() -> Self {
        Self {
            helper: HELPER,
            timeout: REQUEST_TIMEOUT,
            idle: IDLE_TIMEOUT,
            process: Arc::default(),
        }
    }
}

impl Assistant {
    /// Never fails: without a usable helper the answer is empty.
    pub(crate) async fn answer(&self, python: &PythonEnv, request: AssistRequest) -> AssistResponse {
        let mut slot = self.process.clone().lock_owned().await;
        if !python.is_ready().await {
            *slot = None;
            return AssistResponse::default();
        }
        let empty = || AssistResponse {
            available: true,
            ..AssistResponse::default()
        };
        let generation = python.generation();
        let mut process = match slot.take().filter(|process| process.generation == generation) {
            Some(process) => process,
            None => match Process::spawn(python.command(), self.helper, generation) {
                Ok(process) => process,
                Err(error) => {
                    tracing::warn!(%error, "Could not start the Python editor assistant");
                    return empty();
                }
            },
        };
        process.expiry.abort_all();

        // A task of its own: an abandoned HTTP request must not leave its
        // reply in the pipe for the next one.
        let (timeout, idle, shared) = (self.timeout, self.idle, Arc::downgrade(&self.process));
        let exchange = tokio::spawn(async move {
            let reply = tokio::time::timeout(timeout, process.exchange(&request))
                .await
                .unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into()))
                .inspect_err(|error| tracing::warn!(%error, "Python editor assistant stopped"))
                .ok()?;
            process.expiry.spawn(async move {
                tokio::time::sleep(idle).await;
                if let Some(slot) = shared.upgrade() {
                    slot.lock().await.take();
                }
            });
            *slot = Some(process);
            if let Some(error) = reply.error {
                tracing::debug!(error, action = ?request.action, "Jedi failed");
            }
            reply.result
        });
        match exchange.await {
            Ok(Some(response)) => AssistResponse {
                available: true,
                ..response
            },
            _ => empty(),
        }
    }
}

impl Process {
    fn spawn(mut command: Command, helper: &str, generation: u64) -> std::io::Result<Self> {
        let context = template::context_json(&template::sample_context(), "en");
        let mut child = command
            .arg("-c")
            .arg(helper)
            .arg(context.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let group = ProcessGroup::of(&child);
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        };
        Ok(Self {
            _group: group,
            _child: child,
            stdin,
            stdout: BufReader::new(stdout),
            generation,
            last_id: 0,
            expiry: JoinSet::new(),
        })
    }

    /// After an error or when interrupted the pipes are out of step and the
    /// process has to go.
    async fn exchange(&mut self, request: &AssistRequest) -> std::io::Result<Reply> {
        self.last_id += 1;
        let mut line = serde_json::to_vec(&Call { id: self.last_id, request })?;
        line.push(b'\n');
        self.stdin.write_all(&line).await?;

        line.clear();
        (&mut self.stdout).take(REPLY_LIMIT).read_until(b'\n', &mut line).await?;
        let reply: Reply = serde_json::from_slice(&line)?;
        if reply.id != self.last_id {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use serde_json::json;

    use super::super::python::fake_environment;
    use super::*;

    /// Answers with its pid and the code, unless the code asks for trouble.
    const FAKE_HELPER: &str = r#"
import json, os, sys, time
for line in sys.stdin:
    request = json.loads(line)
    code, reply_id = request["code"], request["id"]
    if code == "hang":
        time.sleep(60)
    elif code == "crash":
        os._exit(1)
    elif code == "garbage":
        print("not json", flush=True)
        continue
    elif code == "stale":
        reply_id -= 1
    elif code == "slow":
        time.sleep(0.5)
    print(json.dumps({"id": reply_id, "result": {"hover": f"{os.getpid()} {code}"}}), flush=True)
"#;

    /// Enough of Jedi for the actions that do not need it.
    const FAKE_JEDI: &str = "print('noise')\nclass settings: pass\ndef Project(*args, **options): pass";

    fn environment() -> (tempfile::TempDir, PythonEnv) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("python");
        fake_environment(&path, &[("jedi", FAKE_JEDI)]);
        (dir, PythonEnv::new(path))
    }

    fn assistant() -> Assistant {
        Assistant {
            helper: FAKE_HELPER,
            ..Assistant::default()
        }
    }

    fn request(action: AssistAction, code: &str) -> AssistRequest {
        AssistRequest {
            action,
            code: code.to_owned(),
            line: 1,
            column: 1,
        }
    }

    /// The pid that answered `code`; panics on an answer to anything else.
    async fn pid(assistant: &Assistant, python: &PythonEnv, code: &str) -> u32 {
        let response = assistant.answer(python, request(AssistAction::Hover, code)).await;
        let hover = response.hover.expect("an answer");
        let (pid, echo) = hover.split_once(' ').unwrap();
        assert_eq!(echo, code);
        pid.parse().unwrap()
    }

    async fn wait_until_dead(pid: u32) {
        let alive = || std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| !stat.contains(") Z "));
        let deadline = Instant::now() + Duration::from_secs(10);
        while alive() {
            assert!(Instant::now() < deadline, "process {pid} is still there");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test]
    async fn a_missing_environment_is_reported_and_not_created() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("python");
        let response = assistant()
            .answer(&PythonEnv::new(path.clone()), request(AssistAction::Hover, "x"))
            .await;
        assert_eq!(response, AssistResponse::default());
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn a_misbehaving_process_is_replaced() {
        let (_dir, python) = environment();
        let mut assistant = assistant();
        let mut previous = pid(&assistant, &python, "first").await;
        assert_eq!(pid(&assistant, &python, "second").await, previous, "the process stays warm");

        for code in ["crash", "garbage", "stale", "hang"] {
            if code == "hang" {
                assistant.timeout = Duration::from_millis(300);
            }
            let response = assistant.answer(&python, request(AssistAction::Hover, code)).await;
            assert!(response.available, "{code}");
            assert_eq!(response.hover, None, "{code}");
            assistant.timeout = REQUEST_TIMEOUT;

            wait_until_dead(previous).await;
            let next = pid(&assistant, &python, "after").await;
            assert_ne!(next, previous, "{code}");
            previous = next;
        }
    }

    #[tokio::test]
    async fn a_cancelled_request_keeps_replies_in_step() {
        let (_dir, python) = environment();
        let assistant = assistant();
        let warm = pid(&assistant, &python, "first").await;
        let slow = assistant.answer(&python, request(AssistAction::Hover, "slow"));
        assert!(tokio::time::timeout(Duration::from_millis(100), slow).await.is_err());
        assert_eq!(pid(&assistant, &python, "next").await, warm);
    }

    #[tokio::test]
    async fn an_idle_process_is_stopped() {
        let (_dir, python) = environment();
        let mut assistant = assistant();
        assistant.idle = Duration::from_millis(50);
        wait_until_dead(pid(&assistant, &python, "x").await).await;
        pid(&assistant, &python, "y").await;
    }

    #[tokio::test]
    async fn a_package_operation_replaces_the_process() {
        let (_dir, python) = environment();
        let (assistant, python) = (assistant(), Arc::new(python));
        let before = pid(&assistant, &python, "x").await;

        // Without a database the operation fails, but the environment works.
        let db = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(50))
            .connect_lazy("postgres://localhost:1/none")
            .unwrap();
        let generation = python.generation();
        python.setup(&db).await.unwrap();
        while python.generation() == generation {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_ne!(pid(&assistant, &python, "y").await, before);
        wait_until_dead(before).await;
    }

    #[tokio::test]
    async fn syntax_errors_are_located_in_editor_columns() {
        let (_dir, python) = environment();
        let assistant = Assistant::default();
        for (code, expected) in [
            ("x = 1\r\nif x:\r\n    pass", None),
            ("x = 1\nif x\n    pass", Some((2, 5, 2, 6))),
            // Found by the parser and after it; the emoji is two units wide.
            ("a = '😀'; b = = 2", Some((1, 15, 1, 16))),
            ("a = '😀'; return 5", Some((1, 11, 1, 19))),
            ("print('a'\n", Some((1, 6, 1, 7))),
            ("def f():\nreturn 1", Some((2, 1, 2, 7))),
        ] {
            let response = assistant.answer(&python, request(AssistAction::Check, code)).await;
            assert!(response.available);
            let found = response
                .problems
                .first()
                .map(|problem| (problem.line, problem.column, problem.end_line, problem.end_column));
            assert_eq!(found, expected, "{code:?}: {:?}", response.problems);
        }
    }

    #[test]
    fn check_needs_no_position() {
        let request: AssistRequest = serde_json::from_value(json!({ "action": "check", "code": "" })).unwrap();
        assert_eq!(request.action, AssistAction::Check);
    }
}
