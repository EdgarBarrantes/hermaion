//! Types shared by the proxy, the store and the API. They mirror docs/ARCHITECTURE.md.

use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde::{Deserialize, Serialize};

use crate::codec;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Flow {
    pub id: u64,
    pub ts: i64,
    pub source: String,
    pub method: String,
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub http_version: String,
    pub status: Option<u16>,
    pub req_len: u64,
    pub resp_len: Option<u64>,
    pub mime: Option<String>,
    pub duration_ms: Option<u64>,
    pub in_scope: bool,
    pub is_websocket: bool,
    pub edited: bool,
    pub error: Option<String>,
    pub comment: String,
    pub highlight: Option<String>,
    /// Of a send: answered over a connection that had carried an earlier request.
    pub reused: bool,
    /// Of a send: sent a second time, because a kept connection turned out to be dead.
    pub retried: bool,
}

/// Which stored message of a flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MsgKind {
    Request = 0,
    Response = 1,
    OriginalRequest = 2,
    OriginalResponse = 3,
}

/// A message as stored: head bytes and the body after transfer decoding.
#[derive(Debug, Clone, Default)]
pub struct StoredMessage {
    pub head: Vec<u8>,
    pub body: Vec<u8>,
    pub truncated: bool,
}

/// A message as sent in JSON.
#[derive(Debug, Clone, Serialize)]
pub struct Message {
    pub raw_b64: String,
    pub head_len: usize,
    pub body_len: usize,
    pub truncated: bool,
    pub content_encoding: Option<String>,
    /// The body in `raw_b64` was really decompressed.
    pub decoded: bool,
}

/// Largest body produced by content decoding (guards against decompression bombs).
pub const MAX_DECODED: usize = 64 << 20;

impl StoredMessage {
    /// The bytes shown to clients. The flag says whether the body was content-decoded.
    pub fn raw(&self, decode: bool) -> (Vec<u8>, bool) {
        let mut raw = self.head.clone();
        if decode
            && let Some(enc) = codec::content_encoding(&self.head)
            && let Some(plain) = codec::decode(&enc, &self.body, MAX_DECODED, self.truncated)
        {
            raw.extend_from_slice(&plain);
            return (raw, true);
        }
        raw.extend_from_slice(&self.body);
        (raw, false)
    }

    pub fn to_message(&self, decode: bool) -> Message {
        let (raw, undone) = self.raw(decode);
        let content_encoding = codec::content_encoding(&self.head);
        // An empty body, or `identity`, leaves nothing to decompress.
        let compressed = content_encoding.as_deref().is_some_and(|e| {
            e.split(',')
                .any(|c| !matches!(c.trim().to_ascii_lowercase().as_str(), "" | "identity"))
        });
        Message {
            decoded: undone && compressed && !self.body.is_empty(),
            head_len: self.head.len(),
            body_len: raw.len() - self.head.len(),
            raw_b64: B64.encode(raw),
            truncated: self.truncated,
            content_encoding,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TlsInfo {
    pub version: String,
    pub cipher: String,
    pub verified: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FlowDetail {
    #[serde(flatten)]
    pub flow: Flow,
    pub request: Message,
    pub response: Option<Message>,
    pub original_request: Option<Message>,
    pub original_response: Option<Message>,
    pub tls: Option<TlsInfo>,
    pub remote_addr: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WsMessage {
    pub id: u64,
    pub flow_id: u64,
    pub ts: i64,
    pub dir: String,
    pub opcode: String,
    /// At most `stored` bytes; an event carries only the first 4 KiB.
    pub data_b64: String,
    /// True length of the payload, inflated.
    pub len: u64,
    /// How much of it was recorded.
    pub stored: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct InterceptSummary {
    pub id: u64,
    pub flow_id: u64,
    pub kind: &'static str,
    pub summary: Flow,
}

#[derive(Debug, Clone, Serialize)]
pub struct InterceptItem {
    #[serde(flatten)]
    pub item: InterceptSummary,
    pub message: Message,
}

/// An item of `GET /api/intercept`, where a long queue leaves messages out.
#[derive(Debug, Clone, Serialize)]
pub struct InterceptEntry {
    #[serde(flatten)]
    pub item: InterceptSummary,
    pub message: Option<Message>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub upstream_proxy: Option<String>,
    pub verify_upstream_tls: bool,
    pub max_body_mb: u32,
    /// Memory for all bodies being recorded at one time.
    pub record_memory_mb: u32,
    /// Size of the project on disk from which bodies are no longer stored; 0 means no limit.
    pub max_project_mb: u32,
    pub intercept_skip_mime: Vec<String>,
    /// Proxy connections served at once; lowered when the limit on open files asks for it.
    pub max_proxy_connections: u32,
    // How long the proxy waits for a peer, in seconds; 0 means no limit. None of them is a
    // limit on total time: a download or an event stream runs as long as bytes keep moving.
    /// A kept-alive client connection with no next request.
    pub client_idle_timeout_s: u32,
    /// The first request on a new connection or tunnel, the TLS handshake with the client,
    /// and a request head once its first byte has arrived.
    pub head_timeout_s: u32,
    /// Connecting to the server, the TLS handshake with it included.
    pub connect_timeout_s: u32,
    /// The response head, counted from the last byte of the request that was sent.
    pub response_timeout_s: u32,
    /// A body (either direction) that stops moving.
    pub body_idle_timeout_s: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            upstream_proxy: None,
            verify_upstream_tls: false,
            max_body_mb: 10,
            record_memory_mb: 256,
            max_project_mb: 4096,
            intercept_skip_mime: ["image", "font", "css"].map(String::from).to_vec(),
            max_proxy_connections: 512,
            client_idle_timeout_s: 120,
            head_timeout_s: 30,
            connect_timeout_s: 15,
            response_timeout_s: 120,
            body_idle_timeout_s: 300,
        }
    }
}

impl Settings {
    pub fn max_body(&self) -> usize {
        (self.max_body_mb as usize) << 20
    }

    pub fn record_memory(&self) -> usize {
        (self.record_memory_mb as usize) << 20
    }

    pub fn max_project(&self) -> u64 {
        (self.max_project_mb as u64) << 20
    }
}

/// How full the project is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Storage {
    /// In use in the database file.
    pub used_bytes: u64,
    /// 0 means no limit.
    pub limit_bytes: u64,
    /// Bodies are not stored at the moment.
    pub full: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Target {
    pub scheme: String,
    pub host: String,
    pub port: u16,
}

#[derive(Debug, Clone, Serialize)]
pub struct Attack {
    pub id: u64,
    pub name: String,
    /// `running`, `paused`, `done` or `stopped`.
    pub state: String,
    pub mode: String,
    pub target: Target,
    pub total: u64,
    pub sent: u64,
    pub created: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AttackResult {
    pub n: u64,
    pub payloads: Vec<String>,
    pub flow_id: u64,
    pub status: Option<u16>,
    pub resp_len: Option<u64>,
    pub duration_ms: Option<u64>,
    pub error: Option<String>,
    /// As in [`Flow`].
    pub reused: bool,
    pub retried: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AttackResults {
    pub attack: Attack,
    pub results: Vec<AttackResult>,
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
