//! HTTP/2 path.

use crate::http1::Accumulator;
use crate::message::{parse_head, split_message};
use crate::types::{ErrorKind, Fail, Target};
use bytes::Bytes;
use http::{HeaderName, HeaderValue, Method, Request, Uri};
use std::io;
use std::pin::Pin;
use std::task::{ready, Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::watch;

/// Cap on a response header list (and on trailers), as for an HTTP/1.1 head.
const MAX_HEADER_LIST: u32 = 1024 * 1024;
/// How long an unfinished upload may continue after the response is complete (as HTTP/1.1).
const UPLOAD_GRACE: Duration = Duration::from_secs(1);

pub(crate) struct Prepared {
    request: Request<()>,
    body: Bytes,
    /// HTTP/1.1-form rendering of what goes on the wire.
    pub rendered: Bytes,
}

fn invalid(what: impl std::fmt::Display) -> Fail {
    Fail::new(
        ErrorKind::Invalid,
        format!("cannot send over HTTP/2: {what}"),
    )
}

pub(crate) fn prepare(raw: &[u8], target: &Target) -> Result<Prepared, Fail> {
    let (head_bytes, body) = split_message(raw);
    let head = parse_head(head_bytes);
    let mut parts = head.start_line.splitn(2, |&b| b == b' ');
    let method_bytes = parts.next().unwrap_or_default();
    let rest = parts.next().ok_or_else(|| invalid("no request target"))?;
    let path_bytes = match rest.iter().rposition(|&b| b == b' ') {
        Some(i) if rest[i + 1..].starts_with(b"HTTP/") => &rest[..i],
        _ => rest,
    };
    let method = Method::from_bytes(method_bytes).map_err(|_| invalid("bad method"))?;
    if method == Method::CONNECT {
        return Err(invalid(
            "CONNECT has no path or scheme in HTTP/2, so it would not go out as written",
        ));
    }
    let mut path = std::str::from_utf8(path_bytes)
        .map_err(|_| invalid("request target is not UTF-8"))?
        .to_string();
    let mut authority = head
        .values("host")
        .next()
        .map(|v| std::str::from_utf8(v).map_err(|_| invalid("Host is not UTF-8")))
        .transpose()?
        .map(str::to_string)
        .unwrap_or_else(|| {
            if target.port == target.scheme.default_port() {
                let a = target.authority();
                a.rsplit_once(':').map_or(a.clone(), |(h, _)| h.to_string())
            } else {
                target.authority()
            }
        });
    // Absolute-form request target: its authority wins.
    if let Some((_, after)) = path.split_once("://").filter(|_| !path.starts_with('/')) {
        let split = after.find(['/', '?']).unwrap_or(after.len());
        authority = after[..split].to_string();
        path = match &after[split..] {
            "" => "/".into(),
            p if p.starts_with('?') => format!("/{p}"),
            p => p.into(),
        };
    }
    if !(path.starts_with('/') || path == "*") {
        return Err(invalid("request target must start with /"));
    }
    let uri = wire_uri(target, &authority, &path)?;

    let nominated: Vec<Vec<u8>> = head
        .values("connection")
        .flat_map(|v| v.split(|&b| b == b','))
        .map(|v| v.trim_ascii().to_ascii_lowercase())
        .collect();

    let mut request = Request::new(());
    *request.method_mut() = method;
    *request.uri_mut() = uri;
    *request.version_mut() = http::Version::HTTP_2;
    for h in head.headers.iter().filter(|h| h.has_colon) {
        let lower = h.name.trim_ascii().to_ascii_lowercase();
        let dropped = matches!(
            lower.as_slice(),
            b"host"
                | b"connection"
                | b"keep-alive"
                | b"proxy-connection"
                | b"transfer-encoding"
                | b"upgrade"
        ) || (lower == b"te" && !h.value.eq_ignore_ascii_case(b"trailers"))
            || nominated.contains(&lower);
        if dropped {
            continue;
        }
        let name = HeaderName::from_bytes(&lower).map_err(|_| invalid("bad header name"))?;
        let value = HeaderValue::from_bytes(h.value).map_err(|_| invalid("bad header value"))?;
        request
            .headers_mut()
            .try_append(name, value)
            .map_err(|_| invalid("too many headers"))?;
    }

    let mut rendered = Vec::with_capacity(raw.len());
    rendered.extend_from_slice(method_bytes);
    rendered.push(b' ');
    rendered.extend_from_slice(path.as_bytes());
    rendered.extend_from_slice(b" HTTP/2\r\nHost: ");
    rendered.extend_from_slice(authority.as_bytes());
    rendered.extend_from_slice(b"\r\n");
    write_headers(&mut rendered, request.headers());
    rendered.extend_from_slice(b"\r\n");
    rendered.extend_from_slice(body);

    Ok(Prepared {
        request,
        body: Bytes::copy_from_slice(body),
        rendered: rendered.into(),
    })
}

/// The URI `h2` builds the pseudo-headers from. Parsing may split, move or drop bytes (a `/` in
/// `Host`, a `#` in the path), so anything that would not go out exactly as shown is refused.
fn wire_uri(target: &Target, authority: &str, path: &str) -> Result<Uri, Fail> {
    // Built from parts, not from one string: that also expresses `OPTIONS *`.
    let uri = Uri::builder()
        .scheme(target.scheme.as_str())
        .authority(authority)
        .path_and_query(path)
        .build()
        .map_err(|e| invalid(format!("bad URI: {e}")))?;
    let wire_authority = uri.authority().map_or("", |a| a.as_str());
    let wire_path = uri.path_and_query().map_or("", |p| p.as_str());
    if wire_authority != authority {
        return Err(invalid(format!(
            "host {authority:?} would go out as {wire_authority:?}"
        )));
    }
    if wire_path != path {
        return Err(invalid(format!(
            "request target {path:?} would go out as {wire_path:?}"
        )));
    }
    Ok(uri)
}

fn write_headers(out: &mut Vec<u8>, headers: &http::HeaderMap) {
    for (name, value) in headers {
        out.extend_from_slice(name.as_str().as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(value.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
}

fn h2_error(e: h2::Error) -> Fail {
    // A reset or GOAWAY that `h2` raised itself means the peer broke the protocol or a limit.
    let kind = if e.is_io() || e.is_remote() {
        ErrorKind::Reset
    } else {
        ErrorKind::Malformed
    };
    Fail::new(kind, format!("HTTP/2: {e}"))
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Follows the frames `h2` writes and publishes how many DATA payload bytes have been flushed.
/// The client sends one stream at a time and never pads, so the growth during a request is how
/// much of its body has left.
struct Counted<S> {
    io: S,
    header: [u8; 9],
    header_len: usize,
    /// Bytes left of the current payload, or of the connection preface.
    left: usize,
    in_data: bool,
    data: usize,
    flushed: watch::Sender<usize>,
}

impl<S> Counted<S> {
    fn new(io: S, flushed: watch::Sender<usize>) -> Self {
        Counted {
            io,
            header: [0; 9],
            header_len: 0,
            left: b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".len(),
            in_data: false,
            data: 0,
            flushed,
        }
    }

    fn count(&mut self, mut written: &[u8]) {
        while !written.is_empty() {
            if self.left > 0 {
                let n = self.left.min(written.len());
                self.left -= n;
                if self.in_data {
                    self.data += n;
                }
                written = &written[n..];
                continue;
            }
            let n = (9 - self.header_len).min(written.len());
            self.header[self.header_len..self.header_len + n].copy_from_slice(&written[..n]);
            self.header_len += n;
            written = &written[n..];
            if self.header_len == 9 {
                let [a, b, c, kind, ..] = self.header;
                self.left = u32::from_be_bytes([0, a, b, c]) as usize;
                self.in_data = kind == 0;
                self.header_len = 0;
            }
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Counted<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Counted<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let n = ready!(Pin::new(&mut self.io).poll_write(cx, buf))?;
        self.count(&buf[..n]);
        Poll::Ready(Ok(n))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(Pin::new(&mut self.io).poll_flush(cx))?;
        let data = self.data;
        self.flushed
            .send_if_modified(|old| std::mem::replace(old, data) != data);
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

/// Cuts the rendered request down to the body bytes that left, however the exchange ends
/// (including being dropped by the total timeout).
struct Trim<'a> {
    request: &'a mut Bytes,
    head_len: usize,
    sent: watch::Receiver<usize>,
    /// Flushed on the connection before this request.
    before: usize,
}

impl Drop for Trim<'_> {
    fn drop(&mut self) {
        let keep = self.head_len + (*self.sent.borrow() - self.before);
        self.request.truncate(keep);
    }
}

/// An open HTTP/2 connection. It carries one stream at a time.
pub(crate) struct H2Conn {
    client: h2::client::SendRequest<Bytes>,
    /// DATA payload bytes flushed over the life of the connection.
    sent: watch::Receiver<usize>,
    driver: AbortOnDrop,
}

impl H2Conn {
    pub fn open(&self) -> bool {
        !self.driver.0.is_finished()
    }
}

pub(crate) async fn handshake<S>(stream: S) -> Result<H2Conn, Fail>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (flushed, sent) = watch::channel(0);
    let (client, connection) = h2::client::Builder::new()
        .enable_push(false)
        .max_header_list_size(MAX_HEADER_LIST)
        .handshake::<_, Bytes>(Counted::new(stream, flushed))
        .await
        .map_err(h2_error)?;
    let driver = AbortOnDrop(tokio::spawn(async move {
        let _ = connection.await;
    }));
    Ok(H2Conn {
        client,
        sent,
        driver,
    })
}

/// The failure, and whether it was the connection (not this one stream) that failed.
fn broken(e: h2::Error) -> (Fail, bool) {
    let dead = e.is_io() || e.is_go_away();
    (h2_error(e), dead)
}

/// Sends the prepared request on a new stream and reads the response into `acc`. `Ok(true)` if
/// the connection may carry another: the whole request left and the response ended.
///
/// `request` holds the rendering of the whole request. A response may arrive before the upload
/// is over; the upload then gets one more second. If it is still unfinished (or the exchange
/// fails or times out), `request` is cut after the last body byte that was actually written, so a
/// cut upload shows as a body shorter than the one given (and than any `Content-Length`).
pub(crate) async fn exchange(
    conn: &mut H2Conn,
    prepared: Prepared,
    acc: &mut Accumulator,
    request: &mut Bytes,
) -> Result<bool, (Fail, bool)> {
    let body_len = prepared.body.len();
    let mut sent = conn.sent.clone();
    let before = *sent.borrow();
    let _trim = Trim {
        request,
        head_len: prepared.rendered.len() - body_len,
        sent: sent.clone(),
        before,
    };
    let mut client = conn.client.clone().ready().await.map_err(broken)?;
    let end = body_len == 0;
    let (response, mut send_stream) = client.send_request(prepared.request, end).map_err(broken)?;
    if !end {
        // A server may answer and reset before taking the whole body; the response still counts.
        let _ = send_stream.send_data(prepared.body, true);
    }
    let response = response.await.map_err(broken)?;
    acc.first_byte = Some(Instant::now());
    let (parts, mut body) = response.into_parts();
    acc.status = Some(parts.status.as_u16());
    let mut head = format!("HTTP/2 {}\r\n", parts.status.as_u16()).into_bytes();
    write_headers(&mut head, &parts.headers);
    head.extend_from_slice(b"\r\n");
    acc.head.extend_from_slice(&head);

    read_body(&mut body, acc).await.map_err(|f| (f, false))?;

    if !end {
        // Both streams stay alive here: dropping them would cancel the upload.
        let _ = tokio::time::timeout(UPLOAD_GRACE, async {
            tokio::select! {
                _ = sent.wait_for(|&n| n - before >= body_len) => {}
                _ = std::future::poll_fn(|cx| send_stream.poll_reset(cx)) => {}
            }
        })
        .await;
    }
    let uploaded = *sent.borrow() - before >= body_len;
    Ok(uploaded && body.is_end_stream())
}

async fn read_body(body: &mut h2::RecvStream, acc: &mut Accumulator) -> Result<(), Fail> {
    while let Some(chunk) = body.data().await {
        let chunk = chunk.map_err(h2_error)?;
        let _ = body.flow_control().release_capacity(chunk.len());
        if !acc.push_body(&chunk) {
            return Ok(());
        }
    }
    if let Some(trailers) = body.trailers().await.map_err(h2_error)? {
        let mut out = Vec::new();
        write_headers(&mut out, &trailers);
        // Head, interim responses and trailers share one budget (rule 9).
        if out.len() > acc.head_room() {
            return Err(Fail::new(
                ErrorKind::Malformed,
                "HTTP/2: head and trailers together exceed 1 MiB",
            ));
        }
        acc.trailers.extend_from_slice(&out);
    }
    Ok(())
}
