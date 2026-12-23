//! Extensions: small programs of the user that watch traffic, change it, and give an AI
//! assistant new tools. extensions/GUIDE.md is written for those who make them.
//!
//! Each runs as a process of its own (`process.rs`), so an error in one is a line in its log and
//! never touches the proxy. None runs before the user turned it on.

pub mod check;
mod files;
mod process;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::actions::{self, ActionError, Origin, SendRequest};
use crate::app::App;
use crate::codec;
use crate::events::{Event, RecvError};
use crate::model::{Flow, FlowDetail, Message};
use crate::proxy::head;
use crate::store::FlowFilter;

use files::Found;
pub use files::{GUIDE, Language, create, prepare};
use process::{Asked, CallError, Log, Process};
pub use process::{Hook, Kind, Line, Tool};

/// How often the folder is looked at.
const LOOK: Duration = Duration::from_millis(500);
/// A page waits this long for an extension, then goes on without it.
const HOOK_LIMIT: Duration = Duration::from_secs(5);
/// After this many of those in a row the extension is turned off.
const MAX_SLOW: u32 = 3;
const FLOW_LIMIT: Duration = Duration::from_secs(60);
const TOOL_LIMIT: Duration = Duration::from_secs(120);
/// Largest body shown to an extension.
const MAX_BODY: usize = 8 << 20;
/// Flows remembered as shown.
const MAX_SEEN: usize = 10_000;
/// Longest comment that flags add to.
const MAX_COMMENT: usize = 3000;
const MAX_FLAG: usize = 500;
const KEY: &str = "extensions";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Off,
    Starting,
    On,
    Failed,
}

struct On {
    name: String,
    process: Process,
    log: Arc<Log>,
    /// Hooks in a row that ran out of time.
    slow: AtomicU32,
    /// Flows not shown to it.
    skipped: AtomicU64,
}

struct Entry {
    found: Found,
    state: State,
    error: Option<String>,
    /// The version that was started.
    loaded: Option<files::Stamp>,
    /// Changes with every start and stop, so that a late answer of an earlier one is ignored.
    run: u64,
    on: Option<Arc<On>>,
    log: Arc<Log>,
    /// Looks at the folder in a row that did not find it.
    missing: u8,
}

/// An extension as the UI and MCP see it.
#[derive(Serialize)]
pub struct View {
    pub name: String,
    pub file: PathBuf,
    pub language: Language,
    pub description: String,
    pub enabled: bool,
    pub state: State,
    pub error: Option<String>,
    pub hooks: Vec<Hook>,
    pub tools: Vec<Tool>,
    pub log: Vec<Line>,
}

pub struct Extensions {
    pub dir: PathBuf,
    hosts: PathBuf,
    entries: Mutex<BTreeMap<String, Entry>>,
    enabled: Mutex<BTreeSet<String>>,
    /// Those running, by name. The lock is held only to clone the `Arc`.
    on: RwLock<Arc<Vec<Arc<On>>>>,
    on_changed: Notify,
    /// Held while the list of enabled ones is saved.
    saving: tokio::sync::Mutex<()>,
    /// Held while a flag is added to what a comment says.
    flagging: tokio::sync::Mutex<()>,
}

/// A message as an extension left it.
pub struct Changed {
    pub head: Vec<u8>,
    /// `None`: as it was.
    pub body: Option<Vec<u8>>,
}

impl Extensions {
    /// `enabled` is the list as saved in the project.
    pub fn new(data_dir: &Path, enabled: Option<String>) -> anyhow::Result<Extensions> {
        let enabled: BTreeSet<String> = enabled
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_default();
        Ok(Extensions {
            dir: files::prepare(data_dir)?,
            hosts: files::unpack_hosts(data_dir)?,
            entries: Mutex::default(),
            enabled: Mutex::new(enabled),
            on: RwLock::default(),
            on_changed: Notify::new(),
            saving: Default::default(),
            flagging: Default::default(),
        })
    }

    pub const KEY: &'static str = KEY;

    pub fn list(&self) -> Vec<View> {
        let enabled = self.enabled.lock().unwrap().clone();
        let entries = self.entries.lock().unwrap();
        entries
            .values()
            .map(|e| {
                let hello = e.on.as_ref().map(|o| o.process.hello.clone());
                let hello = hello.unwrap_or_default();
                View {
                    name: e.found.name.clone(),
                    file: e.found.file.clone(),
                    language: e.found.language,
                    description: e.found.description.clone(),
                    enabled: enabled.contains(&e.found.name),
                    state: e.state,
                    error: e.error.clone(),
                    hooks: hello.hooks,
                    tools: hello.tools,
                    log: e.log.lines(),
                }
            })
            .collect()
    }

    fn on(&self) -> Arc<Vec<Arc<On>>> {
        self.on.read().unwrap().clone()
    }

    pub fn wants(&self, hook: Hook) -> bool {
        self.on().iter().any(|o| o.process.has(hook))
    }

    /// The tools of the running extensions, with the name of each one's extension.
    pub fn tools(&self) -> Vec<(String, Tool)> {
        let on = self.on();
        let each = |o: &Arc<On>| {
            let name = o.name.clone();
            let tools = o.process.hello.tools.clone();
            tools.into_iter().map(move |t| (name.clone(), t))
        };
        on.iter().flat_map(each).collect()
    }

    pub async fn call_tool(
        &self,
        extension: &str,
        tool: &str,
        arguments: Value,
    ) -> Result<Value, String> {
        let on = self.on();
        let Some(on) = on.iter().find(|o| o.name == extension) else {
            return Err(format!(
                "no extension named {extension:?} is on. The user turns extensions on in Hermaion, \
                 on the Extensions screen; list_extensions shows them"
            ));
        };
        if !on.process.hello.tools.iter().any(|t| t.name == tool) {
            let names: Vec<&str> = on
                .process
                .hello
                .tools
                .iter()
                .map(|t| t.name.as_str())
                .collect();
            return Err(format!(
                "{extension} has no tool {tool:?}; it has {names:?}"
            ));
        }
        let data = json!({ "name": tool, "arguments": arguments });
        on.process
            .call("tool", data, TOOL_LIMIT)
            .await
            .map_err(|e| {
                on.log.add(Kind::Error, &format!("tool {tool}: {e}"), None);
                e.to_string()
            })
    }

    /// Shows a message to every extension with this hook, one after another.
    pub async fn change(
        &self,
        hook: Hook,
        flow: &Flow,
        head: &[u8],
        body: Option<&[u8]>,
    ) -> Option<Changed> {
        let on = self.on();
        let mut now: Option<Changed> = None;
        for o in on.iter().filter(|o| o.process.has(hook)) {
            let h = now.as_ref().map_or(head, |c| &c.head);
            let b = match &now {
                Some(Changed { body: Some(b), .. }) => Some(b.as_slice()),
                _ => body,
            };
            if let Some(new) = o.change(hook, flow, h, b).await {
                now = Some(Changed {
                    body: new.body.or_else(|| now.and_then(|c| c.body)),
                    head: new.head,
                });
            }
        }
        now
    }
}

impl On {
    async fn change(
        &self,
        hook: Hook,
        flow: &Flow,
        h: &[u8],
        body: Option<&[u8]>,
    ) -> Option<Changed> {
        let what = match hook {
            Hook::Request => "request",
            _ => "response",
        };
        let plain = body.and_then(|b| match codec::content_encoding(h) {
            Some(e) => codec::decode_all(&e, b, MAX_BODY).ok(),
            None => (b.len() <= MAX_BODY).then(|| b.to_vec()),
        });
        let data = json!({
            "flow": flow,
            "head": latin1(h),
            "body_b64": plain.as_ref().map(|b| B64.encode(b)),
        });
        let error = |text: &str| self.log.add(Kind::Error, text, Some(flow.id));
        let answer = match self.process.call(what, data, HOOK_LIMIT).await {
            Ok(answer) => answer,
            Err(CallError::Slow) => {
                let n = self.slow.fetch_add(1, Ordering::Relaxed) + 1;
                let limit = HOOK_LIMIT.as_secs();
                error(&format!(
                    "{what}: no answer in {limit} s, so this one went on unchanged"
                ));
                if n >= MAX_SLOW {
                    error(&format!("stopped: {n} answers in a row took too long"));
                    self.process.kill();
                }
                return None;
            }
            Err(CallError::Gone) => return None,
            Err(e) => {
                error(&format!("{what}: {e}"));
                return None;
            }
        };
        self.slow.store(0, Ordering::Relaxed);
        #[derive(Deserialize)]
        struct New {
            head: Option<String>,
            body_b64: Option<String>,
        }
        let new: New = match serde_json::from_value::<Option<New>>(answer) {
            Ok(new) => new?,
            Err(e) => {
                error(&format!("{what}: not an answer Hermaion can use: {e}"));
                return None;
            }
        };
        let mut out = match new.head.map(|t| from_latin1(&t)) {
            None => h.to_vec(),
            Some(new) if whole_head(hook, &new) => new,
            Some(_) => {
                error(&format!(
                    "{what}: ignored, the changed first line or headers are not valid HTTP"
                ));
                return None;
            }
        };
        let body = match new.body_b64 {
            None => None,
            Some(_) if plain.is_none() => {
                error(&format!(
                    "{what}: the new body is ignored, because the old one is a stream, is over \
                     {} MiB or could not be decompressed",
                    MAX_BODY >> 20
                ));
                None
            }
            // A 204, a 304 or the answer to a HEAD cannot have one.
            Some(_) if hook == Hook::Response && body.is_some_and(<[u8]>::is_empty) => {
                error("response: the new body is ignored, because this response has none");
                None
            }
            Some(b) => match B64.decode(b) {
                Ok(b) => Some(b),
                Err(_) => {
                    error(&format!("{what}: body_b64 is not valid base64"));
                    return None;
                }
            },
        };
        if let Some(b) = &body {
            out = head::remove(&out, &["content-encoding"]);
            if hook == Hook::Response {
                out = head::remove(&out, &["transfer-encoding"]);
            }
            if !head::has_token(&out, "transfer-encoding", "chunked") {
                out = head::set(&out, "Content-Length", &b.len().to_string());
            }
        }
        (body.is_some() || out != h).then_some(Changed { head: out, body })
    }
}

fn whole_head(hook: Hook, h: &[u8]) -> bool {
    let first = match hook {
        Hook::Request => head::request_line(h).is_some(),
        _ => head::status_code(h).is_some(),
    };
    first && head::end_of_head(h, 0) == Some(h.len())
}

/// Bytes as text and back without loss.
fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

fn from_latin1(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for c in text.chars() {
        match u8::try_from(u32::from(c)) {
            Ok(b) => out.push(b),
            Err(_) => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
    out
}

/// A message of a recorded flow as an extension gets it.
fn shown(m: &Message) -> Value {
    let mut raw = B64.decode(&m.raw_b64).unwrap_or_default();
    let body = raw.split_off(m.head_len.min(raw.len()));
    json!({
        "head": latin1(&raw),
        "body_b64": (body.len() <= MAX_BODY).then(|| B64.encode(&body)),
        "truncated": m.truncated,
    })
}

fn shown_flow(d: &FlowDetail) -> Value {
    let mut v = json!(d.flow);
    v["request"] = shown(&d.request);
    v["response"] = d.response.as_ref().map_or(Value::Null, shown);
    v
}

// ---- turning on and off ----

/// Turns an extension on or off. `false` when there is none with this name.
pub async fn set_enabled(app: &Arc<App>, name: &str, enabled: bool) -> anyhow::Result<bool> {
    let x = &app.extensions;
    look(app).await;
    let _one = x.saving.lock().await;
    if let Some(e) = x.entries.lock().unwrap().get_mut(name) {
        // Also starts one again that failed.
        e.loaded = None;
    } else {
        return Ok(false);
    }
    let json = {
        let mut set = x.enabled.lock().unwrap();
        if enabled {
            set.insert(name.into());
        } else {
            set.remove(name);
        }
        serde_json::to_string(&*set)?
    };
    app.store.kv_set(KEY, json).await?;
    apply(app, None);
    Ok(true)
}

/// Compares the folder with what is running.
pub async fn look(app: &Arc<App>) {
    let dir = app.extensions.dir.clone();
    if let Ok(found) = tokio::task::spawn_blocking(move || files::scan(&dir)).await {
        apply(app, Some(found));
    }
}

/// Starts what is on and new or changed, and stops what is off or gone.
fn apply(app: &Arc<App>, found: Option<Vec<Found>>) {
    let x = &app.extensions;
    let mut changed = false;
    let mut entries = x.entries.lock().unwrap();
    let mut enabled = x.enabled.lock().unwrap();
    // Those whose files are still being written.
    let mut settling = BTreeSet::new();
    if let Some(found) = found {
        entries.values_mut().for_each(|e| e.missing += 1);
        for f in found {
            match entries.get_mut(&f.name) {
                Some(e) => {
                    e.missing = 0;
                    if e.found != f {
                        settling.insert(f.name.clone());
                        e.found = f;
                        changed = true;
                    }
                }
                None => {
                    changed = true;
                    let e = Entry {
                        state: State::Off,
                        error: None,
                        loaded: None,
                        run: 0,
                        on: None,
                        log: Arc::default(),
                        missing: 0,
                        found: f,
                    };
                    entries.insert(e.found.name.clone(), e);
                }
            }
        }
        // An editor may replace a file by removing it first.
        entries.retain(|name, e| {
            let keep = e.missing < 4;
            if !keep {
                changed = true;
                // A new file of this name is another extension: it starts turned off.
                enabled.remove(name);
            }
            keep
        });
    }
    let mut stopped = false;
    for (name, e) in entries.iter_mut() {
        let good = files::good_name(name);
        if !good || !enabled.contains(name) {
            let state = if good { State::Off } else { State::Failed };
            if e.state != state {
                changed = true;
                stopped |= e.on.take().is_some();
                e.run += 1;
                e.state = state;
                e.error = (!good)
                    .then(|| "rename it: a name has at most 32 letters, digits, - and _".into());
            }
            continue;
        }
        if e.loaded.as_ref() == Some(&e.found.stamp) || settling.contains(name) {
            continue;
        }
        if e.loaded.is_some() {
            e.log
                .add(Kind::Note, "The file changed: loading it again", None);
        }
        changed = true;
        stopped |= e.on.take().is_some();
        e.loaded = Some(e.found.stamp.clone());
        e.run += 1;
        e.state = State::Starting;
        e.error = None;
        tokio::spawn(run_one(
            Arc::downgrade(app),
            e.found.clone(),
            e.run,
            e.log.clone(),
        ));
    }
    if stopped {
        x.rebuild(&entries);
    }
    for e in entries.values() {
        changed |= e.log.take_changed();
    }
    drop((entries, enabled));
    if changed {
        app.events.send(Event::ExtensionsChanged);
    }
}

impl Extensions {
    fn rebuild(&self, entries: &BTreeMap<String, Entry>) {
        let on: Vec<Arc<On>> = entries.values().filter_map(|e| e.on.clone()).collect();
        *self.on.write().unwrap() = Arc::new(on);
        self.on_changed.notify_one();
    }

    /// Ends every process.
    pub async fn shutdown(&self) {
        self.enabled.lock().unwrap().clear();
        let on = std::mem::take(&mut *self.on.write().unwrap());
        for e in self.entries.lock().unwrap().values_mut() {
            e.run += 1;
            e.on = None;
        }
        for o in on.iter() {
            o.process.kill();
        }
        for o in on.iter() {
            o.process.stop().await;
        }
    }
}

/// One run of an extension, from its start to its end.
async fn run_one(app: Weak<App>, found: Found, run: u64, log: Arc<Log>) {
    let Some(argv) = app
        .upgrade()
        .map(|a| files::command(&found, &a.extensions.hosts))
    else {
        return;
    };
    let dir = found.file.parent().unwrap_or(Path::new("/"));
    let asked = asked(app.clone(), found.name.clone(), log.clone());
    let started = Process::start(&argv, dir, log.clone(), asked).await;
    // Whether this is still the run that counts; if so, `f` says what became of it.
    let update = |f: &mut dyn FnMut(&mut Entry)| {
        let Some(app) = app.upgrade() else {
            return false;
        };
        let x = &app.extensions;
        let mut entries = x.entries.lock().unwrap();
        let Some(e) = entries.get_mut(&found.name).filter(|e| e.run == run) else {
            return false;
        };
        f(e);
        x.rebuild(&entries);
        drop(entries);
        app.events.send(Event::ExtensionsChanged);
        true
    };
    let fail = |why: &str| {
        update(&mut |e| {
            log.add(Kind::Error, why, None);
            e.state = State::Failed;
            e.error = Some(why.into());
            e.on = None;
        })
    };
    let process = match started {
        Ok(process) => process,
        Err(why) => {
            fail(&why);
            return;
        }
    };
    let mut ended = process.ended();
    let on = Arc::new(On {
        name: found.name.clone(),
        process,
        log: log.clone(),
        slow: AtomicU32::new(0),
        skipped: AtomicU64::new(0),
    });
    let counts = update(&mut |e| {
        log.add(Kind::Note, "Running", None);
        e.state = State::On;
        e.on = Some(on.clone());
    });
    drop(on);
    if counts {
        let _ = ended.wait_for(Option::is_some).await;
        let why = ended.borrow().clone();
        fail(&why.unwrap_or_else(|| "it stopped".into()));
    }
}

// ---- what runs beside the proxy ----

/// Watches the folder and shows finished flows to the extensions, until it is aborted.
pub async fn run(app: Arc<App>) {
    let watch = async {
        loop {
            look(&app).await;
            tokio::time::sleep(LOOK).await;
        }
    };
    tokio::join!(watch, show_flows(&app));
}

async fn show_flows(app: &Arc<App>) {
    let x = &app.extensions;
    loop {
        if !x.wants(Hook::Flow) {
            x.on_changed.notified().await;
            continue;
        }
        let mut events = app.events.subscribe();
        // Earlier flows only change when somebody writes a comment.
        let mut after = app.store.last_flow_id();
        let mut seen = BTreeSet::new();
        loop {
            let event = tokio::select! {
                e = events.recv() => e,
                () = x.on_changed.notified() => {
                    if x.wants(Hook::Flow) {
                        continue;
                    }
                    break;
                }
            };
            let event = match event {
                Ok(e) => e,
                Err(RecvError::Closed) => return,
                Err(RecvError::Lagged) => {
                    let text = "Too much traffic at once: some flows were not shown to it";
                    for o in x.on().iter().filter(|o| o.process.has(Hook::Flow)) {
                        o.log.add(Kind::Note, text, None);
                    }
                    break;
                }
            };
            let (Event::FlowNew { flow } | Event::FlowUpdate { flow }) = &*event else {
                continue;
            };
            // What an extension sent itself would go round in circles.
            if flow.duration_ms.is_none()
                || flow.id <= after
                || flow.source == "extension"
                || !seen.insert(flow.id)
            {
                continue;
            }
            if seen.len() > MAX_SEEN {
                after = seen.pop_first().unwrap_or(after);
            }
            if let Ok(Some(detail)) = app.store.flow_detail(flow.id, true).await {
                show(x, flow.id, &shown_flow(&detail));
            }
        }
    }
}

fn show(x: &Extensions, id: u64, data: &Value) {
    for o in x.on().iter().filter(|o| o.process.has(Hook::Flow)) {
        let (o, data) = (o.clone(), data.clone());
        tokio::spawn(async move {
            match o.process.call("flow", data, FLOW_LIMIT).await {
                Ok(_) | Err(CallError::Gone) => {}
                Err(CallError::Busy) => {
                    // Said at the 1st, 2nd, 4th, 8th...
                    let n = o.skipped.fetch_add(1, Ordering::Relaxed) + 1;
                    if n.is_power_of_two() {
                        let text =
                            format!("It is slower than the traffic: {n} flows skipped so far");
                        o.log.add(Kind::Note, &text, None);
                    }
                }
                Err(e) => o.log.add(Kind::Error, &format!("flow: {e}"), Some(id)),
            }
        });
    }
}

// ---- what an extension can ask for ----

fn asked(app: Weak<App>, name: String, log: Arc<Log>) -> Asked {
    Arc::new(move |what, data| {
        let (app, name, log) = (app.clone(), name.clone(), log.clone());
        Box::pin(async move {
            let app = app.upgrade().ok_or("Hermaion is stopping")?;
            match what.as_str() {
                "flag" => flag(&app, &name, &log, parse(data)?).await,
                "send" => send(&app, parse(data)?).await,
                "flow" => {
                    #[derive(Deserialize)]
                    struct Id {
                        id: u64,
                    }
                    let Id { id } = parse(data)?;
                    let detail = app.store.flow_detail(id, true).await.map_err(internal)?;
                    let detail = detail.ok_or_else(|| format!("there is no flow {id}"))?;
                    Ok(shown_flow(&detail))
                }
                "flows" => {
                    let found = crate::api::find_flows(&app, parse::<Filter>(data)?.into()).await;
                    Ok(json!(found.map_err(|e| e.1)?.0))
                }
                other => Err(format!(
                    "{other:?} is not something Hermaion can do: flag, send, flow, flows"
                )),
            }
        })
    })
}

fn parse<T: serde::de::DeserializeOwned>(data: Value) -> Result<T, String> {
    serde_json::from_value(data).map_err(|e| e.to_string())
}

fn internal(e: anyhow::Error) -> String {
    tracing::error!("extension: {e:#}");
    "Hermaion had an internal error, the details are in its log".into()
}

/// As for `GET /api/flows`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    limit: Option<u32>,
    before_id: Option<u64>,
    after_id: Option<u64>,
    q: Option<String>,
    #[serde(default)]
    scope_only: bool,
    source: Option<String>,
    method: Option<String>,
    status: Option<Value>,
    host: Option<String>,
    mime: Option<String>,
    #[serde(default)]
    search_bodies: bool,
}

impl From<Filter> for FlowFilter {
    fn from(f: Filter) -> FlowFilter {
        FlowFilter {
            limit: f.limit,
            before_id: f.before_id,
            after_id: f.after_id,
            q: f.q,
            scope_only: f.scope_only,
            source: f.source,
            method: f.method,
            status: f.status.map(|s| match s {
                Value::String(s) => s,
                other => other.to_string(),
            }),
            host: f.host,
            mime: f.mime,
            search_bodies: f.search_bodies,
        }
    }
}

async fn send(app: &App, request: SendRequest) -> Result<Value, String> {
    match actions::send(app, request, Origin::Extension).await {
        Ok(detail) => Ok(shown_flow(&detail)),
        Err(ActionError::Internal(e)) => Err(internal(e)),
        Err(ActionError::Refused(why)) => Err(format!(
            "{why}. Extensions can send only to sites in scope, which you choose under Target"
        )),
        Err(e) => Err(e.to_string()),
    }
}

#[derive(Deserialize)]
struct Flag {
    flow_id: u64,
    text: String,
    color: String,
}

/// From the one that says least to the one that says most.
const COLOURS: [&str; 6] = ["purple", "blue", "green", "yellow", "orange", "red"];

async fn flag(app: &App, name: &str, log: &Log, f: Flag) -> Result<Value, String> {
    let rank = |c: &str| COLOURS.iter().position(|k| *k == c);
    if rank(&f.color).is_none() {
        return Err(format!("the color is one of {}", COLOURS.join(", ")));
    }
    let mut text = f.text.replace(['\r', '\n'], " ");
    if text.len() > MAX_FLAG {
        text.truncate(text.floor_char_boundary(MAX_FLAG));
        text.push('…');
    }
    let line = format!("{name}: {text}");
    // Two flags on one flow must not overwrite each other.
    let _one = app.extensions.flagging.lock().await;
    let flow = app.store.flow(f.flow_id).await.map_err(internal)?;
    let flow = flow.ok_or_else(|| format!("there is no flow {}", f.flow_id))?;
    if flow.comment.contains(&line) {
        return Ok(Value::Null);
    }
    let comment = match flow.comment.as_str() {
        "" => Some(line),
        old if old.len() > MAX_COMMENT => None,
        old => Some(format!("{old}; {line}")),
    };
    let old = flow.highlight.as_deref().and_then(rank);
    let highlight = (rank(&f.color) > old).then_some(Some(f.color));
    app.store
        .annotate(f.flow_id, comment, highlight)
        .await
        .map_err(internal)?;
    log.add(Kind::Flag, &text, Some(f.flow_id));
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_head_survives_as_text() {
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(from_latin1(&latin1(&all)), all);
        assert_eq!(from_latin1("é✓"), b"\xe9\xe2\x9c\x93");
    }

    #[test]
    fn a_head_has_to_be_whole() {
        let ok = |h: &str| whole_head(Hook::Request, h.as_bytes());
        assert!(ok("GET / HTTP/1.1\r\nHost: a\r\n\r\n"));
        assert!(!ok("GET / HTTP/1.1\r\nHost: a\r\n"));
        assert!(!ok("GET / HTTP/1.1\r\n\r\nHost: a\r\n\r\n"));
        assert!(!ok("nonsense\r\n\r\n"));
        assert!(whole_head(Hook::Response, b"HTTP/1.1 200 OK\r\n\r\n"));
    }
}
