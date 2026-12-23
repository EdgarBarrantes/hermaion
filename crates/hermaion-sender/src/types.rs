use crate::tls::TrustStore;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use std::net::{Ipv6Addr, SocketAddr};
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

/// The characters of a DNS name (an IPv4 address is one too).
fn is_name(host: &str) -> bool {
    !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
}

/// Where to connect. Independent of whatever the request bytes say in `Host`.
///
/// `host` is a DNS name (ASCII letters, digits, `-`, `.`, `_`) or an IP address (IPv6 with or
/// without brackets, with an optional `%zone`). A send to anything else fails with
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

    /// Whether [`host`](Self::host) is one a send accepts, to refuse a bad one up front.
    pub fn has_valid_host(&self) -> bool {
        self.check_host().is_ok()
    }

    pub(crate) fn check_host(&self) -> Result<(), Fail> {
        let ipv6 = |h: &str| {
            let (address, zone) = match h.split_once('%') {
                Some((address, zone)) => (address, Some(zone)),
                None => (h, None),
            };
            address.parse::<Ipv6Addr>().is_ok() && zone.is_none_or(is_name)
        };
        let host = self.host.as_str();
        let valid = match host.strip_prefix('[') {
            Some(rest) => rest.strip_suffix(']').is_some_and(ipv6),
            None => is_name(host) || ipv6(host),
        };
        if !valid {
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
    /// [`run_attack`](crate::run_attack) only ([`send`](crate::send) always opens a new
    /// connection): keep connections open between requests where that cannot mix up results.
    /// Default false.
    ///
    /// A connection is used again only if the request and the response before it were each
    /// framed in one way only and complete, neither asked for a close, nothing is waiting to be
    /// read and it has been idle for less than [`reuse_max_idle`](Self::reuse_max_idle).
    /// Requests that are ambiguous (both lengths, bad or repeated lengths, bare line feeds, a
    /// body that looks like a request, `HEAD`, and so on) each get a connection of their own.
    /// Nothing is added to a request to keep a connection alive. A reused connection that turns
    /// out to be dead before any response byte is replaced and the request sent once more, so
    /// a server may see such a request twice.
    pub reuse_connections: bool,
    /// How long an idle connection is still used again. Default 2 s.
    pub reuse_max_idle: Duration,
    /// Where to open the TCP connection instead of resolving the target's name: addresses the
    /// caller has already resolved and checked, tried in order. Each must have the target's
    /// port. The name is still used for SNI and certificate checks. Empty (default) resolves.
    /// Ignored with an upstream proxy: `CONNECT` carries the name and the proxy resolves it,
    /// so the caller cannot pin what the proxy connects to.
    pub connect_to: Vec<SocketAddr>,
    /// The same for the upstream proxy's own name; each must have the proxy's port.
    pub proxy_connect_to: Vec<SocketAddr>,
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
            reuse_connections: false,
            reuse_max_idle: Duration::from_secs(2),
            connect_to: Vec::new(),
            proxy_connect_to: Vec::new(),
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
    /// Wall-clock time the send started, in milliseconds since the Unix epoch.
    #[serde(default)]
    pub started_ms: u64,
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
    /// The response came over a connection that had carried an earlier request of the attack.
    /// `timings.connect_ms` and `tls_ms` are then `None`; `tls` describes the handshake that
    /// opened the connection.
    pub reused: bool,
    /// A kept connection was dead, and the request was sent again on a new one.
    pub retried: bool,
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
