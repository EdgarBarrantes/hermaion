use crate::tls::TrustStore;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scheme {
    Http,
    Https,
}

impl Scheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Scheme::Http => "http",
            Scheme::Https => "https",
        }
    }

    pub fn default_port(self) -> u16 {
        match self {
            Scheme::Http => 80,
            Scheme::Https => 443,
        }
    }
}

/// Where to connect. Independent of whatever the request bytes say in `Host`.
///
/// `host` is a name or an IP address (IPv6 with or without brackets). A send to a host that is
/// empty or contains `/ @ ? #`, whitespace or control characters fails with
/// [`ErrorKind::Invalid`]: it could be read as another host than the one that was checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub scheme: Scheme,
    pub host: String,
    pub port: u16,
}

impl Target {
    pub fn new(scheme: Scheme, host: impl Into<String>, port: u16) -> Self {
        Target {
            scheme,
            host: host.into(),
            port,
        }
    }

    /// Host without IPv6 brackets, as used for DNS and SNI.
    pub(crate) fn bare_host(&self) -> &str {
        self.host.trim_start_matches('[').trim_end_matches(']')
    }

    pub(crate) fn check_host(&self) -> Result<(), Fail> {
        let ambiguous =
            |c: char| matches!(c, '/' | '@' | '?' | '#') || c.is_whitespace() || c.is_control();
        if self.bare_host().is_empty() || self.host.contains(ambiguous) {
            return Err(Fail::new(
                ErrorKind::Invalid,
                format!("{:?} is not a valid target host", self.host),
            ));
        }
        Ok(())
    }

    /// `host:port`, with IPv6 literals bracketed.
    pub(crate) fn authority(&self) -> String {
        let h = self.bare_host();
        if h.contains(':') {
            format!("[{h}]:{}", self.port)
        } else {
            format!("{h}:{}", self.port)
        }
    }
}

#[derive(Debug, Clone)]
pub struct SendOptions {
    /// Fix or add `Content-Length` to match the body. Nothing else is touched. Default false.
    pub update_content_length: bool,
    /// Send over HTTP/2 (ALPN `h2` for https, prior knowledge for http). Default false.
    pub http2: bool,
    /// Fail the send if the certificate does not verify. Default false.
    pub verify_tls: bool,
    /// DNS, TCP connect, proxy CONNECT and TLS handshake together. Default 10 s.
    pub connect_timeout: Duration,
    /// The whole exchange. Default 30 s; `Duration::MAX` means no limit.
    pub total_timeout: Duration,
    /// Response body bytes kept; the rest is drained and discarded. Default 10 MiB;
    /// `usize::MAX` means no limit. Separately, the head, interim responses and trailers of a
    /// response may be 1 MiB together; more is an [`ErrorKind::Malformed`] error.
    pub max_body: usize,
    /// `http://host:port` or `host:port`. Every send, http or https, goes through a `CONNECT`
    /// tunnel to the target, so the proxy never routes by the request bytes.
    pub upstream_proxy: Option<String>,
    /// Roots used to judge certificates. Clones share the loaded system store.
    pub trust: TrustStore,
}

impl Default for SendOptions {
    fn default() -> Self {
        SendOptions {
            update_content_length: false,
            http2: false,
            verify_tls: false,
            connect_timeout: Duration::from_secs(10),
            total_timeout: Duration::from_secs(30),
            max_body: 10 * 1024 * 1024,
            upstream_proxy: None,
            trust: TrustStore::default(),
        }
    }
}

/// Milliseconds. `None` means that stage was not reached (or does not apply).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Timings {
    /// DNS, TCP connect and proxy CONNECT.
    pub connect_ms: Option<u64>,
    pub tls_ms: Option<u64>,
    /// From the start of the send to the first response byte.
    pub first_byte_ms: Option<u64>,
    pub total_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TlsInfo {
    pub version: String,
    pub cipher: String,
    /// Whether the certificate chain, name and handshake signature verified.
    pub verified: bool,
}

/// One request and what came back. In a [`SendError`] the response fields hold partial data.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Exchange {
    /// Bytes actually sent. For HTTP/2, the HTTP/1.1-form rendering of what was sent.
    /// Shorter than the request given if the upload was cut; empty if nothing was written.
    pub request: Bytes,
    /// Status line and headers as received, ending with the blank line.
    pub head: Bytes,
    /// Body after transfer decoding, before content decoding.
    pub body: Bytes,
    pub status: Option<u16>,
    /// `head` of each interim 1xx response that was skipped.
    pub interim: Vec<Bytes>,
    /// Chunked trailer lines (or HTTP/2 trailers), as received; empty if none.
    pub trailers: Bytes,
    /// The body was longer than `max_body`.
    pub truncated: bool,
    /// Decoded body bytes seen, including discarded ones.
    pub body_bytes_seen: u64,
    /// Bytes already read past the end of the response (HTTP/1.1 only).
    pub leftover: Bytes,
    pub timings: Timings,
    pub tls: Option<TlsInfo>,
    /// The peer of the TCP connection (the upstream proxy when one is used).
    pub remote_addr: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    Dns,
    Connect,
    Tls,
    Timeout,
    Reset,
    Malformed,
    /// Bad options or a request that cannot be expressed (HTTP/2).
    Invalid,
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{kind:?}: {message}")]
pub struct SendError {
    pub kind: ErrorKind,
    pub message: String,
    pub partial: Box<Exchange>,
}

/// Internal error before the partial exchange is attached.
#[derive(Debug)]
pub(crate) struct Fail {
    pub kind: ErrorKind,
    pub message: String,
}

impl Fail {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Fail {
            kind,
            message: message.into(),
        }
    }
}
