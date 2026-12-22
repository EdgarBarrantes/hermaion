//! Idle connections of an attack, and the rules for when one may be used again.
//!
//! The rules err on the side of closing. A connection goes back to the pool only when both the
//! request that used it and the response are framed in one way only, and it is taken out only
//! while nothing at all is waiting to be read on it.

use crate::http2::H2Conn;
use crate::message::{head_end, parse_head, Head};
use crate::types::TlsInfo;
use std::pin::Pin;
use std::sync::Mutex;
use std::task::Poll;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

pub(crate) trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

pub(crate) struct Http1 {
    pub stream: Box<dyn Stream>,
    /// A second handle on the TCP socket, to look for waiting bytes or a close without trusting
    /// the runtime to have noticed them. `None` for a connection that will not be pooled.
    pub probe: Option<std::net::TcpStream>,
}

impl Http1 {
    /// Open, and with nothing to read: neither on the socket nor buffered by TLS.
    async fn quiet(&mut self) -> bool {
        let Some(probe) = &self.probe else {
            return false;
        };
        // The socket is non-blocking, so this returns at once.
        let waiting = probe.peek(&mut [0]);
        if !matches!(waiting, Err(e) if e.kind() == std::io::ErrorKind::WouldBlock) {
            return false;
        }
        let stream = &mut self.stream;
        tokio::task::unconstrained(std::future::poll_fn(move |cx| {
            let mut byte = [0];
            let mut buf = ReadBuf::new(&mut byte);
            Poll::Ready(Pin::new(&mut *stream).poll_read(cx, &mut buf).is_pending())
        }))
        .await
    }
}

pub(crate) enum Link {
    Http1(Http1),
    Http2(H2Conn),
}

/// A connection and what is known about it from when it was opened.
pub(crate) struct Conn {
    pub link: Link,
    pub tls: Option<TlsInfo>,
    pub remote_addr: Option<String>,
}

/// At most `cap` idle connections, all to the one target with the one set of options of an
/// attack. A connection is out of the pool while in use, so it serves one request at a time.
pub(crate) struct Pool {
    idle: Mutex<Vec<(Instant, Conn)>>,
    cap: usize,
    max_idle: Duration,
}

impl Pool {
    pub fn new(cap: usize, max_idle: Duration) -> Self {
        Pool {
            idle: Mutex::default(),
            cap,
            max_idle,
        }
    }

    fn idle(&self) -> std::sync::MutexGuard<'_, Vec<(Instant, Conn)>> {
        self.idle.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The most recently used connection that is still fit for use; the others it meets on the
    /// way are closed.
    pub async fn take(&self) -> Option<Conn> {
        loop {
            let (since, mut conn) = self.idle().pop()?;
            if since.elapsed() >= self.max_idle {
                continue;
            }
            let fit = match &mut conn.link {
                Link::Http1(c) => c.quiet().await,
                Link::Http2(c) => c.open(),
            };
            if fit {
                return Some(conn);
            }
        }
    }

    pub async fn put(&self, mut conn: Conn) {
        let fit = match &mut conn.link {
            Link::Http1(c) => c.quiet().await,
            Link::Http2(c) => c.open(),
        };
        if !fit {
            return;
        }
        let mut idle = self.idle();
        idle.retain(|(since, _)| since.elapsed() < self.max_idle);
        if idle.len() < self.cap {
            idle.push((Instant::now(), conn));
        }
    }

    pub fn clear(&self) {
        self.idle().clear();
    }
}

fn is_token(s: &[u8]) -> bool {
    !s.is_empty()
        && s.iter()
            .all(|&b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// A head that every parser splits into the same lines and fields: CRLF endings only, no other
/// control bytes than tabs, no folded lines, a colon and a plain name on every header.
fn strict_head(head: &[u8]) -> Option<Head<'_>> {
    let mut lines = head.strip_suffix(b"\r\n\r\n")?.split(|&b| b == b'\n');
    let mut count = 0;
    let mut line = lines.next();
    while let Some(text) = line {
        line = lines.next();
        // Every line but the last kept its CR; the last one's went with the suffix.
        let text = match line {
            Some(_) => text.strip_suffix(b"\r")?,
            None => text,
        };
        if text.iter().any(|&b| (b < 0x20 && b != b'\t') || b == 0x7f) {
            return None;
        }
        if count > 0 {
            let colon = text.iter().position(|&b| b == b':')?;
            if !is_token(&text[..colon]) {
                return None;
            }
        }
        count += 1;
    }
    Some(parse_head(head))
}

/// The value of a `Content-Length` that can be read in one way only.
fn plain_length(value: &[u8]) -> Option<u64> {
    let digits = !value.is_empty() && value.iter().all(u8::is_ascii_digit);
    if !digits || (value.len() > 1 && value[0] == b'0') {
        return None;
    }
    std::str::from_utf8(value).ok()?.parse().ok()
}

struct Framed<'a> {
    length: Option<&'a [u8]>,
    coding: Option<&'a [u8]>,
}

/// The framing headers of a head, or `None` if the head asks for the connection to close,
/// repeats a framing header, has both, or has a name that another parser might read as one.
fn framing_headers<'a>(head: &Head<'a>) -> Option<Framed<'a>> {
    let mut framed = Framed {
        length: None,
        coding: None,
    };
    for h in &head.headers {
        let name = h.name.to_ascii_lowercase();
        let dashed: Vec<u8> = name
            .iter()
            .map(|&b| if b == b'_' { b'-' } else { b })
            .collect();
        let slot = match dashed.as_slice() {
            b"content-length" => &mut framed.length,
            b"transfer-encoding" => &mut framed.coding,
            b"connection" | b"proxy-connection" => {
                let mut tokens = h.value.split(|&b| b == b',').map(<[u8]>::trim_ascii);
                if !tokens.all(|t| t.eq_ignore_ascii_case(b"keep-alive")) {
                    return None;
                }
                continue;
            }
            b"upgrade" | b"expect" => return None,
            _ => continue,
        };
        if name != dashed || slot.replace(h.value).is_some() {
            return None;
        }
    }
    (framed.length.is_none() || framed.coding.is_none()).then_some(framed)
}

/// A chunked body with no extensions and no trailers that ends exactly at the end.
fn strict_chunked(mut body: &[u8]) -> bool {
    loop {
        let Some(end) = body.windows(2).position(|w| w == b"\r\n") else {
            return false;
        };
        let size = &body[..end];
        if size.is_empty() || !size.iter().all(u8::is_ascii_hexdigit) {
            return false;
        }
        let Some(size) = std::str::from_utf8(size)
            .ok()
            .and_then(|s| usize::from_str_radix(s, 16).ok())
        else {
            return false;
        };
        body = &body[end + 2..];
        if size == 0 {
            return body == b"\r\n";
        }
        if body.len() < 2 || size > body.len() - 2 || &body[size..size + 2] != b"\r\n" {
            return false;
        }
        body = &body[size + 2..];
    }
}

/// Whether a connection may carry this request (as sent) and be used again afterwards. Anything
/// that a server might frame differently gets a connection of its own: these are the request
/// smuggling exercises, whose leftovers must not reach another request.
pub(crate) fn reusable_request(raw: &[u8], http2: bool) -> bool {
    let Some(end) = head_end(raw) else {
        return false;
    };
    let (head, body) = raw.split_at(end);
    let Some(head) = strict_head(head) else {
        return false;
    };
    let mut parts = head.start_line.split(|&b| b == b' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    if !is_token(method)
        || method == b"HEAD"
        || method == b"CONNECT"
        || target.is_empty()
        || !target.iter().all(u8::is_ascii_graphic)
        || !(version == b"HTTP/1.1" || (http2 && version == b"HTTP/2"))
    {
        return false;
    }
    let Some(framed) = framing_headers(&head) else {
        return false;
    };
    if !body.is_empty() {
        // A body some servers ignore (CL.0), above all one that looks like another request.
        let usual = [b"POST".as_slice(), b"PUT", b"PATCH", b"DELETE"].contains(&method);
        if !usual || body.windows(6).any(|w| w == b" HTTP/") {
            return false;
        }
    }
    match (framed.length, framed.coding) {
        (Some(length), None) => plain_length(length) == Some(body.len() as u64),
        (None, Some(coding)) => coding.eq_ignore_ascii_case(b"chunked") && strict_chunked(body),
        (None, None) => body.is_empty(),
        (Some(_), Some(_)) => false,
    }
}

/// Whether an HTTP/1.x response head allows the connection to be used again. That its body was
/// read to its delimited end is judged separately, by the reader.
pub(crate) fn response_keeps_alive(head: &[u8], status: u16) -> bool {
    let Some(head) = strict_head(head) else {
        return false;
    };
    // Statuses after which a server may be unsure where the next request starts.
    if !head.start_line.starts_with(b"HTTP/1.1 ") || matches!(status, 101 | 400 | 408 | 413) {
        return false;
    }
    match framing_headers(&head) {
        Some(Framed {
            length: Some(length),
            coding: None,
        }) => plain_length(length).is_some(),
        Some(Framed {
            length: None,
            coding: Some(coding),
        }) => coding.eq_ignore_ascii_case(b"chunked"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_framed_one_way_only() {
        for ok in [
            "GET / HTTP/1.1\r\nHost: a\r\n\r\n",
            "GET / HTTP/1.1\r\nConnection: Keep-Alive\r\n\r\n",
            "POST / HTTP/1.1\r\nContent-Length: 3\r\n\r\nabc",
            "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n",
        ] {
            assert!(reusable_request(ok.as_bytes(), false), "{ok:?}");
        }
        assert!(reusable_request(b"GET / HTTP/2\r\n\r\n", true));
        assert!(!reusable_request(b"GET / HTTP/2\r\n\r\n", false));
    }

    #[test]
    fn everything_in_doubt_is_refused() {
        let post = |headers: &str, body: &str| format!("POST / HTTP/1.1\r\n{headers}\r\n{body}");
        let chunked = "Transfer-Encoding: chunked\r\n";
        let cases = [
            "GET / HTTP/1.1".into(),
            "GET / HTTP/1.1\n\n".into(),
            "GET / HTTP/1.1\r\nA: b\n\r\n".into(),
            "GET / HTTP/1.1\r\nA: b\rc\r\n\r\n".into(),
            "GET / HTTP/1.1\r\nA : b\r\n\r\n".into(),
            "GET / HTTP/1.1\r\nA: b\r\n c\r\n\r\n".into(),
            "GET / HTTP/1.1\r\nnocolon\r\n\r\n".into(),
            "GET / HTTP/1.1\r\nA: \x0bb\r\n\r\n".into(),
            "GET / HTTP/1.0\r\n\r\n".into(),
            "GET  / HTTP/1.1\r\n\r\n".into(),
            "GET /a b HTTP/1.1\r\n\r\n".into(),
            "HEAD / HTTP/1.1\r\n\r\n".into(),
            "CONNECT a:1 HTTP/1.1\r\n\r\n".into(),
            "GET / HTTP/1.1\r\nConnection: close\r\n\r\n".into(),
            "GET / HTTP/1.1\r\nConnection: keep-alive, close\r\n\r\n".into(),
            "GET / HTTP/1.1\r\nUpgrade: websocket\r\n\r\n".into(),
            "GET / HTTP/1.1\r\nExpect: 100-continue\r\n\r\n".into(),
            "GET / HTTP/1.1\r\nContent-Length: 3\r\n\r\nabc".into(),
            post(&format!("Content-Length: 5\r\n{chunked}"), "0\r\n\r\n"),
            post("Content-Length: 3\r\nContent-Length: 3\r\n", "abc"),
            post("Content-Length: 3, 3\r\n", "abc"),
            post("Content-Length: +3\r\n", "abc"),
            post("Content-Length: 03\r\n", "abc"),
            post("Content-Length: 2\r\n", "abc"),
            post("Content-Length: 4\r\n", "abc"),
            post("Content_Length: 0\r\n", ""),
            post("", "abc"),
            post("Content-Length: 16\r\n", "GET /x HTTP/1.1\n"),
            post("Transfer-Encoding: xchunked\r\n", "0\r\n\r\n"),
            post("Transfer-Encoding: chunked, identity\r\n", "0\r\n\r\n"),
            post(&format!("{chunked}{chunked}"), "0\r\n\r\n"),
            post(chunked, "0\r\n\r\nG"),
            post(chunked, "3;x\r\nabc\r\n0\r\n\r\n"),
            post(chunked, "3\r\nabc\r\n0\r\nT: 1\r\n\r\n"),
            post(chunked, "ffffffffffffffff\r\n0\r\n\r\n"),
            post(chunked, "3\nabc\n0\n\n"),
        ];
        for case in &cases {
            assert!(!reusable_request(case.as_bytes(), false), "{case:?}");
        }
    }
}
