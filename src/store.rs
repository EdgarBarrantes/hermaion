//! One SQLite file per project. A single writer thread applies operations in the order they
//! were sent, so the proxy never waits for the disk. Reads use their own connections, after
//! a barrier that guarantees everything sent before them is committed.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use anyhow::{Context, Result, anyhow};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use rusqlite::{
    Connection, OptionalExtension, Row, functions::FunctionFlags, params, params_from_iter,
    types::Value,
};
use tokio::sync::oneshot;

use crate::events::{Event, Events};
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
CREATE INDEX IF NOT EXISTS flows_host ON flows(host, scheme, port);
CREATE INDEX IF NOT EXISTS flows_status ON flows(status);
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
";

const FLOW_COLS: &str = "id, ts, source, method, scheme, host, port, path, http_version, status, \
 req_len, resp_len, mime, duration_ms, in_scope, is_websocket, edited, error, comment, highlight";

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
    })
}

type Job = Box<dyn FnOnce(&Connection, &Events) + Send>;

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
        id: u64,
        flow_id: u64,
        ts: i64,
        outgoing: bool,
        opcode: &'static str,
        data: Vec<u8>,
        len: u64,
    },
    /// Runs on the writer thread, outside a transaction, after everything before it.
    Job(Job),
    Shutdown,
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
    /// Sending never blocks and takes no lock, so the proxy path can use it freely.
    tx: mpsc::Sender<Op>,
    writer: Mutex<Option<std::thread::JoinHandle<()>>>,
    path: PathBuf,
    readers: Mutex<Vec<Connection>>,
    next_flow: AtomicU64,
    next_ws: AtomicU64,
}

impl Store {
    pub fn open(path: &Path, events: Events) -> Result<Arc<Store>> {
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA)?;
        // Flows that were pending when the program last stopped will never finish.
        conn.execute(
            "UPDATE flows SET error = 'interrupted' WHERE status IS NULL AND error IS NULL",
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
        let (tx, rx) = mpsc::channel();
        let writer = std::thread::Builder::new()
            .name("hermes-store".into())
            .spawn(move || write_loop(conn, rx, events))?;
        Ok(Arc::new(Store {
            tx,
            writer: Mutex::new(Some(writer)),
            path: path.to_path_buf(),
            readers: Mutex::new(Vec::new()),
            next_flow,
            next_ws,
        }))
    }

    /// Commit what is queued and stop the writer.
    pub fn close(&self) {
        self.send(Op::Shutdown);
        if let Some(h) = self.writer.lock().unwrap().take() {
            let _ = h.join();
        }
    }

    fn send(&self, op: Op) {
        // An error only means the store has been closed.
        let _ = self.tx.send(op);
    }

    pub fn new_flow_id(&self) -> u64 {
        self.next_flow.fetch_add(1, Ordering::Relaxed)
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

    pub fn add_ws(
        &self,
        flow_id: u64,
        outgoing: bool,
        opcode: &'static str,
        data: Vec<u8>,
        len: u64,
    ) {
        let id = self.next_ws.fetch_add(1, Ordering::Relaxed);
        self.send(Op::Ws {
            id,
            flow_id,
            ts: now_ms(),
            outgoing,
            opcode,
            data,
            len,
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
        rx.await.map_err(|_| anyhow!("store is closed"))?
    }

    /// Run on a blocking thread against a read connection that sees all earlier writes.
    pub async fn read<T: Send + 'static>(
        self: &Arc<Self>,
        f: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.write(|_, _| Ok(())).await?;
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            let pooled = store.readers.lock().unwrap().pop();
            let conn = match pooled {
                Some(c) => c,
                None => {
                    let c = Connection::open(&store.path)?;
                    c.busy_timeout(std::time::Duration::from_secs(5))?;
                    register_functions(&c)?;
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
        self.read(move |c| get_flow(c, id)).await
    }

    pub async fn flow_detail(
        self: &Arc<Self>,
        id: u64,
        decode: bool,
    ) -> Result<Option<FlowDetail>> {
        self.read(move |c| {
            let Some(flow) = get_flow(c, id)? else { return Ok(None) };
            let (tls, remote_addr) = c.query_row(
                "SELECT tls_version, tls_cipher, tls_verified, remote_addr FROM flows WHERE id = ?1",
                [id],
                |r| {
                    let tls = match r.get::<_, Option<String>>(0)? {
                        Some(version) => Some(TlsInfo { version, cipher: r.get(1)?, verified: r.get(2)? }),
                        None => None,
                    };
                    Ok((tls, r.get(3)?))
                },
            )?;
            let msg = |kind: MsgKind| -> Result<Option<Message>> {
                Ok(get_message(c, id, kind)?.map(|m| m.to_message(decode)))
            };
            Ok(Some(FlowDetail {
                request: msg(MsgKind::Request)?.unwrap_or_else(|| StoredMessage::default().to_message(false)),
                response: msg(MsgKind::Response)?,
                original_request: msg(MsgKind::OriginalRequest)?,
                original_response: msg(MsgKind::OriginalResponse)?,
                tls,
                remote_addr,
                flow,
            }))
        })
        .await
    }

    /// Newest first, with the number of flows matching the filters (ignoring paging).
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
        self.write(move |c, events| {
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
        })
        .await
    }

    /// Delete the listed flows, or all of them.
    pub async fn delete(&self, ids: Option<Vec<u64>>) -> Result<u64> {
        self.write(move |c, events| {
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
            events.send(Event::FlowsCleared);
            Ok(deleted as u64)
        })
        .await
    }

    pub async fn ws_messages(
        self: &Arc<Self>,
        flow_id: u64,
        after_id: u64,
        limit: u32,
    ) -> Result<Vec<WsMessage>> {
        self.read(move |c| {
            let mut st = c.prepare_cached(
                "SELECT id, ts, dir, opcode, data, len FROM ws_messages \
                 WHERE flow_id = ?1 AND id > ?2 ORDER BY id LIMIT ?3",
            )?;
            let rows = st.query_map(params![flow_id, after_id, limit], |r| {
                Ok(WsMessage {
                    id: r.get(0)?,
                    flow_id,
                    ts: r.get(1)?,
                    dir: r.get(2)?,
                    opcode: r.get(3)?,
                    data_b64: B64.encode(r.get::<_, Vec<u8>>(4)?),
                    len: r.get(5)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// Recompute `in_scope` on every flow after the scope changed.
    pub async fn rescope(&self, scope: Arc<CompiledScope>) -> Result<()> {
        self.write(move |c, _| {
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

    pub async fn kv_get(self: &Arc<Self>, key: &'static str) -> Result<Option<String>> {
        self.read(move |c| {
            Ok(
                c.query_row("SELECT value FROM kv WHERE key = ?1", [key], |r| r.get(0))
                    .optional()?,
            )
        })
        .await
    }

    pub async fn kv_set(&self, key: &'static str, value: String) -> Result<()> {
        self.write(move |c, _| {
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

/// `msg_match(head, body, lowercase_needle)`: case-insensitive search of the decoded message.
fn register_functions(c: &Connection) -> Result<()> {
    c.create_scalar_function(
        "msg_match",
        3,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let msg = StoredMessage {
                head: ctx.get(0)?,
                body: ctx.get(1)?,
                truncated: true,
            };
            let needle: String = ctx.get(2)?;
            let (mut raw, _) = msg.raw(true);
            raw.make_ascii_lowercase();
            Ok(memchr::memmem::find(&raw, needle.as_bytes()).is_some())
        },
    )?;
    Ok(())
}

fn list_flows(c: &Connection, f: &FlowFilter) -> Result<(Vec<Flow>, u64)> {
    let mut wheres: Vec<String> = Vec::new();
    let mut args: Vec<Value> = Vec::new();
    let mut add = |sql: &str, value: Option<Value>| match value {
        Some(v) => {
            args.push(v);
            wheres.push(sql.replace('?', &format!("?{}", args.len())));
        }
        None => wheres.push(sql.to_string()),
    };
    if f.scope_only {
        add("in_scope = 1", None);
    }
    if let Some(v) = &f.source {
        add("source = ?", Some(v.clone().into()));
    }
    if let Some(v) = &f.method {
        add("method = ?", Some(v.to_ascii_uppercase().into()));
    }
    if let Some(v) = &f.host {
        add("host = ?", Some(v.to_ascii_lowercase().into()));
    }
    if let Some(v) = &f.mime {
        add("mime = ?", Some(v.clone().into()));
    }
    if let Some(v) = &f.status {
        let class = v.strip_suffix("xx").and_then(|d| d.parse::<i64>().ok());
        match (class, v.parse::<i64>()) {
            (Some(d), _) => add(
                &format!("status BETWEEN {0}00 AND {0}99", d.clamp(1, 9)),
                None,
            ),
            (None, Ok(code)) => add("status = ?", Some(code.into())),
            _ => {
                return Err(anyhow!(
                    "status must be a code like 200 or a class like 4xx"
                ));
            }
        }
    }
    if let Some(q) = f.q.as_deref().filter(|q| !q.is_empty()) {
        let needle = q.to_ascii_lowercase();
        let meta = "instr(lower(method || ' ' || scheme || '://' || host || ':' || port || path || ' ' \
                    || COALESCE(status, '') || ' ' || COALESCE(mime, '') || ' ' || comment), ?) > 0";
        if f.search_bodies {
            add(
                &format!(
                    "({meta} OR EXISTS (SELECT 1 FROM messages m WHERE m.flow_id = flows.id \
                     AND m.kind < 2 AND msg_match(m.head, m.body, ?)))"
                ),
                Some(needle.into()),
            );
        } else {
            add(meta, Some(needle.into()));
        }
    }
    let clause = |w: &[String]| {
        if w.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", w.join(" AND "))
        }
    };
    let total: u64 = c.query_row(
        &format!("SELECT COUNT(*) FROM flows{}", clause(&wheres)),
        params_from_iter(&args),
        |r| r.get(0),
    )?;
    if let Some(id) = f.before_id {
        wheres.push(format!("id < {}", id as i64));
    }
    if let Some(id) = f.after_id {
        wheres.push(format!("id > {}", id as i64));
    }
    let limit = f.limit.unwrap_or(200).min(1000);
    let sql = format!(
        "SELECT {FLOW_COLS} FROM flows{} ORDER BY id DESC LIMIT {limit}",
        clause(&wheres)
    );
    let mut st = c.prepare(&sql)?;
    let flows = st
        .query_map(params_from_iter(&args), row_to_flow)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok((flows, total))
}

fn write_loop(conn: Connection, rx: mpsc::Receiver<Op>, events: Events) {
    let mut pending = Vec::new();
    while let Ok(first) = rx.recv() {
        let mut next = Some(first);
        let mut job = None;
        let mut stop = false;
        if let Err(e) = conn.execute_batch("BEGIN") {
            tracing::error!("store: {e}");
        }
        let mut n = 0;
        while let Some(op) = next.take() {
            match op {
                Op::Job(j) => job = Some(j),
                Op::Shutdown => stop = true,
                op => {
                    if let Err(e) = apply(&conn, op, &mut pending) {
                        tracing::error!("store: {e}");
                    }
                    n += 1;
                    if n < 500 {
                        next = rx.try_recv().ok();
                    }
                }
            }
        }
        if let Err(e) = conn.execute_batch("COMMIT") {
            tracing::error!("store: commit: {e}");
            let _ = conn.execute_batch("ROLLBACK");
            pending.clear();
        }
        // Events go out after the commit, so whoever receives one can read the row.
        for event in pending.drain(..) {
            events.send(event);
        }
        if let Some(job) = job {
            job(&conn, &events);
        }
        if stop {
            break;
        }
    }
}

fn apply(c: &Connection, op: Op, events: &mut Vec<Event>) -> rusqlite::Result<()> {
    match op {
        Op::Insert(f) => {
            c.prepare_cached(&format!(
                "INSERT INTO flows({FLOW_COLS}) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)"
            ))?
            .execute(params![
                f.id, f.ts, f.source, f.method, f.scheme, f.host, f.port, f.path, f.http_version,
                f.status, f.req_len, f.resp_len, f.mime, f.duration_ms, f.in_scope,
                f.is_websocket, f.edited, f.error, f.comment, f.highlight
            ])?;
            events.push(Event::FlowNew { flow: f });
        }
        Op::Update(mut f) => {
            let kept = c
                .prepare_cached(
                    "UPDATE flows SET method=?2, path=?3, http_version=?4, status=?5, req_len=?6, \
                     resp_len=?7, mime=?8, duration_ms=?9, is_websocket=?10, edited=?11, error=?12 \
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
                        f.error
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
            id,
            flow_id,
            ts,
            outgoing,
            opcode,
            data,
            len,
        } => {
            let dir = if outgoing { "out" } else { "in" };
            let added = c
                .prepare_cached(
                    "INSERT INTO ws_messages(id, flow_id, ts, dir, opcode, data, len) \
                     SELECT ?1,?2,?3,?4,?5,?6,?7 WHERE EXISTS (SELECT 1 FROM flows WHERE id = ?2)",
                )?
                .execute(params![id, flow_id, ts, dir, opcode, data, len])?;
            if added > 0 {
                events.push(Event::WsMessage {
                    message: WsMessage {
                        id,
                        flow_id,
                        ts,
                        dir: dir.into(),
                        opcode: opcode.into(),
                        data_b64: B64.encode(&data),
                        len,
                    },
                });
            }
        }
        Op::Job(_) | Op::Shutdown => unreachable!("handled by the loop"),
    }
    Ok(())
}
