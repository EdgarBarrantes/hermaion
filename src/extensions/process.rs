//! One running extension: a child process that speaks JSON, one message per line.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Semaphore, mpsc, oneshot, watch};

use crate::model::now_ms;

const START: Duration = Duration::from_secs(10);
/// Longest line an extension may write.
const MAX_LINE: usize = 32 << 20;
/// Waiting to be read by one extension, in bytes and in calls not answered.
const MAX_QUEUED: usize = 64 << 20;
const MAX_CALLS: usize = 1000;
/// What one extension can have asked of Hermaion at once. More of it is read later.
const MAX_ASKED: usize = 16;
const LOG_LINES: usize = 200;
const LOG_TEXT: usize = 4000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Printed by the extension.
    Log,
    /// It marked a flow.
    Flag,
    Error,
    /// Said by Hermaion.
    Note,
}

#[derive(Debug, Clone, Serialize)]
pub struct Line {
    pub ts: i64,
    pub kind: Kind,
    pub text: String,
    pub flow_id: Option<u64>,
}

/// The latest lines of one extension.
#[derive(Default)]
pub struct Log {
    lines: Mutex<VecDeque<Line>>,
    changed: AtomicBool,
}

impl Log {
    pub fn add(&self, kind: Kind, text: &str, flow_id: Option<u64>) {
        let mut text = text.trim_end().to_string();
        if text.len() > LOG_TEXT {
            text.truncate(text.floor_char_boundary(LOG_TEXT));
            text.push('…');
        }
        let mut lines = self.lines.lock().unwrap();
        if lines.len() == LOG_LINES {
            lines.pop_front();
        }
        lines.push_back(Line {
            ts: now_ms(),
            kind,
            text,
            flow_id,
        });
        self.changed.store(true, Ordering::Relaxed);
    }

    pub fn lines(&self) -> Vec<Line> {
        self.lines.lock().unwrap().iter().cloned().collect()
    }

    /// Whether lines were added since this was last asked.
    pub fn take_changed(&self) -> bool {
        self.changed.swap(false, Ordering::Relaxed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Hook {
    Flow,
    Request,
    Response,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// A JSON Schema of the arguments.
    #[serde(default)]
    pub input: Value,
}

/// What an extension says it has, in its first line.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Hello {
    #[serde(default)]
    pub hooks: Vec<Hook>,
    #[serde(default)]
    pub tools: Vec<Tool>,
}

#[derive(Debug, PartialEq)]
pub enum CallError {
    /// No answer in time.
    Slow,
    /// Too much is waiting for it already.
    Busy,
    /// The process is no more.
    Gone,
    /// It answered with an error.
    Failed(String),
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            CallError::Slow => "it did not answer in time",
            CallError::Busy => "it is too busy",
            CallError::Gone => "it stopped",
            CallError::Failed(why) => why,
        })
    }
}

/// Answers what an extension asks of Hermaion: `do` and `data`.
pub type Asked =
    Arc<dyn Fn(String, Value) -> BoxFuture<'static, Result<Value, String>> + Send + Sync>;

type Answer = oneshot::Sender<Result<Value, String>>;

#[derive(Default)]
struct Calls {
    next: u64,
    open: HashMap<u64, Answer>,
    closed: bool,
}

/// What is on its way to the process.
struct Pipe {
    tx: mpsc::UnboundedSender<String>,
    queued: AtomicUsize,
    calls: Mutex<Calls>,
}

impl Pipe {
    fn write(&self, line: String) {
        self.queued.fetch_add(line.len(), Ordering::Relaxed);
        let _ = self.tx.send(line);
    }

    fn close(&self) {
        let mut calls = self.calls.lock().unwrap();
        calls.closed = true;
        // Everyone waiting learns of it: their sender is dropped.
        calls.open.clear();
    }
}

/// Forgets a call when it is answered, timed out or no longer waited for.
struct Open<'a>(&'a Pipe, u64);

impl Drop for Open<'_> {
    fn drop(&mut self) {
        self.0.calls.lock().unwrap().open.remove(&self.1);
    }
}

pub struct Process {
    pub hello: Hello,
    pipe: Arc<Pipe>,
    /// Dropping it ends the process too.
    kill: Mutex<Option<oneshot::Sender<()>>>,
    /// How it ended.
    ended: watch::Receiver<Option<String>>,
}

impl Process {
    /// Runs `argv` in `dir` and waits until it has said what it has.
    pub async fn start(
        argv: &[OsString],
        dir: &Path,
        log: Arc<Log>,
        asked: Asked,
    ) -> Result<Process, String> {
        let program = argv[0].to_string_lossy().into_owned();
        let mut child = Command::new(&argv[0])
            .args(&argv[1..])
            .current_dir(dir)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env("PYTHONUNBUFFERED", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Its own group, so that programs it started end with it.
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| match (e.kind(), program.as_str()) {
                (io::ErrorKind::NotFound, "node") => {
                    "JavaScript extensions need Node.js 22 or newer: https://nodejs.org".into()
                }
                (io::ErrorKind::NotFound, "python3") => {
                    "Python extensions need Python 3.9 or newer: https://python.org".into()
                }
                _ => format!("it cannot be run: {e}"),
            })?;
        let (tx, rx) = mpsc::unbounded_channel();
        let pipe = Arc::new(Pipe {
            tx,
            queued: AtomicUsize::new(0),
            calls: Mutex::default(),
        });
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err("it has no pipes".into());
        };
        tokio::spawn(write_lines(stdin, rx, pipe.clone()));
        tokio::spawn(read_log(BufReader::new(stderr), log.clone()));
        let (kill, killed) = oneshot::channel();
        let (end, mut ended) = watch::channel(None);
        let (hello_tx, hello) = oneshot::channel();
        let reader = Reader {
            pipe: pipe.clone(),
            log,
            asked,
            hello: Some(hello_tx),
        };
        let reading = reader.run(BufReader::new(stdout));
        tokio::spawn(supervise(child, pipe.clone(), reading, killed, end));
        let hello = match tokio::time::timeout(START, hello).await {
            Ok(Ok(h)) => h,
            Ok(Err(_)) => {
                let _ = ended.wait_for(Option::is_some).await;
                let why = ended.borrow().clone();
                return Err(why.unwrap_or_else(|| "it stopped".into()));
            }
            Err(_) => return Err(format!("it did not start within {} s", START.as_secs())),
        };
        if hello.hooks.is_empty() && hello.tools.is_empty() {
            return Err(
                "it has nothing Hermaion can call: add a function named flow, request or \
                 response, or a tool (see GUIDE.md)"
                    .into(),
            );
        }
        Ok(Process {
            hello,
            pipe,
            kill: Mutex::new(Some(kill)),
            ended,
        })
    }

    pub fn has(&self, hook: Hook) -> bool {
        self.hello.hooks.contains(&hook)
    }

    pub async fn call(&self, what: &str, data: Value, limit: Duration) -> Result<Value, CallError> {
        let (tx, rx) = oneshot::channel();
        let id = {
            let mut calls = self.pipe.calls.lock().unwrap();
            if calls.closed {
                return Err(CallError::Gone);
            }
            if calls.open.len() >= MAX_CALLS
                || self.pipe.queued.load(Ordering::Relaxed) > MAX_QUEUED
            {
                return Err(CallError::Busy);
            }
            calls.next += 1;
            let id = calls.next;
            calls.open.insert(id, tx);
            id
        };
        let _open = Open(&self.pipe, id);
        self.pipe
            .write(json!({ "id": id, "call": what, "data": data }).to_string());
        match tokio::time::timeout(limit, rx).await {
            Err(_) => Err(CallError::Slow),
            Ok(Err(_)) => Err(CallError::Gone),
            Ok(Ok(answer)) => answer.map_err(CallError::Failed),
        }
    }

    /// How it ended, once it has.
    pub fn ended(&self) -> watch::Receiver<Option<String>> {
        self.ended.clone()
    }

    pub fn kill(&self) {
        self.kill.lock().unwrap().take();
    }

    pub async fn stop(&self) {
        self.kill();
        let _ = self.ended().wait_for(Option::is_some).await;
    }
}

/// Ends the process when `killed` says so, or when it breaks the rules of the conversation.
async fn supervise(
    mut child: Child,
    pipe: Arc<Pipe>,
    reader: impl Future<Output = Option<String>>,
    killed: oneshot::Receiver<()>,
    end: watch::Sender<Option<String>>,
) {
    let group = child.id();
    let said = tokio::select! {
        said = reader => said,
        _ = killed => Some("stopped".into()),
    };
    pipe.close();
    // Its output has ended, so it should be ending as well.
    let status = match said {
        None => tokio::time::timeout(Duration::from_secs(1), child.wait())
            .await
            .ok()
            .and_then(Result::ok),
        Some(_) => None,
    };
    if status.is_none() {
        if let Some(pid) = group.and_then(|p| i32::try_from(p).ok()) {
            // SAFETY: no memory is involved. The child has not been waited for, so the id is
            // still that of its own group.
            unsafe { libc::killpg(pid, libc::SIGKILL) };
        }
        let _ = child.kill().await;
    }
    let why = said.unwrap_or_else(|| match status {
        Some(s) => format!("it ended by itself ({s})"),
        None => "it closed its output".into(),
    });
    let _ = end.send(Some(why));
}

async fn write_lines(
    mut stdin: tokio::process::ChildStdin,
    mut rx: mpsc::UnboundedReceiver<String>,
    pipe: Arc<Pipe>,
) {
    while let Some(mut line) = rx.recv().await {
        let len = line.len();
        line.push('\n');
        let written = stdin.write_all(line.as_bytes()).await;
        pipe.queued.fetch_sub(len, Ordering::Relaxed);
        if written.is_err() {
            // The reader notices the end. What is still queued is dropped with `rx`.
            return;
        }
    }
}

/// The next line without its end. `None` at the end of the input.
async fn next_line(r: &mut (impl AsyncBufRead + Unpin), max: usize) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let chunk = r.fill_buf().await?;
        if chunk.is_empty() {
            return Ok((!line.is_empty()).then_some(line));
        }
        let end = memchr::memchr(b'\n', chunk);
        let part = &chunk[..end.unwrap_or(chunk.len())];
        if line.len() + part.len() > max {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        line.extend_from_slice(part);
        let used = part.len() + usize::from(end.is_some());
        r.consume(used);
        if end.is_some() {
            return Ok(Some(line));
        }
    }
}

async fn read_log(mut r: impl AsyncBufRead + Unpin, log: Arc<Log>) {
    loop {
        // A line of any length: the log keeps the start of each piece.
        let mut piece = Vec::new();
        let chunk = match r.fill_buf().await {
            Ok(c) if !c.is_empty() => c,
            _ => return,
        };
        piece.extend_from_slice(chunk);
        let len = piece.len();
        r.consume(len);
        if !piece.ends_with(b"\n")
            && let Ok(Some(rest)) = next_line(&mut r, MAX_LINE).await
        {
            piece.extend_from_slice(&rest);
        }
        let text = String::from_utf8_lossy(&piece);
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            log.add(Kind::Log, line, None);
        }
    }
}

struct Reader {
    pipe: Arc<Pipe>,
    log: Arc<Log>,
    asked: Asked,
    hello: Option<oneshot::Sender<Hello>>,
}

impl Reader {
    /// Reads until the end of the output. `Some` says why the process has to go.
    async fn run(mut self, mut out: impl AsyncBufRead + Unpin) -> Option<String> {
        let room = Arc::new(Semaphore::new(MAX_ASKED));
        loop {
            let line = match next_line(&mut out, MAX_LINE).await {
                Ok(Some(line)) => line,
                Ok(None) => break None,
                Err(e) if e.kind() == io::ErrorKind::FileTooLarge => {
                    break Some(format!("one answer was over {} MiB", MAX_LINE >> 20));
                }
                Err(_) => break None,
            };
            if let Err(why) = self.message(&line, &room).await {
                break Some(why);
            }
        }
    }

    async fn message(&mut self, line: &[u8], room: &Arc<Semaphore>) -> Result<(), String> {
        #[derive(Deserialize)]
        struct Said {
            hello: Option<Hello>,
            fatal: Option<String>,
            id: Option<u64>,
            #[serde(default)]
            result: Value,
            error: Option<String>,
            ask: Option<u64>,
            #[serde(rename = "do", default)]
            what: String,
            #[serde(default)]
            data: Value,
        }
        let said: Said = match serde_json::from_slice(line) {
            Ok(said) => said,
            Err(e) => {
                let text = String::from_utf8_lossy(&line[..line.len().min(200)]);
                self.log.add(
                    Kind::Error,
                    &format!("not a message for Hermaion ({e}): {text}\nPrint to stderr instead."),
                    None,
                );
                return Ok(());
            }
        };
        if let Some(why) = said.fatal {
            return Err(why);
        }
        if let Some(hello) = said.hello {
            if let Some(tx) = self.hello.take() {
                let _ = tx.send(hello);
            }
        } else if let Some(ask) = said.ask {
            let permit = room.clone().acquire_owned().await;
            let answer = (self.asked)(said.what, said.data);
            let pipe = self.pipe.clone();
            tokio::spawn(async move {
                let _permit = permit;
                let line = match answer.await {
                    Ok(result) => json!({ "ask": ask, "result": result }),
                    Err(error) => json!({ "ask": ask, "error": error }),
                };
                pipe.write(line.to_string());
            });
        } else if let Some(id) = said.id {
            let open = self.pipe.calls.lock().unwrap().open.remove(&id);
            if let Some(tx) = open {
                let _ = tx.send(said.error.map_or(Ok(said.result), Err));
            }
        }
        Ok(())
    }
}
