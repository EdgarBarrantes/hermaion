//! HTTP/1 from the client, forwarded byte-faithfully to an HTTP/1 server.
//!
//! # Where a message ends: the framing rule
//!
//! Hermaion forwards heads byte for byte and bodies re-framed (chunks are decoded and written
//! again), so its own reading of where a message ends decides which bytes belong to which
//! request. Hermaion's view of that must never differ from what a peer makes of the bytes it
//! forwards. Three things follow.
//!
//! 1. **One reading, the most lenient.** The framing headers are looked for the way the
//!    most forgiving peer would (`head::scan`): a line ends at CRLF, at a bare LF and at a
//!    bare CR, a name may have whitespace or control bytes around it, a folded line counts
//!    as a header. So no peer sees a `Content-Length` or a `chunked` that Hermaion missed.
//!
//! 2. **Odd is forwarded unchanged and nothing is reused after it.** Odd means: anything
//!    `scan` flags (bare LF or CR, folded line, name not directly before its colon, line
//!    without a colon), a `Transfer-Encoding` that is not the one word `chunked`, or a
//!    `Transfer-Encoding` beside a `Content-Length`.
//!    - An odd request goes to the server as it came, because sending odd requests is what
//!      a testing proxy is for. Hermaion takes `chunked` over a length and a length over
//!      nothing, reads one response, then closes the server connection and the client
//!      connection. Whatever the server made of the rest is never taken for the answer to
//!      a later request.
//!    - An odd response is delivered by the reading that ends first: `chunked` if every
//!      client sees it, else the length (also beside a foreign transfer coding), else until
//!      the server closes. Then the client connection is closed, so a client that stops at
//!      the length and one that reads on to the close have received the same bytes.
//!    - A response read until the server closes always ends the client connection.
//!
//! 3. **Refused when no reading is safe, with an answer and a flow that carries the error.**
//!    - A length Hermaion cannot read (`+5`, `0x5`, `5, 5`, two that differ): 400 for a
//!      request, 502 for a response.
//!    - A chunked body that is not well formed (size not plain hex, chunk data not followed
//!      by CRLF, a bare LF): 400 for a request, a failed flow and a closed connection for a
//!      response. Hermaion decodes chunks, so it cannot pass malformed ones on unchanged, and
//!      guessing would drop or invent bytes.
//!    - A response with a length beside a `chunked` that not every client reads as chunked
//!      (listed with other codings, on several lines, or in a head with odd lines): 502. One
//!      client would stop at the length while Hermaion is still relaying chunks.
//!    - A 101 to a request that asked for no upgrade: 502.
//!
//! A message edited in Intercept is written exactly as given, with no transfer coding
//! applied, whatever its head says. Hermaion still reads it the lenient way to decide what
//! happens next: unless it is plainly framed (clean head, body exactly as long as the head
//! says), the connection it was written to is closed after the exchange.
//!
//! To send malformed chunks or an unreadable length, edit the request in Intercept or use
//! Repeater: both write raw bytes.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::task::{Context, Waker};
use std::time::{Duration, Instant};

use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader, ReadHalf, WriteHalf,
};

use super::body::{self, BodyReader, Framing, Piece};
use super::upstream::{self, Alpn, Io};
use super::{head, ws};
use crate::app::App;
use crate::exchange::{Exchange, MAX_BUFFER, Sink, absolute_url};
use crate::model::TlsInfo;

pub type ClientReader = BufReader<ReadHalf<Io>>;
pub type ClientWriter = WriteHalf<Io>;

/// Where the requests of a CONNECT tunnel go.
#[derive(Clone)]
pub struct Tunnel {
    pub scheme: &'static str,
    pub host: String,
    pub port: u16,
    pub sni: Option<String>,
}

/// One connection to a server.
pub struct Upstream {
    pub r: BufReader<ReadHalf<Io>>,
    pub w: WriteHalf<Io>,
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub tls: Option<TlsInfo>,
    pub remote: Option<String>,
    pub absolute_form: bool,
    reused: bool,
}

impl Upstream {
    pub fn new(
        io: Io,
        scheme: &str,
        host: &str,
        port: u16,
        tls: Option<TlsInfo>,
        remote: Option<String>,
        absolute_form: bool,
    ) -> Upstream {
        let (r, w) = tokio::io::split(io);
        Upstream {
            r: BufReader::with_capacity(32 * 1024, r),
            w,
            scheme: scheme.into(),
            host: host.into(),
            port,
            tls,
            remote,
            absolute_form,
            reused: false,
        }
    }

    /// For a connection opened before its request arrived: it may have timed out since.
    pub fn idle(mut self) -> Upstream {
        self.reused = true;
        self
    }

    /// Whether a kept connection has closed, or has sent something nobody asked for.
    fn stale(&mut self) -> bool {
        let mut cx = Context::from_waker(Waker::noop());
        !Pin::new(&mut self.r).poll_fill_buf(&mut cx).is_pending()
    }

    pub async fn connect(
        app: &App,
        scheme: &str,
        host: &str,
        port: u16,
        sni: Option<&str>,
    ) -> io::Result<Upstream> {
        let secure = scheme == "https";
        let dialed = upstream::dial(app, host, port, secure).await?;
        let (io, tls): (Io, _) = if secure {
            let (io, info, _) =
                upstream::tls(app, dialed.tcp, sni.unwrap_or(host), Alpn::H1).await?;
            (io, Some(info))
        } else {
            (Box::new(dialed.tcp), None)
        };
        Ok(Upstream::new(
            io,
            scheme,
            host,
            port,
            tls,
            dialed.remote,
            dialed.absolute_form,
        ))
    }
}

pub enum Next {
    Close,
    /// The client asked for a tunnel to this authority.
    Connect(String, ClientReader, ClientWriter),
}

/// How long each wait on a peer may last, from the settings. `None` is no limit.
#[derive(Clone, Copy)]
pub struct Limits {
    /// A kept-alive client connection with no next request.
    pub idle: Option<Duration>,
    /// The first request of a connection, and a request head once it has begun.
    pub head: Option<Duration>,
    pub connect: Option<Duration>,
    /// The response head, counted from the last request byte sent.
    pub response: Option<Duration>,
    /// A body, in either direction, that stops moving.
    pub body: Option<Duration>,
}

impl Limits {
    pub fn of(app: &App) -> Limits {
        let s = app.settings();
        let secs = |n: u32| (n > 0).then(|| Duration::from_secs(n.into()));
        Limits {
            idle: secs(s.client_idle_timeout_s),
            head: secs(s.head_timeout_s),
            connect: secs(s.connect_timeout_s),
            response: secs(s.response_timeout_s),
            body: secs(s.body_idle_timeout_s),
        }
    }
}

fn timed_out(what: &str, limit: Duration) -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        format!("timed out {what} (limit {} s)", limit.as_secs()),
    )
}

/// `fut`, or a `TimedOut` error that names `what` once it has taken longer than `limit`.
pub async fn within<T>(
    limit: Option<Duration>,
    what: &str,
    fut: impl Future<Output = io::Result<T>>,
) -> io::Result<T> {
    let Some(limit) = limit else {
        return fut.await;
    };
    match tokio::time::timeout(limit, fut).await {
        Ok(r) => r,
        Err(_) => Err(timed_out(what, limit)),
    }
}

const TO_SERVER: &str = "writing to the server";
const TO_CLIENT: &str = "writing to the client";

/// `write_all` with the limit on each piece, so only a peer that has stopped reading runs
/// into it, however large the whole is.
async fn write_idle<W: AsyncWrite + Unpin>(
    w: &mut W,
    data: &[u8],
    limit: Option<Duration>,
    what: &str,
) -> io::Result<()> {
    for piece in data.chunks(64 * 1024) {
        within(limit, what, w.write_all(piece)).await?;
    }
    Ok(())
}

/// One piece of body in the given framing, flushed so that streams stay live.
async fn write_body<W: AsyncWrite + Unpin>(
    w: &mut W,
    data: &[u8],
    chunked: bool,
    limit: Option<Duration>,
    what: &str,
) -> io::Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    if chunked {
        let size = format!("{:x}\r\n", data.len());
        write_idle(w, size.as_bytes(), limit, what).await?;
        write_idle(w, data, limit, what).await?;
        write_idle(w, b"\r\n", limit, what).await?;
    } else {
        write_idle(w, data, limit, what).await?;
    }
    within(limit, what, w.flush()).await
}

async fn write_end<W: AsyncWrite + Unpin>(
    w: &mut W,
    trailers: &[u8],
    chunked: bool,
    limit: Option<Duration>,
    what: &str,
) -> io::Result<()> {
    if chunked {
        write_idle(w, b"0\r\n", limit, what).await?;
        write_idle(w, trailers, limit, what).await?;
        write_idle(w, b"\r\n", limit, what).await?;
    }
    within(limit, what, w.flush()).await
}

struct Request {
    scheme: String,
    host: String,
    port: u16,
    head: Vec<u8>,
    framing: Framing,
    /// Another reader could see the request end elsewhere: forwarded, then nothing reused.
    ambiguous: bool,
    /// The client asked to keep its connection.
    persistent: bool,
}

/// Where a request goes: `(scheme, host, port, path)`. `None` for a target that names no
/// server (a `CONNECT` outside a tunnel included).
fn route(
    tunnel: Option<&Tunnel>,
    method: &str,
    target: &str,
) -> Option<(String, String, u16, String)> {
    match tunnel {
        Some(t) => Some((
            t.scheme.to_string(),
            t.host.clone(),
            t.port,
            origin_form(target),
        )),
        None if method.eq_ignore_ascii_case("CONNECT") => None,
        None => parse_absolute(target),
    }
}

/// Serve requests from one client connection until it closes or asks for a tunnel.
pub async fn serve(
    app: Arc<App>,
    client: Io,
    tunnel: Option<Tunnel>,
    mut slot: Option<Upstream>,
) -> io::Result<Next> {
    let (r, mut cw) = tokio::io::split(client);
    let mut cr = BufReader::with_capacity(16 * 1024, r);
    let mut fresh = true;
    loop {
        let limits = Limits::of(&app);
        // A connection that says nothing is closed without a word: there is no request to
        // answer. A new one gets the head limit, a kept one the longer idle limit.
        let wait = if fresh { limits.head } else { limits.idle };
        fresh = false;
        if !matches!(within(wait, "", cr.fill_buf()).await, Ok(b) if !b.is_empty()) {
            break;
        }
        let mut raw = Vec::new();
        let read = within(
            limits.head,
            "reading the request head",
            body::read_head_into(&mut cr, &mut raw),
        )
        .await;
        match read {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) => {
                refuse_head(&app, &mut cr, &mut cw, tunnel.as_ref(), &raw, &e).await?;
                break;
            }
        }
        let Some((method, target, version)) = head::request_line(&raw) else {
            reply(&mut cw, "400 Bad Request", "malformed request line", true).await?;
            break;
        };
        if tunnel.is_none() && method.eq_ignore_ascii_case("CONNECT") {
            let authority = target.to_string();
            return Ok(Next::Connect(authority, cr, cw));
        }
        let Some((scheme, host, port, path)) = route(tunnel.as_ref(), method, target) else {
            reply(
                &mut cw,
                "400 Bad Request",
                "this is the Hermaion proxy port: configure it as an HTTP proxy, the UI is on the app port",
                true,
            )
            .await?;
            break;
        };
        // A client from the network may not reach this machine through the proxy: refused
        // before anything is recorded. Tunnels were checked when they were opened.
        if tunnel.is_none()
            && let Err(e) = upstream::check_client_target(&app, &host, port).await
        {
            reply(&mut cw, "403 Forbidden", &e.to_string(), true).await?;
            break;
        }
        let wire = head::remove(
            &head::with_request_line(&raw, &path, None),
            &["proxy-connection", "proxy-authorization"],
        );
        // Judged on the head as the client sent it.
        let plan = match body::request_plan(&raw) {
            Ok(p) => p,
            Err(e) => {
                let mut ex = Exchange::new(app.clone(), "proxy", &scheme, &host, port, &wire);
                ex.fail(format!("refused with 400: {e}"));
                reply_final(&mut cr, &mut cw, "400 Bad Request", &e.to_string()).await?;
                break;
            }
        };
        let proxy_close = head::has_token(&raw, "proxy-connection", "close");
        let persistent = if version == "HTTP/1.0" {
            head::has_token(&raw, "connection", "keep-alive")
                || head::has_token(&raw, "proxy-connection", "keep-alive")
        } else {
            !head::has_token(&raw, "connection", "close") && !proxy_close
        };
        if plan.framing != Framing::Empty && head::has_token(&raw, "expect", "100-continue") {
            cw.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await?;
            cw.flush().await?;
        }
        let request = Request {
            scheme,
            host,
            port,
            head: wire,
            framing: plan.framing,
            ambiguous: plan.ambiguous,
            persistent,
        };
        let sni = tunnel.as_ref().and_then(|t| t.sni.as_deref());
        if !exchange(&app, &mut cr, &mut cw, &mut slot, request, sni, limits).await? {
            break;
        }
    }
    let _ = cw.shutdown().await;
    Ok(Next::Close)
}

/// A request head that never became whole: too large, or too slow. It is answered, and
/// recorded when its first line says where it was going.
async fn refuse_head(
    app: &Arc<App>,
    cr: &mut ClientReader,
    cw: &mut ClientWriter,
    tunnel: Option<&Tunnel>,
    raw: &[u8],
    e: &io::Error,
) -> io::Result<()> {
    let status = match e.kind() {
        io::ErrorKind::TimedOut => "408 Request Timeout",
        io::ErrorKind::InvalidData => "431 Request Header Fields Too Large",
        // Closed inside the head: nobody is left to answer.
        _ => return Ok(()),
    };
    if let Some(end) = memchr::memchr(b'\n', raw).filter(|&end| end <= 16 * 1024)
        && let Some((method, target, _)) = head::request_line(&raw[..end])
        && let Some((scheme, host, port, path)) = route(tunnel, method, target)
        && (tunnel.is_some()
            || upstream::check_client_target(app, &host, port)
                .await
                .is_ok())
    {
        // The first lines are enough to say what it was.
        let mut shown = head::with_request_line(&raw[..=end], &path, None);
        let more = &raw[end + 1..];
        let keep = more.len().min(8 * 1024);
        let cut = memchr::memrchr(b'\n', &more[..keep]).map_or(0, |i| i + 1);
        shown.extend_from_slice(&more[..cut]);
        let code = &status[..3];
        let mut ex = Exchange::new(app.clone(), "proxy", &scheme, &host, port, &shown);
        ex.fail(format!(
            "refused with {code}: {e}; only the start of the head was kept"
        ));
    }
    reply_final(cr, cw, status, &e.to_string()).await
}

fn origin_form(target: &str) -> String {
    match target.split_once("://") {
        Some((scheme, rest)) if !scheme.contains('/') => rest
            .find('/')
            .map_or_else(|| "/".into(), |i| rest[i..].into()),
        _ => target.into(),
    }
}

fn parse_absolute(target: &str) -> Option<(String, String, u16, String)> {
    let (scheme, rest) = target.split_once("://")?;
    let (scheme, default) = match scheme.to_ascii_lowercase().as_str() {
        "http" | "ws" => ("http", 80),
        "https" | "wss" => ("https", 443),
        _ => return None,
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, port) = upstream::split_authority(&rest[..end], Some(default))?;
    let path = &rest[end..];
    let path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    Some((scheme.into(), host, port, path))
}

/// A response made by Hermaion itself.
pub async fn reply(
    w: &mut ClientWriter,
    status: &str,
    message: &str,
    close: bool,
) -> io::Result<()> {
    let body = format!("Hermaion: {message}\n");
    let close = if close { "Connection: close\r\n" } else { "" };
    w.write_all(
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n{close}X-Hermaion-Error: 1\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    )
    .await?;
    w.flush().await
}

/// A last answer to a client that may still be sending: reply, close our side, and read
/// away what is on its way for a moment. Closing on unread input resets the connection,
/// and the reset can overtake the answer.
async fn reply_final(
    cr: &mut ClientReader,
    cw: &mut ClientWriter,
    status: &str,
    message: &str,
) -> io::Result<()> {
    reply(cw, status, message, true).await?;
    let _ = cw.shutdown().await;
    let drain = async {
        let mut room = 4usize << 20;
        while room > 0 {
            match cr.fill_buf().await {
                Ok(buf) if !buf.is_empty() => {
                    let n = buf.len();
                    cr.consume(n);
                    room = room.saturating_sub(n);
                }
                _ => break,
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(1), drain).await;
    Ok(())
}

enum Body {
    /// The whole body, with any chunked trailers.
    Full(Vec<u8>, Vec<u8>),
    /// Still on the wire, possibly after a prefix that outgrew the buffer.
    Stream(Vec<u8>),
}

/// Read the body into memory; give up (keeping what was read) past `MAX_BUFFER`.
async fn buffer<R: AsyncBufRead + Unpin>(
    r: &mut R,
    reader: &mut BodyReader,
    limit: Option<Duration>,
    what: &str,
) -> io::Result<Body> {
    let (mut data, mut trailers) = (Vec::new(), Vec::new());
    while let Some(piece) = within(limit, what, reader.next(r)).await? {
        match piece {
            Piece::Data(d) => data.extend_from_slice(&d),
            Piece::Trailers(t) => trailers = t,
        }
        if data.len() > MAX_BUFFER {
            return Ok(Body::Stream(data));
        }
    }
    Ok(Body::Full(data, trailers))
}

/// Resolves when the client connection fails. The end of what the client sends is not
/// that, unless `end_counts`: a client may close its sending side and still wait for the
/// answer, and nothing tells the two apart until a write to it fails. Pipelined data keeps
/// this pending too.
async fn client_gone(cr: &mut ClientReader, end_counts: bool) -> io::Error {
    match cr.fill_buf().await {
        Err(e) => e,
        Ok([]) if end_counts => io::Error::new(
            io::ErrorKind::ConnectionAborted,
            "client closed the connection",
        ),
        Ok(_) => std::future::pending().await,
    }
}

enum DownError {
    /// The server sent nothing at all.
    NoResponse(io::Error),
    Upstream(io::Error),
    Client(io::Error),
    /// The request body could not be read from the client.
    Request(io::Error),
}

enum UpError {
    /// Reading the request body from the client.
    Body(io::Error),
    /// The client connection failed after the request was sent.
    Gone(io::Error),
    /// Writing to the server; its answer may still come.
    Server(io::Error),
}

enum Done {
    Response {
        keep_client: bool,
        keep_upstream: bool,
    },
    Upgrade(Vec<u8>),
    Dropped,
}

/// What the two halves of an exchange tell each other.
struct Progress {
    start: Instant,
    /// Milliseconds after `start` at which the last request byte went out.
    last: AtomicU64,
    /// The whole request has been written.
    sent: AtomicBool,
    /// Writing the request is over, complete or not.
    over: AtomicBool,
}

impl Progress {
    fn new() -> Progress {
        Progress {
            start: Instant::now(),
            last: AtomicU64::new(0),
            sent: AtomicBool::new(false),
            over: AtomicBool::new(false),
        }
    }

    fn touch(&self) {
        let now = self.start.elapsed().as_millis() as u64;
        self.last.store(now, Ordering::Relaxed);
    }

    fn quiet(&self) -> Duration {
        let last = Duration::from_millis(self.last.load(Ordering::Relaxed));
        self.start.elapsed().saturating_sub(last)
    }
}

struct Upload<'a> {
    head: &'a [u8],
    body: &'a Body,
    /// Write the body in chunks. Never for a request edited in Intercept.
    chunked: bool,
    limit: Option<Duration>,
}

async fn upload(
    cr: &mut ClientReader,
    w: &mut WriteHalf<Io>,
    up: Upload<'_>,
    reader: &mut BodyReader,
    sink: &Sink,
    progress: &Progress,
) -> Result<(), UpError> {
    use UpError::Server;
    let (chunked, limit) = (up.chunked, up.limit);
    write_idle(w, up.head, limit, TO_SERVER)
        .await
        .map_err(Server)?;
    progress.touch();
    match up.body {
        Body::Full(data, trailers) => {
            for piece in data.chunks(1 << 20) {
                write_body(w, piece, chunked, limit, TO_SERVER)
                    .await
                    .map_err(Server)?;
                progress.touch();
            }
            write_end(w, trailers, chunked, limit, TO_SERVER)
                .await
                .map_err(Server)?;
        }
        Body::Stream(prefix) => {
            sink.lock().unwrap().push(prefix);
            write_body(w, prefix, chunked, limit, TO_SERVER)
                .await
                .map_err(Server)?;
            let mut trailers = Vec::new();
            loop {
                let piece = within(limit, "reading the request body", reader.next(cr))
                    .await
                    .map_err(UpError::Body)?;
                match piece {
                    Some(Piece::Data(d)) => {
                        sink.lock().unwrap().push(&d);
                        write_body(w, &d, chunked, limit, TO_SERVER)
                            .await
                            .map_err(Server)?;
                        progress.touch();
                    }
                    Some(Piece::Trailers(t)) => trailers = t,
                    None => break,
                }
            }
            write_end(w, &trailers, chunked, limit, TO_SERVER)
                .await
                .map_err(Server)?;
        }
    }
    progress.touch();
    progress.sent.store(true, Ordering::Release);
    Ok(())
}

/// Read a response head. The limit counts from the moment the request has gone out (or has
/// stopped going out): while a body is still being uploaded the server is rightly silent,
/// and the body's own idle limit is the one that applies.
async fn response_head(
    up: &mut BufReader<ReadHalf<Io>>,
    limit: Option<Duration>,
    progress: &Progress,
) -> io::Result<Option<Vec<u8>>> {
    let Some(limit) = limit else {
        return body::read_head(up).await;
    };
    let read = body::read_head(up);
    tokio::pin!(read);
    loop {
        let left = if progress.over.load(Ordering::Acquire) {
            limit.saturating_sub(progress.quiet())
        } else {
            // Look again soon: the upload ends without telling this side.
            limit.min(Duration::from_millis(500))
        };
        if left.is_zero() {
            return Err(timed_out("waiting for the response head", limit));
        }
        tokio::select! {
            biased;
            r = &mut read => return r,
            () = tokio::time::sleep(left) => {}
        }
    }
}

/// Whether an edited request is framed so plainly that the server cannot have read it any
/// other way: only then is the connection it went out on used again.
fn request_is_plain(h: &[u8], body: &[u8]) -> bool {
    head::end_of_head(h, 0) == Some(h.len())
        && matches!(body::request_plan(h), Ok(p) if !p.ambiguous && fits(p.framing, body))
}

/// The same for an edited response and the client connection.
fn response_is_plain(method: &str, h: &[u8], body: &[u8]) -> bool {
    let Some(status) = head::status_code(h) else {
        return false;
    };
    head::end_of_head(h, 0) == Some(h.len())
        && status >= 200
        && matches!(
            body::response_plan(method, status, h),
            Ok(p) if !p.ambiguous && fits(p.framing, body)
        )
}

/// The bytes are exactly one body in this framing.
fn fits(framing: Framing, body: &[u8]) -> bool {
    match framing {
        Framing::Empty => body.is_empty(),
        Framing::Length(n) => n == body.len() as u64,
        Framing::Chunked => body::is_whole_chunked(body),
        Framing::UntilClose => false,
    }
}

struct Download<'a> {
    method: &'a str,
    /// The request, as sent, asked for a protocol switch.
    asked_upgrade: bool,
    limits: Limits,
    progress: &'a Progress,
}

async fn download(
    up: &mut BufReader<ReadHalf<Io>>,
    cw: &mut ClientWriter,
    ex: &mut Exchange,
    d: Download<'_>,
) -> Result<Done, DownError> {
    use DownError::{Client, Upstream as Up};
    let (method, idle) = (d.method, d.limits.body);
    let mut first = true;
    let (h, status) = loop {
        let h = match response_head(up, d.limits.response, d.progress).await {
            Ok(Some(h)) => h,
            Ok(None) => {
                let e = io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "server closed without answering",
                );
                return Err(if first {
                    DownError::NoResponse(e)
                } else {
                    Up(e)
                });
            }
            Err(e)
                if first
                    && matches!(
                        e.kind(),
                        io::ErrorKind::ConnectionReset | io::ErrorKind::UnexpectedEof
                    ) =>
            {
                return Err(DownError::NoResponse(e));
            }
            Err(e) => return Err(Up(e)),
        };
        first = false;
        let status = head::status_code(&h).ok_or_else(|| {
            Up(io::Error::new(
                io::ErrorKind::InvalidData,
                "server did not answer with HTTP",
            ))
        })?;
        if status == 101 {
            // Passing on a 101 nobody asked for would hand the client connection, and
            // whatever request comes next on it, to this server.
            if !d.asked_upgrade {
                return Err(Up(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the server answered 101 Switching Protocols to a request that asked for no upgrade",
                )));
            }
            return Ok(Done::Upgrade(h));
        }
        if status >= 200 {
            break (h, status);
        }
        // The client was already told to continue; other interim responses pass on.
        if status != 100 {
            write_idle(cw, &h, idle, TO_CLIENT).await.map_err(Client)?;
            within(idle, TO_CLIENT, cw.flush()).await.map_err(Client)?;
        }
    };
    let plan = body::response_plan(method, status, &h).map_err(Up)?;
    let framing = plan.framing;
    let mut reader = BodyReader::new(framing);
    let keep_upstream = framing != Framing::UntilClose
        && !plan.ambiguous
        && !head::has_token(&h, "connection", "close")
        && (!h.starts_with(b"HTTP/1.0") || head::has_token(&h, "connection", "keep-alive"));

    const FROM_SERVER: &str = "waiting for the response body";
    let buffered = if framing != Framing::Empty && ex.wants_response_body(&h) {
        Some(
            buffer(up, &mut reader, idle, FROM_SERVER)
                .await
                .map_err(Up)?,
        )
    } else {
        None
    };
    let (held, trailers, prefix) = match buffered {
        Some(Body::Full(data, trailers)) => (Some(data), trailers, Vec::new()),
        Some(Body::Stream(prefix)) => (None, Vec::new(), prefix),
        None => (None, Vec::new(), Vec::new()),
    };
    // A response without a body is complete as soon as its head is.
    let held = if framing == Framing::Empty {
        Some(Vec::new())
    } else {
        held
    };
    let Ok((h, held)) = ex.response_message(h, held).await else {
        return Ok(Done::Dropped);
    };
    let close = head::has_token(&h, "connection", "close");

    if ex.response_as_given {
        // Edited in Intercept: these bytes and no others, whatever the head promises.
        let data = held.unwrap_or_default();
        write_idle(cw, &h, idle, TO_CLIENT).await.map_err(Client)?;
        write_idle(cw, &data, idle, TO_CLIENT)
            .await
            .map_err(Client)?;
        within(idle, TO_CLIENT, cw.flush()).await.map_err(Client)?;
        return Ok(Done::Response {
            keep_client: !close && response_is_plain(method, &h, &data),
            keep_upstream,
        });
    }

    // How the client will read what is sent: the plan again when a rule changed the head.
    let out = if ex.flow.edited {
        let status = head::status_code(&h).unwrap_or(status);
        body::response_plan(method, status, &h).unwrap_or(body::Plan {
            framing: Framing::UntilClose,
            ambiguous: true,
        })
    } else {
        plan
    };
    let chunked = out.framing == Framing::Chunked;
    write_idle(cw, &h, idle, TO_CLIENT).await.map_err(Client)?;
    let whole = if framing == Framing::Empty {
        // HEAD and 304 heads may describe a body that is not there.
        within(idle, TO_CLIENT, cw.flush()).await.map_err(Client)?;
        out.framing == Framing::Empty
    } else if let Some(data) = held {
        write_body(cw, &data, chunked, idle, TO_CLIENT)
            .await
            .map_err(Client)?;
        write_end(cw, &trailers, chunked, idle, TO_CLIENT)
            .await
            .map_err(Client)?;
        chunked || fits(out.framing, &data)
    } else {
        within(idle, TO_CLIENT, cw.flush()).await.map_err(Client)?;
        ex.response_data(&prefix);
        write_body(cw, &prefix, chunked, idle, TO_CLIENT)
            .await
            .map_err(Client)?;
        let mut trailers = Vec::new();
        while let Some(piece) = within(idle, FROM_SERVER, reader.next(up))
            .await
            .map_err(Up)?
        {
            match piece {
                Piece::Data(d) => {
                    ex.response_data(&d);
                    write_body(cw, &d, chunked, idle, TO_CLIENT)
                        .await
                        .map_err(Client)?;
                }
                Piece::Trailers(t) => trailers = t,
            }
        }
        write_end(cw, &trailers, chunked, idle, TO_CLIENT)
            .await
            .map_err(Client)?;
        out.framing == framing
    };
    // The client connection carries another request only when the client must have seen
    // this response end exactly where Hermaion ended it. A body read until the server closed
    // never qualifies, whatever its head says.
    let keep_client = whole && !close && !out.ambiguous && framing != Framing::UntilClose;
    Ok(Done::Response {
        keep_client,
        keep_upstream,
    })
}

/// Methods a client may send twice without asking.
fn repeatable(method: &str) -> bool {
    matches!(method, "GET" | "HEAD" | "OPTIONS" | "TRACE")
}

/// One request and response. Returns whether the client connection can carry another.
async fn exchange(
    app: &Arc<App>,
    cr: &mut ClientReader,
    cw: &mut ClientWriter,
    slot: &mut Option<Upstream>,
    request: Request,
    sni: Option<&str>,
    limits: Limits,
) -> io::Result<bool> {
    let Request {
        scheme,
        host,
        port,
        head: h,
        framing,
        ambiguous,
        persistent,
    } = request;
    let keep_alive = persistent && !ambiguous;
    let mut ex = Exchange::new(app.clone(), "proxy", &scheme, &host, port, &h);
    let mut reader = BodyReader::new(framing);
    let body = if framing == Framing::Empty {
        Body::Full(Vec::new(), Vec::new())
    } else if ex.wants_request_body() {
        match buffer(cr, &mut reader, limits.body, "reading the request body").await {
            Ok(b) => b,
            Err(e) => {
                ex.fail(format!("reading the request body: {e}"));
                return refuse_body(cr, cw, &e).await.map(|()| false);
            }
        }
    } else {
        Body::Stream(Vec::new())
    };
    let (held, trailers, prefix) = match body {
        Body::Full(data, trailers) => (Some(data), trailers, Vec::new()),
        Body::Stream(prefix) => (None, Vec::new(), prefix),
    };
    let consumed = held.is_some();
    let outcome = tokio::select! {
        biased;
        r = ex.request(h, held) => r,
        // Only watch once the body has been read, or its bytes would look like pipelining.
        // A client that asked to keep its connection and then ends it has left (a closed
        // tab, an aborted fetch), and its request leaves the queue with it. One that never
        // meant to send more may only have closed its sending side, and stays held.
        e = client_gone(cr, persistent), if consumed => {
            ex.fail(format!("{e} while the request was held"));
            return Ok(false);
        }
    };
    let Ok((h, held)) = outcome else {
        reply(cw, "502 Bad Gateway", "request dropped", !keep_alive).await?;
        ex.fail("dropped by user");
        return Ok(keep_alive);
    };
    // How the body goes out, and whether the server can only have read the request the way
    // Hermaion did. If not, its connection is closed after this exchange.
    let (chunked, plain) = if ex.request_as_given {
        let body = held.as_deref().unwrap_or_default();
        (false, request_is_plain(&h, body))
    } else if ex.flow.edited {
        // A rule changed the head: judge what is sent now.
        match body::request_plan(&h) {
            Ok(p) => {
                let whole = match &held {
                    Some(data) => p.framing == Framing::Chunked || fits(p.framing, data),
                    None => p.framing == framing,
                };
                (p.framing == Framing::Chunked, whole && !p.ambiguous)
            }
            Err(_) => (false, false),
        }
    } else {
        (framing == Framing::Chunked, !ambiguous)
    };
    let body = match held {
        Some(data) => Body::Full(data, trailers),
        None => Body::Stream(prefix),
    };
    let method = ex.flow.method.clone();
    let asked_upgrade =
        head::value(&h, "upgrade").is_some() && head::has_token(&h, "connection", "upgrade");
    let mut retried = false;

    loop {
        // A kept connection that has closed, or has said something unasked, is not written
        // to: finding that out after the request has gone would mean sending it twice.
        let mut reusable = slot
            .take()
            .filter(|u| u.scheme == scheme && u.host == host && u.port == port);
        if reusable.as_mut().is_some_and(Upstream::stale) {
            reusable = None;
        }
        let mut up = match reusable {
            Some(u) => u,
            None => {
                let connect = Upstream::connect(app, &scheme, &host, port, sni);
                match within(limits.connect, "connecting to the server", connect).await {
                    Ok(u) => u,
                    Err(e) => {
                        let keep = keep_alive && consumed;
                        let status = match e.kind() {
                            io::ErrorKind::PermissionDenied => "403 Forbidden",
                            io::ErrorKind::TimedOut => "504 Gateway Timeout",
                            _ => "502 Bad Gateway",
                        };
                        reply(cw, status, &e.to_string(), !keep).await?;
                        ex.fail(e.to_string());
                        return Ok(keep);
                    }
                }
            }
        };
        ex.upstream(up.tls.clone(), up.remote.clone());
        let wire = if up.absolute_form {
            let target = head::request_line(&h).map_or("/", |l| l.1);
            head::with_request_line(&h, &absolute_url(&scheme, &host, port, target), None)
        } else {
            h.clone()
        };
        let sink = ex.request_sink();
        let progress = Progress::new();
        let result = {
            let send = async {
                let request = Upload {
                    head: &wire,
                    body: &body,
                    chunked,
                    limit: limits.body,
                };
                let uploaded = upload(cr, &mut up.w, request, &mut reader, &sink, &progress).await;
                progress.touch();
                progress.over.store(true, Ordering::Release);
                uploaded?;
                // Then notice a client that goes away during a long response. After an
                // upgrade what the client sends belongs to the tunnel.
                if !asked_upgrade {
                    return Err(UpError::Gone(client_gone(cr, false).await));
                }
                Ok(())
            };
            let d = Download {
                method: &method,
                asked_upgrade,
                limits,
                progress: &progress,
            };
            let receive = download(&mut up.r, cw, &mut ex, d);
            tokio::pin!(send, receive);
            let mut sending = true;
            loop {
                tokio::select! {
                    biased;
                    r = &mut receive => break r,
                    r = &mut send, if sending => {
                        sending = false;
                        match r {
                            Err(UpError::Body(e)) => break Err(DownError::Request(e)),
                            Err(UpError::Gone(e)) => break Err(DownError::Client(e)),
                            // A failed write to the server can still be followed by its answer.
                            Err(UpError::Server(e)) => tracing::debug!("request not fully sent: {e}"),
                            Ok(()) => {}
                        }
                    }
                }
            }
        };
        let sent = progress.sent.load(Ordering::Acquire);
        match result {
            Ok(Done::Response {
                keep_client,
                keep_upstream,
            }) => {
                ex.finish();
                if sent && keep_upstream && plain {
                    up.reused = true;
                    *slot = Some(up);
                }
                return Ok(keep_alive && keep_client && sent);
            }
            Ok(Done::Dropped) => {
                reply(cw, "502 Bad Gateway", "response dropped", true).await?;
                ex.fail("response dropped by user");
                return Ok(false);
            }
            Ok(Done::Upgrade(response)) => {
                let Ok((response, _)) = ex.response_message(response, Some(Vec::new())).await
                else {
                    ex.fail("response dropped by user");
                    return Ok(false);
                };
                cw.write_all(&response).await?;
                cw.flush().await?;
                ex.flow.is_websocket = head::has_token(&response, "upgrade", "websocket");
                ex.publish();
                let parse = ex
                    .flow
                    .is_websocket
                    .then(|| ws::Recorder::new(app.clone(), ex.flow.id, &response));
                ws::relay(cr, cw, &mut up.r, &mut up.w, parse).await;
                ex.finish();
                return Ok(false);
            }
            // A kept connection the server closed just as the request went out. The server
            // may have acted on it all the same, so only a request that is safe to repeat is
            // sent again, once, on a new connection.
            Err(DownError::NoResponse(_))
                if up.reused
                    && !retried
                    && repeatable(&method)
                    && matches!(body, Body::Full(..)) =>
            {
                retried = true;
            }
            Err(DownError::NoResponse(e)) if up.reused && !repeatable(&method) => {
                let e = format!(
                    "{e} on a connection that was already open; not sent again, because a {method} request may have been acted on"
                );
                reply(cw, "502 Bad Gateway", &e, true).await?;
                ex.fail(e);
                return Ok(false);
            }
            Err(DownError::NoResponse(e) | DownError::Upstream(e)) => {
                if ex.flow.status.is_none() {
                    let status = if e.kind() == io::ErrorKind::TimedOut {
                        "504 Gateway Timeout"
                    } else {
                        "502 Bad Gateway"
                    };
                    reply(cw, status, &e.to_string(), true).await?;
                }
                ex.fail(e.to_string());
                return Ok(false);
            }
            Err(DownError::Client(e)) => {
                ex.fail(format!("client: {e}"));
                return Ok(false);
            }
            Err(DownError::Request(e)) => {
                ex.fail(format!("reading the request body: {e}"));
                if ex.flow.status.is_none() {
                    refuse_body(cr, cw, &e).await?;
                }
                return Ok(false);
            }
        }
    }
}

/// Tell the client why its request body was not taken, when there is something to tell.
async fn refuse_body(
    cr: &mut ClientReader,
    cw: &mut ClientWriter,
    e: &io::Error,
) -> io::Result<()> {
    let status = match e.kind() {
        io::ErrorKind::TimedOut => "408 Request Timeout",
        io::ErrorKind::InvalidData => "400 Bad Request",
        // The client went away.
        _ => return Ok(()),
    };
    reply_final(cr, cw, status, &e.to_string()).await
}
