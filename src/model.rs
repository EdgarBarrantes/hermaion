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
        let (raw, _) = self.raw(decode);
        Message {
            head_len: self.head.len(),
            body_len: raw.len() - self.head.len(),
            raw_b64: B64.encode(raw),
            truncated: self.truncated,
            content_encoding: codec::content_encoding(&self.head),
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
    pub data_b64: String,
    pub len: u64,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub upstream_proxy: Option<String>,
    pub verify_upstream_tls: bool,
    pub max_body_mb: u32,
    pub intercept_skip_mime: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            upstream_proxy: None,
            verify_upstream_tls: false,
            max_body_mb: 10,
            intercept_skip_mime: ["image", "font", "css"].map(String::from).to_vec(),
        }
    }
}

impl Settings {
    pub fn max_body(&self) -> usize {
        (self.max_body_mb as usize) << 20
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Target {
    pub scheme: String,
    pub host: String,
    pub port: u16,
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
