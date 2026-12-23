//! One SQLite file per project. A single writer thread applies operations in the order they
//! were sent, so the proxy does not wait for the disk while the queue has room. The queue is
//! measured in bytes: whoever records traffic waits in [`Store::room`] or
//! [`Store::record_ws`] while it is full. Reads use their own connections. They wait for what
//! was sent before them to be committed, but only for a moment when the writer is far behind.
//! What the user asks for (a new scope, a cleared history) does not wait for the queue either:
//! it is applied to the database at once and to what is still queued on its way in, see [`Ahead`].
//!
//! The project has a size from which bodies are no longer stored, see [`Disk`].

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use rusqlite::{
    Connection, OptionalExtension, Row, functions::FunctionFlags, params, params_from_iter,
    types::Value,
};
use tokio::sync::{Notify, oneshot};

use crate::events::{self, Event, Events};
use crate::model::*;
use crate::scope::CompiledScope;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS flows(
  id INTEGER PRIMARY KEY, ts INTEGER NOT NULL, source TEXT NOT NULL, method TEXT NOT NULL,
  scheme TEXT NOT NULL, host TEXT NOT NULL, port INTEGER NOT NULL, path TEXT NOT NULL,
  http_version TEXT NOT NULL, status INTEGER, req_len INTEGER NOT NULL, resp_len INTEGER,
  mime TEXT, duration_ms INTEGER, in_scope INTEGER NOT NULL, is_websocket INTEGER NOT NULL,
  edited INTEGER NOT NULL, error TEXT, comment TEXT NOT NULL DEFAULT '', highlight TEXT,
  tls_version TEXT, tls_cipher TEXT, tls_verified INTEGER, remote_addr TEXT);
DROP INDEX IF EXISTS flows_host;
CREATE INDEX IF NOT EXISTS flows_by_host ON flows(host);
CREATE INDEX IF NOT EXISTS flows_status ON flows(status);
CREATE INDEX IF NOT EXISTS flows_class ON flows(status / 100);
CREATE INDEX IF NOT EXISTS flows_method ON flows(method);
CREATE INDEX IF NOT EXISTS flows_mime ON flows(mime);
CREATE INDEX IF NOT EXISTS flows_source ON flows(source);
CREATE INDEX IF NOT EXISTS flows_scope ON flows(in_scope);
CREATE TABLE IF NOT EXISTS messages(
  flow_id INTEGER NOT NULL, kind INTEGER NOT NULL, head BLOB NOT NULL, body BLOB NOT NULL,
  truncated INTEGER NOT NULL, PRIMARY KEY(flow_id, kind));
CREATE TABLE IF NOT EXISTS ws_messages(
  id INTEGER PRIMARY KEY, flow_id INTEGER NOT NULL, ts INTEGER NOT NULL, dir TEXT NOT NULL,
  opcode TEXT NOT NULL, data BLOB NOT NULL, len INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS ws_flow ON ws_messages(flow_id, id);
CREATE TABLE IF NOT EXISTS kv(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS attacks(
  id INTEGER PRIMARY KEY, name TEXT NOT NULL, state TEXT NOT NULL, mode TEXT NOT NULL,
  scheme TEXT NOT NULL, host TEXT NOT NULL, port INTEGER NOT NULL, total INTEGER NOT NULL,
  sent INTEGER NOT NULL, created INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS attack_results(
  attack_id INTEGER NOT NULL, n INTEGER NOT NULL, payloads TEXT NOT NULL, flow_id INTEGER NOT NULL,
  status INTEGER, resp_len INTEGER, duration_ms INTEGER, error TEXT,
  PRIMARY KEY(attack_id, n)) WITHOUT ROWID;
";

/// `room` waits while this much is queued.
pub const MAX_QUEUED: usize = 64 << 20;
/// WebSocket recording waits already at this, so that a flood of frames leaves the queue open
/// to everything else.
pub const MAX_QUEUED_WS: usize = 16 << 20;
/// Beyond this the bodies of messages are left out and the messages marked `truncated`.
/// Reached only when hundreds of large exchanges end at the same moment.
pub const MAX_QUEUED_HARD: usize = 256 << 20;
/// A transaction ends after this many operations or bytes.
const BATCH_OPS: usize = 500;
const BATCH_BYTES: usize = 8 << 20;
/// How long a read waits for earlier writes.
const SETTLE: Duration = Duration::from_millis(250);
/// How long a search of message bodies may take before it fails.
const MAX_SEARCH: Duration = Duration::from_secs(30);
/// Payload bytes in one answer of `ws_page`.
const WS_PAGE_BYTES: usize = 16 << 20;
/// `ws.message` events in each `WS_EVENT_WINDOW`; what exceeds them is announced by `ws.more`.
const WS_EVENTS: usize = 256;
const WS_EVENT_BYTES: usize = 512 << 10;
const WS_EVENT_WINDOW: Duration = Duration::from_millis(100);

const FLOW_COLS: &str = "id, ts, source, method, scheme, host, port, path, http_version, status, \
 req_len, resp_len, mime, duration_ms, in_scope, is_websocket, edited, error, comment, highlight, \
 reused, retried";

fn row_to_flow(r: &Row) -> rusqlite::Result<Flow> {
    Ok(Flow {
        id: r.get(0)?,
        ts: r.get(1)?,
        source: r.get(2)?,
        method: r.get(3)?,
        scheme: r.get(4)?,
        host: r.get(5)?,
        port: r.get(6)?,
        path: r.get(7)?,
        http_version: r.get(8)?,
        status: r.get(9)?,
        req_len: r.get(10)?,
        resp_len: r.get(11)?,
        mime: r.get(12)?,
        duration_ms: r.get(13)?,
        in_scope: r.get(14)?,
        is_websocket: r.get(15)?,
        edited: r.get(16)?,
        error: r.get(17)?,
        comment: r.get(18)?,
        highlight: r.get(19)?,
        reused: r.get(20)?,
        retried: r.get(21)?,
    })
}

/// The store has been closed: Hermaion is stopping.
#[derive(Debug)]
pub struct Closed;

impl std::fmt::Display for Closed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("store is closed")
    }
}

impl std::error::Error for Closed {}

type Job = Box<dyn FnOnce(&Connection, &Events) + Send>;
type Urgent = Box<dyn FnOnce(&Connection, &Events, &mut Ahead) + Send>;

/// Added to the tables of projects from before they existed.
const NEW_COLUMNS: [(&str, &str); 4] = [
    ("flows", "reused"),
    ("flows", "retried"),
    ("attack_results", "reused"),
    ("attack_results", "retried"),
];

fn add_columns(c: &Connection) -> rusqlite::Result<()> {
    for (table, column) in NEW_COLUMNS {
        let known = c
            .prepare("SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2")?
            .exists([table, column])?;
        if !known {
            c.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0"
            ))?;
        }
    }
    Ok(())
}

/// Changes that were made ahead of the queue and also hold for the flows still in it.
#[derive(Default)]
struct Ahead {
    /// Flows not to be added, these or all, until the [`Op::Fence`] of that number: it was queued
    /// when the deletion was asked for.
    deleted: Vec<(u64, Option<HashSet<u64>>)>,
    /// The scope since it was last changed. It stays: an exchange that began under the one
    /// before can be recorded at any later time.
    scope: Option<Arc<CompiledScope>>,
}

impl Ahead {
    /// False when the flow has been deleted. Without its row, what follows for it is dropped too.
    fn admit(&self, flow: &mut Flow) -> bool {
        if let Some(scope) = &self.scope {
            flow.in_scope = scope.matches(&flow.scheme, &flow.host, flow.port, &flow.path);
        }
        !self
            .deleted
            .iter()
            .any(|(_, ids)| ids.as_ref().is_none_or(|ids| ids.contains(&flow.id)))
    }

    fn passed(&mut self, fence: u64) {
        self.deleted.retain(|(f, _)| *f != fence);
    }
}

/// The size of the project and its limit, as the writer last saw them.
#[derive(Default)]
struct Disk {
    used: AtomicU64,
    limit: AtomicU64,
    full: AtomicBool,
}

impl Disk {
    fn state(&self) -> Storage {
        Storage {
            used_bytes: self.used.load(Ordering::Acquire),
            limit_bytes: self.limit.load(Ordering::Acquire),
            full: self.full.load(Ordering::Acquire),
        }
    }
}

/// The writer's side of [`Disk`]. From the first body that does not fit, none is stored until
/// a twentieth of the limit has been freed or the limit was changed: a project does not go in
/// and out of being full with every body. Flows and heads are always stored.
struct Meter {
    disk: Arc<Disk>,
    page: u64,
    /// Written since the last look at the file.
    added: u64,
    limit: u64,
    /// While full: the size at which bodies are stored again.
    resume: u64,
    announced: bool,
}

impl Meter {
    fn new(c: &Connection, disk: Arc<Disk>) -> Meter {
        let page = c.query_row("PRAGMA page_size", [], |r| r.get(0));
        let mut meter = Meter {
            disk,
            page: page.unwrap_or(4096),
            added: 0,
            limit: 0,
            resume: 0,
            announced: false,
        };
        meter.look(c);
        meter
    }

    /// Leave the body out of a message that has no room.
    fn trim(&mut self, op: &mut Op) {
        let bytes = op.stored();
        let limit = self.disk.limit.load(Ordering::Acquire);
        let used = self.disk.used.load(Ordering::Relaxed) + self.added;
        let has_body = match op {
            Op::Message { msg, .. } => !msg.body.is_empty(),
            Op::Ws { .. } => true,
            _ => false,
        };
        let full = self.disk.full.load(Ordering::Relaxed);
        if !has_body || limit == 0 || !full && used + bytes <= limit {
            self.added += bytes;
            return;
        }
        if !full {
            self.fill(used, limit);
        }
        match op {
            Op::Message { msg, .. } => {
                msg.body = Vec::new();
                msg.truncated = true;
            }
            Op::Ws { rows, .. } => {
                // What Hermaion says about the recording is short and worth keeping.
                for row in rows.iter_mut().filter(|r| r.opcode != "notice") {
                    row.data = Vec::new();
                }
            }
            _ => {}
        }
        self.added += op.stored();
    }

    fn fill(&mut self, used: u64, limit: u64) {
        self.disk.full.store(true, Ordering::Release);
        self.limit = limit;
        self.resume = used.min(limit).saturating_sub(limit / 20);
    }

    /// Measure the database. Pages freed by a deletion stay in the file and are used again, so
    /// they do not count.
    fn look(&mut self, c: &Connection) {
        let pages = |name: &str| -> rusqlite::Result<u64> {
            c.prepare_cached(&format!("PRAGMA {name}"))?
                .query_row([], |r| r.get(0))
        };
        if let (Ok(all), Ok(free)) = (pages("page_count"), pages("freelist_count")) {
            let used = all.saturating_sub(free) * self.page;
            self.disk.used.store(used, Ordering::Release);
            self.added = 0;
            let limit = self.disk.limit.load(Ordering::Acquire);
            let full = self.disk.full.load(Ordering::Relaxed);
            if full && (limit != self.limit || used < self.resume) {
                self.disk.full.store(false, Ordering::Release);
            }
            // Over it already: the limit was lowered, or the project is from before it.
            if limit > 0 && used >= limit {
                self.fill(used, limit);
            }
            self.limit = limit;
        }
    }

    /// Tell when the project has become full, or is no longer.
    fn announce(&mut self, events: &Events) {
        let storage = self.disk.state();
        if storage.full != self.announced {
            self.announced = storage.full;
            if storage.full {
                tracing::warn!("the project has reached max_project_mb: bodies are not stored");
            }
            events.send(Event::StorageChanged { storage });
        }
    }
}

enum Op {
    Insert(Flow),
    Update(Flow),
    Message {
        flow_id: u64,
        kind: MsgKind,
        msg: StoredMessage,
    },
    Meta {
        flow_id: u64,
        tls: Option<TlsInfo>,
        remote_addr: Option<String>,
    },
    Ws {
        flow_id: u64,
        first_id: u64,
        rows: Vec<WsRow>,
    },
    AttackResult {
        attack_id: u64,
        sent: u64,
        row: AttackResult,
    },
    AttackState {
        attack_id: u64,
        state: String,
    },
    /// Runs on the writer thread, outside a transaction, after everything before it.
    Job(Job),
    /// Wakes the writer for a job in the urgent queue.
    Nudge,
    /// Ends a change made [`Ahead`] of the queue: what comes after this was sent after it.
    Fence(u64),
    Shutdown,
}

/// One recorded WebSocket message.
pub struct WsRow {
    pub ts: i64,
    pub outgoing: bool,
    pub opcode: &'static str,
    pub data: Vec<u8>,
    pub len: u64,
}

impl WsRow {
    /// What a row costs besides its data, in memory and about as much on disk.
    pub const OVERHEAD: usize = 128;

    fn dir(&self) -> &'static str {
        if self.outgoing { "out" } else { "in" }
    }
}

impl Op {
    /// Roughly the memory it holds while queued.
    fn cost(&self) -> usize {
        let text = |s: &Option<String>| s.as_ref().map_or(0, String::len);
        256 + match self {
            Op::Insert(f) | Op::Update(f) => {
                let whole = [&f.method, &f.host, &f.path, &f.comment];
                256 + whole.iter().map(|s| s.capacity()).sum::<usize>()
                    + text(&f.mime)
                    + text(&f.error)
            }
            Op::Message { msg, .. } => msg.head.capacity() + msg.body.capacity(),
            Op::Ws { rows, .. } => {
                let data: usize = rows.iter().map(|r| r.data.capacity()).sum();
                data + rows.capacity() * WsRow::OVERHEAD
            }
            Op::AttackResult { row, .. } => {
                let payloads: usize = row.payloads.iter().map(|p| p.capacity() + 24).sum();
                payloads + text(&row.error)
            }
            _ => 0,
        }
    }

    /// About what it takes in the database: without the spare room of its buffers.
    fn stored(&self) -> u64 {
        let bytes = match self {
            Op::Message { msg, .. } => 256 + msg.head.len() + msg.body.len(),
            Op::Ws { rows, .. } => rows.iter().map(|r| r.data.len() + 64).sum(),
            _ => self.cost(),
        };
        bytes as u64
    }
}

/// How much is queued.
#[derive(Default)]
struct Load {
    bytes: AtomicUsize,
    freed: Notify,
    /// Bodies left out because of `MAX_QUEUED_HARD`.
    left_out: AtomicU64,
}

impl Load {
    /// Take a share of the queue, if it is below `limit`.
    fn try_take(self: &Arc<Self>, limit: usize, bytes: usize) -> Option<Share> {
        let free = |now| (now < limit).then_some(now + bytes);
        self.bytes
            .try_update(Ordering::AcqRel, Ordering::Acquire, free)
            .ok()?;
        Some(Share {
            load: self.clone(),
            bytes,
        })
    }

    /// The same, waiting while it is not.
    async fn take_below(self: &Arc<Self>, limit: usize, bytes: usize) -> Share {
        loop {
            // The usual case touches no lock.
            if let Some(share) = self.try_take(limit, bytes) {
                return share;
            }
            let freed = self.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            // Room made before the line above would not wake it.
            if let Some(share) = self.try_take(limit, bytes) {
                return share;
            }
            freed.await;
        }
    }
}

/// Part of the queue, given back when dropped: after the commit, or with a closed queue.
struct Share {
    load: Arc<Load>,
    bytes: usize,
}

impl Drop for Share {
    fn drop(&mut self) {
        if self.bytes > 0 {
            self.load.bytes.fetch_sub(self.bytes, Ordering::AcqRel);
            self.load.freed.notify_waiters();
        }
    }
}

struct Queued {
    op: Op,
    share: Share,
}

#[derive(Debug, Default, Clone)]
pub struct FlowFilter {
    pub limit: Option<u32>,
    pub before_id: Option<u64>,
    pub after_id: Option<u64>,
    pub q: Option<String>,
    pub scope_only: bool,
    pub source: Option<String>,
    pub method: Option<String>,
    /// `200` or `4xx`.
    pub status: Option<String>,
    pub host: Option<String>,
    pub mime: Option<String>,
    pub search_bodies: bool,
}

pub struct Store {
    /// Sending never blocks and takes no lock.
    tx: mpsc::Sender<Queued>,
    load: Arc<Load>,
    /// Jobs that need not wait for the queue.
    urgent: mpsc::Sender<Urgent>,
    fences: AtomicU64,
    disk: Arc<Disk>,
    /// Bytes kept of WebSocket messages that inflated out of proportion, since the start.
    pub ws_excess: AtomicU64,
    writer: Mutex<Option<std::thread::JoinHandle<()>>>,
    path: PathBuf,
    readers: Mutex<Vec<Connection>>,
    next_flow: AtomicU64,
    next_ws: AtomicU64,
    /// First free attack id when the store was opened.
    pub next_attack: u64,
}

impl Store {
    pub fn open(path: &Path, events: Events) -> Result<Arc<Store>> {
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "journal_size_limit", 64 << 20)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA)?;
        add_columns(&conn)?;
        // Flows that were pending when the program last stopped will never finish.
        conn.execute(
            "UPDATE flows SET error = 'interrupted' WHERE status IS NULL AND error IS NULL",
            [],
        )?;
        conn.execute(
            "UPDATE attacks SET state = 'stopped' WHERE state IN ('running', 'paused')",
            [],
        )?;
        let max = |t: &str| -> Result<u64> {
            Ok(
                conn.query_row(&format!("SELECT COALESCE(MAX(id), 0) FROM {t}"), [], |r| {
                    r.get(0)
                })?,
            )
        };
        let next_flow = AtomicU64::new(max("flows")? + 1);
        let next_ws = AtomicU64::new(max("ws_messages")? + 1);
        let next_attack = max("attacks")? + 1;
        let (tx, rx) = mpsc::channel();
        let (urgent, urgent_rx) = mpsc::channel();
        let disk = Arc::<Disk>::default();
        let meter = Meter::new(&conn, disk.clone());
        let writer = std::thread::Builder::new()
            .name("hermaion-store".into())
            .spawn(move || write_loop(conn, rx, urgent_rx, events, meter))?;
        Ok(Arc::new(Store {
            tx,
            load: Arc::default(),
            urgent,
            fences: AtomicU64::new(0),
            disk,
            ws_excess: AtomicU64::new(0),
            writer: Mutex::new(Some(writer)),
            path: path.to_path_buf(),
            readers: Mutex::new(Vec::new()),
            next_flow,
            next_ws,
            next_attack,
        }))
    }

    /// How much of the disk the project uses, as of the last commit.
    pub fn storage(&self) -> Storage {
        self.disk.state()
    }

    /// The size from which bodies are no longer stored; 0 means no limit.
    pub fn set_max_size(&self, bytes: u64) {
        self.disk.limit.store(bytes, Ordering::Release);
        self.send(Op::Nudge);
    }

    /// Bytes waiting to be written.
    pub fn queued(&self) -> usize {
        self.load.bytes.load(Ordering::Acquire)
    }

    /// Commit what is queued and stop the writer.
    pub fn close(&self) {
        self.send(Op::Shutdown);
        if let Some(h) = self.writer.lock().unwrap().take() {
            let _ = h.join();
        }
    }

    /// Queue without waiting. Callers that can produce a lot wait in `room` first.
    fn send(&self, mut op: Op) {
        let mut bytes = op.cost();
        if let Op::Message { msg, .. } = &mut op {
            let queued = self.load.bytes.load(Ordering::Acquire);
            if queued > 0 && queued + bytes > MAX_QUEUED_HARD && !msg.body.is_empty() {
                bytes -= msg.body.capacity();
                msg.body = Vec::new();
                msg.truncated = true;
                if self.load.left_out.fetch_add(1, Ordering::Relaxed) == 0 {
                    tracing::warn!("the disk is too slow: some bodies are not recorded");
                }
            }
        }
        self.load.bytes.fetch_add(bytes, Ordering::AcqRel);
        self.push(op, bytes);
    }

    /// Queue an operation whose bytes are already counted.
    fn push(&self, op: Op, bytes: usize) {
        let share = Share {
            load: self.load.clone(),
            bytes,
        };
        // An error only means the store has been closed; the share is given back either way.
        let _ = self.tx.send(Queued { op, share });
    }

    /// Wait until the writer has caught up enough to take more. The proxy does so before each
    /// request and each response, which slows the connection being recorded and no other.
    pub async fn room(&self) {
        if self.load.bytes.load(Ordering::Acquire) >= MAX_QUEUED {
            drop(self.load.take_below(MAX_QUEUED, 0).await);
        }
    }

    /// Record messages of one WebSocket, waiting for room. This is the only way they are added.
    pub async fn record_ws(&self, flow_id: u64, rows: Vec<WsRow>) {
        let first_id = self.next_ws.fetch_add(rows.len() as u64, Ordering::Relaxed);
        let op = Op::Ws {
            flow_id,
            first_id,
            rows,
        };
        let mut share = self.load.take_below(MAX_QUEUED_WS, op.cost()).await;
        self.push(op, std::mem::take(&mut share.bytes));
    }

    pub fn new_flow_id(&self) -> u64 {
        self.next_flow.fetch_add(1, Ordering::Relaxed)
    }

    /// The highest id given out so far.
    pub fn last_flow_id(&self) -> u64 {
        self.next_flow.load(Ordering::Relaxed).saturating_sub(1)
    }

    pub fn insert_flow(&self, flow: Flow) {
        self.send(Op::Insert(flow));
    }

    /// Updates everything except `comment` and `highlight`, which belong to the user.
    pub fn update_flow(&self, flow: Flow) {
        self.send(Op::Update(flow));
    }

    pub fn put_message(&self, flow_id: u64, kind: MsgKind, msg: StoredMessage) {
        self.send(Op::Message { flow_id, kind, msg });
    }

    pub fn put_meta(&self, flow_id: u64, tls: Option<TlsInfo>, remote_addr: Option<String>) {
        self.send(Op::Meta {
            flow_id,
            tls,
            remote_addr,
        });
    }

    /// Run on the writer thread, in order with the queued writes.
    pub async fn write<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Connection, &Events) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = oneshot::channel();
        self.send(Op::Job(Box::new(move |c, e| {
            let _ = tx.send(f(c, e));
        })));
        rx.await.map_err(|_| Closed)?
    }

    /// Run on the writer thread before what is queued. For writes that depend on nothing in the
    /// queue, so the user does not wait behind recorded traffic.
    async fn write_now<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Connection, &Events) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = oneshot::channel();
        let _ = self.urgent.send(Box::new(move |c, e, _| {
            let _ = tx.send(f(c, e));
        }));
        self.send(Op::Nudge);
        rx.await.map_err(|_| Closed)?
    }

    /// As `write_now`, for a change that also has to hold for what is queued: `f` enters it in
    /// [`Ahead`] under the number it is given.
    async fn write_ahead<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Connection, &Events, &mut Ahead, u64) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = oneshot::channel();
        let fence = self.fences.fetch_add(1, Ordering::Relaxed);
        let _ = self.urgent.send(Box::new(move |c, e, ahead| {
            let _ = tx.send(f(c, e, ahead, fence));
        }));
        // After the job, so the writer never meets a fence whose job it has not seen.
        self.send(Op::Fence(fence));
        rx.await.map_err(|_| Closed)?
    }

    /// Wait for everything sent so far, but not for long. False when it was not done in time.
    async fn settle(&self) -> Result<bool> {
        match tokio::time::timeout(SETTLE, self.write(|_, _| Ok(()))).await {
            Ok(done) => done.map(|()| true),
            Err(_) => Ok(false),
        }
    }

    /// Run on a blocking thread against a read connection. It sees all earlier writes, unless
    /// the writer is more than 250 ms behind: then it sees what is there.
    pub async fn read<T: Send + 'static>(
        self: &Arc<Self>,
        f: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.settle().await?;
        self.on_reader(f).await
    }

    /// As `read`, but sees all earlier writes however long that takes.
    pub async fn read_settled<T: Send + 'static>(
        self: &Arc<Self>,
        f: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.write(|_, _| Ok(())).await?;
        self.on_reader(f).await
    }

    async fn on_reader<T: Send + 'static>(
        self: &Arc<Self>,
        f: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            let pooled = store.readers.lock().unwrap().pop();
            let conn = match pooled {
                Some(c) => c,
                None => {
                    let c = Connection::open(&store.path)?;
                    c.busy_timeout(Duration::from_secs(5))?;
                    c
                }
            };
            let out = f(&conn);
            let mut pool = store.readers.lock().unwrap();
            if pool.len() < 4 {
                pool.push(conn);
            }
            out
        })
        .await?
    }

    pub async fn flow(self: &Arc<Self>, id: u64) -> Result<Option<Flow>> {
        let settled = self.settle().await?;
        let flow = self.on_reader(move |c| get_flow(c, id)).await?;
        if settled || flow.is_some() {
            return Ok(flow);
        }
        // It may still be in the queue.
        self.read_settled(move |c| get_flow(c, id)).await
    }

    pub async fn flow_detail(
        self: &Arc<Self>,
        id: u64,
        decode: bool,
    ) -> Result<Option<FlowDetail>> {
        let settled = self.settle().await?;
        let detail = self.on_reader(move |c| get_detail(c, id, decode)).await?;
        let whole = detail.as_ref().is_some_and(|d| {
            d.flow.is_websocket
                || d.flow.duration_ms.is_some() && (d.response.is_some() || d.flow.error.is_some())
        });
        if settled || whole {
            return Ok(detail);
        }
        // The rest of it may still be in the queue.
        self.read_settled(move |c| get_detail(c, id, decode)).await
    }

    /// Newest first, with the number of flows matching the filters (ignoring paging). Long
    /// texts of a flow are cut to 4 KiB here; `flow` and `flow_detail` have them whole.
    pub async fn list(self: &Arc<Self>, filter: FlowFilter) -> Result<(Vec<Flow>, u64)> {
        self.read(move |c| list_flows(c, &filter)).await
    }

    pub async fn count(self: &Arc<Self>) -> Result<u64> {
        self.read(|c| Ok(c.query_row("SELECT COUNT(*) FROM flows", [], |r| r.get(0))?))
            .await
    }

    pub async fn annotate(
        &self,
        id: u64,
        comment: Option<String>,
        highlight: Option<Option<String>>,
    ) -> Result<Option<Flow>> {
        if self.flow_is_stored(id).await? {
            self.write_now(move |c, e| annotate(c, e, id, comment, highlight))
                .await
        } else {
            self.write(move |c, e| annotate(c, e, id, comment, highlight))
                .await
        }
    }

    async fn flow_is_stored(&self, id: u64) -> Result<bool> {
        self.write_now(move |c, _| Ok(get_flow(c, id)?.is_some()))
            .await
    }

    /// Delete the listed flows, or all of them, those still queued included. Returns how many
    /// were in the database.
    pub async fn delete(&self, ids: Option<Vec<u64>>) -> Result<u64> {
        self.write_ahead(move |c, events, ahead, fence| {
            let tx = c.unchecked_transaction()?;
            let deleted = match &ids {
                None => {
                    let n = tx.execute("DELETE FROM flows", [])?;
                    tx.execute("DELETE FROM messages", [])?;
                    tx.execute("DELETE FROM ws_messages", [])?;
                    n
                }
                Some(ids) => {
                    let mut n = 0;
                    for id in ids {
                        n += tx.execute("DELETE FROM flows WHERE id = ?1", [id])?;
                        tx.execute("DELETE FROM messages WHERE flow_id = ?1", [id])?;
                        tx.execute("DELETE FROM ws_messages WHERE flow_id = ?1", [id])?;
                    }
                    n
                }
            };
            tx.commit()?;
            let ids = ids.map(HashSet::from_iter);
            ahead.deleted.push((fence, ids));
            events.send(Event::FlowsCleared);
            Ok(deleted as u64)
        })
        .await
    }

    /// Messages of one WebSocket in order, up to `limit`.
    pub async fn ws_messages(
        self: &Arc<Self>,
        flow_id: u64,
        after_id: u64,
        limit: u32,
    ) -> Result<Vec<WsMessage>> {
        self.read(move |c| Ok(ws_page(c, flow_id, after_id, limit, usize::MAX)?.0))
            .await
    }

    /// As `ws_messages`, but ends early once 16 MiB of payload are in the answer. The flag says
    /// whether more messages follow.
    pub async fn ws_page(
        self: &Arc<Self>,
        flow_id: u64,
        after_id: u64,
        limit: u32,
    ) -> Result<(Vec<WsMessage>, bool)> {
        self.read(move |c| ws_page(c, flow_id, after_id, limit, WS_PAGE_BYTES))
            .await
    }

    /// Recompute `in_scope` on every flow after the scope changed.
    pub async fn rescope(&self, scope: Arc<CompiledScope>) -> Result<()> {
        self.write_ahead(move |c, _, ahead, _| {
            ahead.scope = Some(scope.clone());
            c.create_scalar_function("in_scope", 4, FunctionFlags::SQLITE_UTF8, move |ctx| {
                let scheme: String = ctx.get(0)?;
                let host: String = ctx.get(1)?;
                let port: u16 = ctx.get(2)?;
                let path: String = ctx.get(3)?;
                Ok(scope.matches(&scheme, &host, port, &path))
            })?;
            c.execute(
                "UPDATE flows SET in_scope = in_scope(scheme, host, port, path)",
                [],
            )?;
            c.remove_function("in_scope", 4)?;
            Ok(())
        })
        .await
    }

    pub async fn insert_attack(&self, a: Attack) -> Result<()> {
        self.write(move |c, _| {
            c.execute(
                "INSERT INTO attacks(id, name, state, mode, scheme, host, port, total, sent, created) \
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    a.id, a.name, a.state, a.mode, a.target.scheme, a.target.host, a.target.port,
                    a.total, a.sent, a.created
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub fn put_attack_result(&self, attack_id: u64, sent: u64, row: AttackResult) {
        self.send(Op::AttackResult {
            attack_id,
            sent,
            row,
        });
    }

    pub fn put_attack_state(&self, attack_id: u64, state: &str) {
        self.send(Op::AttackState {
            attack_id,
            state: state.into(),
        });
    }

    /// Every attack, or one, oldest first.
    pub async fn attacks(self: &Arc<Self>, id: Option<u64>) -> Result<Vec<Attack>> {
        self.read_settled(move |c| {
            let mut st = c.prepare_cached(
                "SELECT id, name, state, mode, scheme, host, port, total, sent, created \
                 FROM attacks WHERE ?1 IS NULL OR id = ?1 ORDER BY id",
            )?;
            let rows = st.query_map([id], |r| {
                Ok(Attack {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    state: r.get(2)?,
                    mode: r.get(3)?,
                    target: Target {
                        scheme: r.get(4)?,
                        host: r.get(5)?,
                        port: r.get(6)?,
                    },
                    total: r.get(7)?,
                    sent: r.get(8)?,
                    created: r.get(9)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    pub async fn attack_results(
        self: &Arc<Self>,
        attack_id: u64,
        after_n: u64,
        limit: u32,
    ) -> Result<Vec<AttackResult>> {
        // Larger than any id SQLite can hold means "after everything".
        let after_n = after_n.min(i64::MAX as u64);
        self.read_settled(move |c| {
            let mut st = c.prepare_cached(
                "SELECT n, payloads, flow_id, status, resp_len, duration_ms, error, \
                 reused, retried \
                 FROM attack_results WHERE attack_id = ?1 AND n > ?2 ORDER BY n LIMIT ?3",
            )?;
            let rows = st.query_map(params![attack_id, after_n, limit], |r| {
                Ok(AttackResult {
                    n: r.get(0)?,
                    payloads: serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or_default(),
                    flow_id: r.get(2)?,
                    status: r.get(3)?,
                    resp_len: r.get(4)?,
                    duration_ms: r.get(5)?,
                    error: r.get(6)?,
                    reused: r.get(7)?,
                    retried: r.get(8)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// Whether there was such an attack. Its flows stay.
    pub async fn delete_attack(&self, id: u64) -> Result<bool> {
        self.write(move |c, _| {
            let tx = c.unchecked_transaction()?;
            let n = tx.execute("DELETE FROM attacks WHERE id = ?1", [id])?;
            tx.execute("DELETE FROM attack_results WHERE attack_id = ?1", [id])?;
            tx.commit()?;
            Ok(n > 0)
        })
        .await
    }

    pub async fn kv_get(self: &Arc<Self>, key: &'static str) -> Result<Option<String>> {
        // `kv_set` returns after the commit, so there is nothing to wait for.
        self.on_reader(move |c| {
            Ok(
                c.query_row("SELECT value FROM kv WHERE key = ?1", [key], |r| r.get(0))
                    .optional()?,
            )
        })
        .await
    }

    pub async fn kv_set(&self, key: &'static str, value: String) -> Result<()> {
        self.write_now(move |c, _| {
            c.execute(
                "INSERT INTO kv(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
                params![key, value],
            )?;
            Ok(())
        })
        .await
    }
}

fn get_flow(c: &Connection, id: u64) -> Result<Option<Flow>> {
    Ok(
        c.prepare_cached(&format!("SELECT {FLOW_COLS} FROM flows WHERE id = ?1"))?
            .query_row([id], row_to_flow)
            .optional()?,
    )
}

fn get_message(c: &Connection, id: u64, kind: MsgKind) -> Result<Option<StoredMessage>> {
    Ok(c.prepare_cached(
        "SELECT head, body, truncated FROM messages WHERE flow_id = ?1 AND kind = ?2",
    )?
    .query_row(params![id, kind as u8], |r| {
        Ok(StoredMessage {
            head: r.get(0)?,
            body: r.get(1)?,
            truncated: r.get(2)?,
        })
    })
    .optional()?)
}

fn get_detail(c: &Connection, id: u64, decode: bool) -> Result<Option<FlowDetail>> {
    let Some(flow) = get_flow(c, id)? else {
        return Ok(None);
    };
    let (tls, remote_addr) = c.query_row(
        "SELECT tls_version, tls_cipher, tls_verified, remote_addr FROM flows WHERE id = ?1",
        [id],
        |r| {
            let tls = match r.get::<_, Option<String>>(0)? {
                Some(version) => Some(TlsInfo {
                    version,
                    cipher: r.get(1)?,
                    verified: r.get(2)?,
                }),
                None => None,
            };
            Ok((tls, r.get(3)?))
        },
    )?;
    let msg = |kind: MsgKind| -> Result<Option<Message>> {
        Ok(get_message(c, id, kind)?.map(|m| m.to_message(decode)))
    };
    Ok(Some(FlowDetail {
        request: msg(MsgKind::Request)?
            .unwrap_or_else(|| StoredMessage::default().to_message(false)),
        response: msg(MsgKind::Response)?,
        original_request: msg(MsgKind::OriginalRequest)?,
        original_response: msg(MsgKind::OriginalResponse)?,
        tls,
        remote_addr,
        flow,
    }))
}

fn annotate(
    c: &Connection,
    events: &Events,
    id: u64,
    comment: Option<String>,
    highlight: Option<Option<String>>,
) -> Result<Option<Flow>> {
    if let Some(comment) = comment {
        c.execute(
            "UPDATE flows SET comment = ?2 WHERE id = ?1",
            params![id, comment],
        )?;
    }
    if let Some(highlight) = highlight {
        c.execute(
            "UPDATE flows SET highlight = ?2 WHERE id = ?1",
            params![id, highlight],
        )?;
    }
    let flow = get_flow(c, id)?;
    if let Some(flow) = &flow {
        events.send(Event::FlowUpdate { flow: flow.clone() });
    }
    Ok(flow)
}

fn ws_page(
    c: &Connection,
    flow_id: u64,
    after_id: u64,
    limit: u32,
    max_bytes: usize,
) -> Result<(Vec<WsMessage>, bool)> {
    let mut st = c.prepare_cached(
        "SELECT id, ts, dir, opcode, data, len FROM ws_messages \
         WHERE flow_id = ?1 AND id > ?2 ORDER BY id LIMIT ?3",
    )?;
    // One more than asked for shows whether there is more.
    let after_id = after_id.min(i64::MAX as u64);
    let mut rows = st.query(params![flow_id, after_id, limit as u64 + 1])?;
    let mut page = Vec::new();
    let mut bytes = 0;
    while let Some(r) = rows.next()? {
        if page.len() == limit as usize || bytes >= max_bytes {
            return Ok((page, true));
        }
        let data = r.get_ref(4)?.as_blob()?;
        bytes += data.len();
        page.push(WsMessage {
            id: r.get(0)?,
            flow_id,
            ts: r.get(1)?,
            dir: r.get(2)?,
            opcode: r.get(3)?,
            data_b64: B64.encode(data),
            len: r.get(5)?,
            stored: data.len() as u64,
        });
    }
    Ok((page, false))
}

/// The filters that SQLite answers, with their arguments.
fn conditions(f: &FlowFilter) -> Result<(Vec<String>, Vec<Value>)> {
    let mut wheres: Vec<String> = Vec::new();
    let mut args: Vec<Value> = Vec::new();
    let mut equal = |column: &str, value: Value| {
        args.push(value);
        wheres.push(format!("{column} = ?{}", args.len()));
    };
    if f.scope_only {
        equal("in_scope", 1.into());
    }
    if let Some(v) = &f.source {
        equal("source", v.clone().into());
    }
    if let Some(v) = &f.method {
        equal("method", v.to_ascii_uppercase().into());
    }
    if let Some(v) = &f.host {
        equal("host", v.to_ascii_lowercase().into());
    }
    if let Some(v) = &f.mime {
        equal("mime", v.clone().into());
    }
    if let Some(v) = &f.status {
        let class = v.strip_suffix("xx").and_then(|d| d.parse::<i64>().ok());
        match (class, v.parse::<i64>()) {
            // Spelled as in the index, whose entries for one class are in id order.
            (Some(d), _) => equal("status / 100", d.clamp(1, 9).into()),
            (None, Ok(code)) => equal("status", code.into()),
            _ => {
                return Err(anyhow!(
                    "status must be a code like 200 or a class like 4xx"
                ));
            }
        }
    }
    Ok((wheres, args))
}

fn clause(wheres: &[String]) -> String {
    if wheres.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", wheres.join(" AND "))
    }
}

/// See [`Store::list`]. Interrupting the connection ends it.
pub(crate) fn list_flows(c: &Connection, f: &FlowFilter) -> Result<(Vec<Flow>, u64)> {
    let (wheres, args) = conditions(f)?;
    let limit = f.limit.unwrap_or(200).min(1000) as usize;
    let mut window = wheres.clone();
    if let Some(id) = f.before_id {
        window.push(format!("id < {}", id.min(i64::MAX as u64)));
    }
    if let Some(id) = f.after_id {
        window.push(format!("id > {}", id.min(i64::MAX as u64)));
    }
    if let Some(q) = f.q.as_deref().filter(|q| !q.is_empty()) {
        return search(c, f, q, limit, (wheres, window, args));
    }
    let total = c.query_row(
        &format!("SELECT COUNT(*) FROM flows{}", clause(&wheres)),
        params_from_iter(&args),
        |r| r.get(0),
    )?;
    let mut st = c.prepare(&format!(
        "SELECT {FLOW_COLS} FROM flows{} ORDER BY id DESC LIMIT {limit}",
        clause(&window)
    ))?;
    let mut flows = st
        .query_map(params_from_iter(&args), row_to_flow)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    flows.iter_mut().for_each(events::cut_flow);
    Ok((flows, total))
}

/// A text search reads every flow once: first those the page is taken from, then the others,
/// which only count.
fn search(
    c: &Connection,
    f: &FlowFilter,
    q: &str,
    limit: usize,
    (wheres, window, args): (Vec<String>, Vec<String>, Vec<Value>),
) -> Result<(Vec<Flow>, u64)> {
    let needle = q.to_ascii_lowercase();
    let finder = memchr::memmem::Finder::new(needle.as_bytes());
    let started = Instant::now();
    let mut text = Vec::new();
    let mut found = Vec::new();
    let mut total = 0;
    let mut others = wheres;
    others.push(format!(
        "NOT (id < {} AND id > {})",
        f.before_id
            .map_or(i64::MAX, |id| id.min(i64::MAX as u64) as i64),
        f.after_id.map_or(-1, |id| id.min(i64::MAX as u64) as i64),
    ));
    let paged = f.before_id.is_some() || f.after_id.is_some();
    for (first, wheres) in [(true, &window), (false, &others)] {
        if !first && !paged {
            break;
        }
        let mut st = c.prepare(&format!(
            "SELECT id, method, scheme, host, port, path, status, mime, comment \
             FROM flows{} ORDER BY id DESC",
            clause(wheres)
        ))?;
        let mut rows = st.query(params_from_iter(&args))?;
        while let Some(r) = rows.next()? {
            let id: u64 = r.get(0)?;
            text.clear();
            describe(r, &mut text)?;
            text.make_ascii_lowercase();
            let mut hit = finder.find(&text).is_some();
            if !hit && f.search_bodies {
                if started.elapsed() > MAX_SEARCH {
                    return Err(anyhow!(
                        "the search in bodies took too long: narrow it with a host, method, \
                         status or type filter"
                    ));
                }
                for kind in [MsgKind::Request, MsgKind::Response] {
                    if let Some(m) = get_message(c, id, kind)? {
                        let (mut raw, _) = StoredMessage {
                            truncated: true,
                            ..m
                        }
                        .raw(true);
                        raw.make_ascii_lowercase();
                        hit = finder.find(&raw).is_some();
                    }
                    if hit {
                        break;
                    }
                }
            }
            if hit {
                total += 1;
                if first && found.len() < limit {
                    found.push(id);
                }
            }
        }
    }
    let mut flows = Vec::with_capacity(found.len());
    for id in found {
        if let Some(mut flow) = get_flow(c, id)? {
            events::cut_flow(&mut flow);
            flows.push(flow);
        }
    }
    Ok((flows, total))
}

/// What a text search looks at: `METHOD scheme://host:port/path status mime comment`.
/// Runs for every flow, so it copies bytes instead of formatting.
fn describe(r: &Row, out: &mut Vec<u8>) -> Result<()> {
    use rusqlite::types::ValueRef;
    let parts: [(usize, &[u8]); 8] = [
        (1, b" "),
        (2, b"://"),
        (3, b":"),
        (4, b""),
        (5, b" "),
        (6, b" "),
        (7, b" "),
        (8, b""),
    ];
    for (column, after) in parts {
        match r.get_ref(column)? {
            ValueRef::Text(t) => out.extend_from_slice(t),
            ValueRef::Integer(n) => {
                let (mut digits, mut at, mut n) = ([0; 20], 20, n.unsigned_abs());
                while n > 0 || at == 20 {
                    at -= 1;
                    digits[at] = b'0' + (n % 10) as u8;
                    n /= 10;
                }
                out.extend_from_slice(&digits[at..]);
            }
            _ => {}
        }
        out.extend_from_slice(after);
    }
    Ok(())
}

/// Events of one transaction, sent after the commit.
struct Announce {
    events: Vec<Event>,
    listening: bool,
    /// Flows that already have their `ws.more` in this transaction.
    more: Vec<u64>,
    window: Instant,
    ws_events: usize,
    ws_bytes: usize,
}

impl Announce {
    fn new() -> Announce {
        Announce {
            events: Vec::new(),
            listening: false,
            more: Vec::new(),
            window: Instant::now(),
            ws_events: 0,
            ws_bytes: 0,
        }
    }

    fn begin(&mut self, events: &Events) {
        self.listening = events.has_listeners();
        self.more.clear();
        if self.window.elapsed() >= WS_EVENT_WINDOW {
            self.window = Instant::now();
            (self.ws_events, self.ws_bytes) = (0, 0);
        }
    }

    fn push(&mut self, event: Event) {
        if self.listening {
            self.events.push(event);
        }
    }

    fn ws(&mut self, flow_id: u64, id: u64, row: &WsRow) {
        if !self.listening || self.more.contains(&flow_id) {
            return;
        }
        if self.ws_events >= WS_EVENTS || self.ws_bytes >= WS_EVENT_BYTES {
            self.more.push(flow_id);
            self.events.push(Event::WsMore { flow_id });
            return;
        }
        let preview = &row.data[..row.data.len().min(events::WS_PREVIEW)];
        self.ws_events += 1;
        self.ws_bytes += preview.len();
        self.events.push(Event::WsMessage {
            message: WsMessage {
                id,
                flow_id,
                ts: row.ts,
                dir: row.dir().into(),
                opcode: row.opcode.into(),
                data_b64: B64.encode(preview),
                len: row.len,
                stored: row.data.len() as u64,
            },
        });
    }
}

fn write_loop(
    conn: Connection,
    rx: mpsc::Receiver<Queued>,
    urgent: mpsc::Receiver<Urgent>,
    events: Events,
    mut meter: Meter,
) {
    let mut ahead = Ahead::default();
    let mut announce = Announce::new();
    let mut stop = false;
    while !stop && let Ok(first) = rx.recv() {
        let mut next = Some(first);
        let mut job = None;
        let mut fence = None;
        // Given back after the commit.
        let mut shares = Vec::new();
        announce.begin(&events);
        if let Err(e) = conn.execute_batch("BEGIN") {
            tracing::error!("store: {e}");
        }
        let mut bytes = 0;
        while let Some(Queued { mut op, share }) = next.take() {
            bytes += share.bytes;
            shares.push(share);
            match op {
                Op::Job(j) => job = Some(j),
                Op::Nudge => {}
                Op::Fence(n) => fence = Some(n),
                Op::Shutdown => stop = true,
                _ => {
                    let admitted = match &mut op {
                        Op::Insert(flow) => ahead.admit(flow),
                        _ => true,
                    };
                    meter.trim(&mut op);
                    if admitted && let Err(e) = apply(&conn, op, &mut announce) {
                        tracing::error!("store: {e}");
                    }
                    if shares.len() < BATCH_OPS && bytes < BATCH_BYTES {
                        next = rx.try_recv().ok();
                    }
                }
            }
        }
        if let Err(e) = conn.execute_batch("COMMIT") {
            tracing::error!("store: commit: {e}");
            let _ = conn.execute_batch("ROLLBACK");
            announce.events.clear();
        }
        // Events go out after the commit, so whoever receives one can read the row.
        for event in announce.events.drain(..) {
            events.send(event);
        }
        give_back(shares);
        while let Ok(job) = urgent.try_recv() {
            job(&conn, &events, &mut ahead);
        }
        if let Some(fence) = fence {
            ahead.passed(fence);
        }
        // Before the job: whoever waits for it can read the size.
        meter.look(&conn);
        meter.announce(&events);
        if let Some(job) = job {
            job(&conn, &events);
        }
    }
}

/// All at once, so that waiters wake once.
fn give_back(mut shares: Vec<Share>) {
    let bytes = shares
        .iter_mut()
        .map(|s| std::mem::take(&mut s.bytes))
        .sum();
    if let Some(mut last) = shares.pop() {
        last.bytes = bytes;
    }
}

fn apply(c: &Connection, op: Op, events: &mut Announce) -> rusqlite::Result<()> {
    match op {
        Op::Insert(f) => {
            c.prepare_cached(&format!(
                "INSERT INTO flows({FLOW_COLS}) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22)"
            ))?
            .execute(params![
                f.id, f.ts, f.source, f.method, f.scheme, f.host, f.port, f.path, f.http_version,
                f.status, f.req_len, f.resp_len, f.mime, f.duration_ms, f.in_scope,
                f.is_websocket, f.edited, f.error, f.comment, f.highlight, f.reused, f.retried
            ])?;
            events.push(Event::FlowNew { flow: f });
        }
        Op::Update(mut f) => {
            let kept = c
                .prepare_cached(
                    "UPDATE flows SET method=?2, path=?3, http_version=?4, status=?5, req_len=?6, \
                     resp_len=?7, mime=?8, duration_ms=?9, is_websocket=?10, edited=?11, error=?12, \
                     reused=?13, retried=?14 \
                     WHERE id=?1 RETURNING comment, highlight, in_scope",
                )?
                .query_row(
                    params![
                        f.id,
                        f.method,
                        f.path,
                        f.http_version,
                        f.status,
                        f.req_len,
                        f.resp_len,
                        f.mime,
                        f.duration_ms,
                        f.is_websocket,
                        f.edited,
                        f.error,
                        f.reused,
                        f.retried
                    ],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            // No row means the user deleted the flow while it was still running.
            if let Some((comment, highlight, in_scope)) = kept {
                (f.comment, f.highlight, f.in_scope) = (comment, highlight, in_scope);
                events.push(Event::FlowUpdate { flow: f });
            }
        }
        Op::Message { flow_id, kind, msg } => {
            c.prepare_cached(
                "INSERT OR REPLACE INTO messages(flow_id, kind, head, body, truncated) \
                 SELECT ?1, ?2, ?3, ?4, ?5 WHERE EXISTS (SELECT 1 FROM flows WHERE id = ?1)",
            )?
            .execute(params![
                flow_id,
                kind as u8,
                msg.head,
                msg.body,
                msg.truncated
            ])?;
        }
        Op::Meta {
            flow_id,
            tls,
            remote_addr,
        } => {
            c.prepare_cached(
                "UPDATE flows SET tls_version=?2, tls_cipher=?3, tls_verified=?4, remote_addr=?5 WHERE id=?1",
            )?
            .execute(params![
                flow_id,
                tls.as_ref().map(|t| &t.version),
                tls.as_ref().map(|t| &t.cipher),
                tls.as_ref().map(|t| t.verified),
                remote_addr
            ])?;
        }
        Op::Ws {
            flow_id,
            first_id,
            rows,
        } => {
            let known = c
                .prepare_cached("SELECT 1 FROM flows WHERE id = ?1")?
                .exists([flow_id])?;
            if !known {
                return Ok(());
            }
            let mut st = c.prepare_cached(
                "INSERT INTO ws_messages(id, flow_id, ts, dir, opcode, data, len) \
                 VALUES(?1,?2,?3,?4,?5,?6,?7)",
            )?;
            for (id, row) in (first_id..).zip(&rows) {
                st.execute(params![
                    id,
                    flow_id,
                    row.ts,
                    row.dir(),
                    row.opcode,
                    row.data,
                    row.len
                ])?;
                events.ws(flow_id, id, row);
            }
        }
        Op::AttackResult {
            attack_id,
            sent,
            row,
        } => {
            let known = c
                .prepare_cached("UPDATE attacks SET sent = ?2 WHERE id = ?1")?
                .execute(params![attack_id, sent])?;
            // Zero means the attack was deleted while it was running.
            if known > 0 {
                let payloads = serde_json::to_string(&row.payloads).unwrap_or_default();
                c.prepare_cached(
                    "INSERT OR REPLACE INTO attack_results(attack_id, n, payloads, flow_id, status, \
                     resp_len, duration_ms, error, reused, retried) \
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                )?
                .execute(params![
                    attack_id,
                    row.n,
                    payloads,
                    row.flow_id,
                    row.status,
                    row.resp_len,
                    row.duration_ms,
                    row.error,
                    row.reused,
                    row.retried
                ])?;
            }
        }
        Op::AttackState { attack_id, state } => {
            c.prepare_cached("UPDATE attacks SET state = ?2 WHERE id = ?1")?
                .execute(params![attack_id, state])?;
        }
        Op::Job(_) | Op::Nudge | Op::Fence(_) | Op::Shutdown => unreachable!("handled by the loop"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn filled(n: u64) -> (tempfile::TempDir, Arc<Store>) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db"), Events::default()).unwrap();
        for i in 0..n {
            store.insert_flow(Flow {
                id: store.new_flow_id(),
                method: "GET".into(),
                scheme: "http".into(),
                host: format!("h{}.test", i % 2),
                path: format!("/Item/{i}"),
                status: Some(if i % 10 == 0 { 404 } else { 200 }),
                mime: Some("html".into()),
                source: "proxy".into(),
                ..Default::default()
            });
        }
        store.write(|_, _| Ok(())).await.unwrap();
        (dir, store)
    }

    /// The newest matches are read off an index, however many flows there are.
    #[tokio::test]
    async fn filters_neither_sort_nor_scan() {
        let (_dir, store) = filled(1).await;
        let some = |s: &str| Some(s.to_string());
        let filters = [
            FlowFilter::default(),
            FlowFilter {
                status: some("2xx"),
                ..Default::default()
            },
            FlowFilter {
                status: some("404"),
                ..Default::default()
            },
            FlowFilter {
                host: some("h1.test"),
                status: some("2xx"),
                ..Default::default()
            },
            FlowFilter {
                method: some("get"),
                scope_only: true,
                ..Default::default()
            },
            FlowFilter {
                mime: some("html"),
                source: some("proxy"),
                ..Default::default()
            },
        ];
        for f in filters {
            let (wheres, args) = conditions(&f).unwrap();
            let plan = store
                .read(move |c| {
                    let mut st = c.prepare(&format!(
                        "EXPLAIN QUERY PLAN SELECT {FLOW_COLS} FROM flows{} ORDER BY id DESC LIMIT 9",
                        clause(&wheres)
                    ))?;
                    let rows = st.query_map(params_from_iter(&args), |r| r.get::<_, String>(3))?;
                    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?.join("; "))
                })
                .await
                .unwrap();
            assert!(!plan.contains("TEMP B-TREE"), "{f:?}: {plan}");
            let filtered = f.status.is_some() || f.method.is_some() || f.mime.is_some();
            assert!(!filtered || plan.contains("USING INDEX"), "{f:?}: {plan}");
        }
    }

    #[tokio::test]
    async fn a_search_pages_and_counts_everything() {
        let (_dir, store) = filled(1000).await;
        let page = async |before_id, after_id, status: Option<&str>| {
            let f = FlowFilter {
                q: Some("ITEM/".into()),
                limit: Some(3),
                before_id,
                after_id,
                status: status.map(Into::into),
                ..Default::default()
            };
            let (flows, total) = store.list(f).await.unwrap();
            (flows.iter().map(|f| f.id).collect::<Vec<_>>(), total)
        };
        assert_eq!(page(None, None, None).await, (vec![1000, 999, 998], 1000));
        let find = async |q: &str| {
            let f = FlowFilter {
                q: Some(q.into()),
                ..Default::default()
            };
            store.list(f).await.unwrap().1
        };
        assert_eq!(find("get http://h0.test:0/item/10 404 html ").await, 1);
        assert_eq!(find("%").await, 0);
        assert_eq!(
            page(Some(998), None, None).await,
            (vec![997, 996, 995], 1000)
        );
        assert_eq!(page(None, Some(998), None).await, (vec![1000, 999], 1000));
        assert_eq!(page(Some(5), Some(2), None).await, (vec![4, 3], 1000));
        assert_eq!(
            page(None, None, Some("4xx")).await,
            (vec![991, 981, 971], 100)
        );
    }

    #[tokio::test]
    async fn the_hard_limit_leaves_out_bodies_and_says_so() {
        let (_dir, store) = filled(1).await;
        let id = store.new_flow_id();
        store.insert_flow(Flow {
            id,
            ..Default::default()
        });
        let (release, wait) = mpsc::channel();
        let held = store.write(move |_, _| Ok(wait.recv()?));
        let put = async {
            for _ in 0..300 {
                let msg = StoredMessage {
                    head: b"HTTP/1.1 200 OK\r\n\r\n".to_vec(),
                    body: vec![b'x'; 1 << 20],
                    truncated: false,
                };
                store.put_message(id, MsgKind::Response, msg);
            }
            let queued = store.load.bytes.load(Ordering::Relaxed);
            release.send(()).unwrap();
            queued
        };
        let (held, queued) = tokio::join!(held, put);
        held.unwrap();
        assert!(queued <= MAX_QUEUED_HARD, "{queued}");
        assert!(store.load.left_out.load(Ordering::Relaxed) > 40);
        // The last one was over the limit: its head is there, its body is not.
        store.write(|_, _| Ok(())).await.unwrap();
        let m = store
            .read(move |c| get_message(c, id, MsgKind::Response))
            .await
            .unwrap()
            .unwrap();
        assert!(m.truncated && m.body.is_empty() && !m.head.is_empty());
        assert_eq!(store.load.bytes.load(Ordering::Relaxed), 0);
        store.close();
        // A closed store takes nothing and holds nobody up.
        store.insert_flow(Flow::default());
        store.room().await;
    }

    /// A project made by an earlier version gets the columns that came later, and keeps its rows.
    #[tokio::test]
    async fn an_older_project_is_brought_up_to_date() {
        let (dir, store) = filled(3).await;
        store.close();
        drop(store);
        let path = dir.path().join("t.db");
        let c = Connection::open(&path).unwrap();
        for (table, column) in NEW_COLUMNS {
            c.execute_batch(&format!("ALTER TABLE {table} DROP COLUMN {column}"))
                .unwrap();
        }
        c.execute_batch("INSERT INTO attack_results VALUES(1, 0, '[]', 1, 200, 5, 1, NULL)")
            .unwrap();
        drop(c);
        for _ in 0..2 {
            let store = Store::open(&path, Events::default()).unwrap();
            let old = store.flow(1).await.unwrap().unwrap();
            assert!(!old.reused && !old.retried && old.path == "/Item/0");
            let id = store.new_flow_id();
            store.insert_flow(Flow {
                id,
                reused: true,
                retried: true,
                ..Default::default()
            });
            store.write(|_, _| Ok(())).await.unwrap();
            let new = store.flow(id).await.unwrap().unwrap();
            assert!(new.reused && new.retried);
            store.close();
        }
        let c = Connection::open(&path).unwrap();
        let marks = c.query_row("SELECT reused, retried FROM attack_results", [], |r| {
            Ok((r.get::<_, bool>(0)?, r.get::<_, bool>(1)?))
        });
        assert_eq!(marks.unwrap(), (false, false));
    }
}
