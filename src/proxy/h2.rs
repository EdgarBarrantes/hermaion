//! HTTP/2 on both sides. h2 is only offered to a client after the server chose it, so no
//! translation to HTTP/1.1 is needed.

use std::convert::Infallible;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full, combinators::UnsyncBoxBody};
use hyper::body::{Body as HttpBody, Frame, Incoming};
use hyper::client::conn::http2::SendRequest;
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::sync::mpsc;

use super::h1::{Limits, Tunnel, within};
use super::head;
use super::upstream::{self, Alpn, Io};
use crate::app::App;
use crate::exchange::{Exchange, MAX_BUFFER, Sink};
use crate::model::TlsInfo;

type ProxyBody = UnsyncBoxBody<Bytes, io::Error>;
/// Room for the large cookie and token headers labs like to send.
const MAX_HEADERS: u32 = 256 * 1024;
type Frames = mpsc::Receiver<io::Result<Frame<Bytes>>>;

/// Headers that belong to one HTTP/1 connection and are not allowed in HTTP/2.
const HOP: [&str; 5] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "transfer-encoding",
    "upgrade",
];

struct Channel(Frames);

impl HttpBody for Channel {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        self.0.poll_recv(cx)
    }
}

fn full(data: Vec<u8>, trailers: Option<HeaderMap>) -> ProxyBody {
    let Some(trailers) = trailers else {
        return Full::new(Bytes::from(data))
            .map_err(|e| match e {})
            .boxed_unsync();
    };
    let (tx, rx) = mpsc::channel(2);
    if !data.is_empty() {
        let _ = tx.try_send(Ok(Frame::data(Bytes::from(data))));
    }
    let _ = tx.try_send(Ok(Frame::trailers(trailers)));
    Channel(rx).boxed_unsync()
}

struct Conn {
    app: Arc<App>,
    tunnel: Tunnel,
    /// Kept because stream tasks do not inherit the connection's mark.
    remote_client: bool,
    sender: tokio::sync::Mutex<Option<SendRequest<ProxyBody>>>,
    info: Mutex<(Option<TlsInfo>, Option<String>)>,
    /// Streams under way, and when the last one ended: an idle connection is closed.
    streams: AtomicUsize,
    born: Instant,
    last_end: AtomicU64,
}

/// One stream under way, from its request to the end of its response.
struct Stream(Arc<Conn>);

impl Stream {
    fn new(conn: &Arc<Conn>) -> Stream {
        conn.streams.fetch_add(1, Ordering::AcqRel);
        Stream(conn.clone())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let now = self.0.born.elapsed().as_millis() as u64;
        self.0.last_end.store(now, Ordering::Release);
        self.0.streams.fetch_sub(1, Ordering::AcqRel);
    }
}

/// When the request has gone out, so that the wait for the response head can be timed
/// from there: the server is rightly silent while a body is still being uploaded.
struct Upload {
    start: Instant,
    last: AtomicU64,
    over: AtomicBool,
}

impl Upload {
    fn new(over: bool) -> Arc<Upload> {
        Arc::new(Upload {
            start: Instant::now(),
            last: AtomicU64::new(0),
            over: AtomicBool::new(over),
        })
    }

    fn touch(&self) {
        let now = self.start.elapsed().as_millis() as u64;
        self.last.store(now, Ordering::Relaxed);
    }

    fn end(&self) {
        self.touch();
        self.over.store(true, Ordering::Release);
    }

    /// How much of `limit` is left; `None` once it has run out.
    fn left(&self, limit: Duration) -> Option<Duration> {
        if !self.over.load(Ordering::Acquire) {
            // Look again soon: the upload ends without telling.
            return Some(limit.min(Duration::from_millis(500)));
        }
        let last = Duration::from_millis(self.last.load(Ordering::Relaxed));
        let quiet = self.start.elapsed().saturating_sub(last);
        Some(limit.saturating_sub(quiet)).filter(|left| !left.is_zero())
    }
}

fn timed_out(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::TimedOut
}

impl Conn {
    async fn h2_handshake(&self, io: Io) -> io::Result<SendRequest<ProxyBody>> {
        let (sender, connection) = hyper::client::conn::http2::Builder::new(TokioExecutor::new())
            .adaptive_window(true)
            .max_header_list_size(MAX_HEADERS)
            .handshake(TokioIo::new(io))
            .await
            .map_err(io::Error::other)?;
        tokio::spawn(async move {
            if let Err(e) = connection.await {
                tracing::debug!("upstream h2: {e}");
            }
        });
        Ok(sender)
    }

    /// The shared server connection, reopened if it has closed.
    async fn server(&self) -> io::Result<SendRequest<ProxyBody>> {
        let mut slot = self.sender.lock().await;
        if let Some(s) = slot.as_ref().filter(|s| !s.is_closed()) {
            return Ok(s.clone());
        }
        let t = &self.tunnel;
        let dial = upstream::dial(&self.app, &t.host, t.port, true);
        let dialed = upstream::for_client(self.remote_client, dial).await?;
        let name = t.sni.as_deref().unwrap_or(&t.host);
        let (io, info, h2) = upstream::tls(&self.app, dialed.tcp, name, Alpn::H2H1).await?;
        if !h2 {
            return Err(io::Error::other(
                "the server stopped offering HTTP/2: reload to reconnect",
            ));
        }
        *self.info.lock().unwrap() = (Some(info), dialed.remote);
        let sender = self.h2_handshake(io).await?;
        *slot = Some(sender.clone());
        Ok(sender)
    }
}

pub async fn serve(
    app: Arc<App>,
    client: Io,
    tunnel: Tunnel,
    server: Option<(Io, TlsInfo, Option<String>)>,
) -> io::Result<()> {
    let conn = Arc::new(Conn {
        app,
        tunnel,
        remote_client: upstream::client_is_remote(),
        sender: Default::default(),
        info: Default::default(),
        streams: AtomicUsize::new(0),
        born: Instant::now(),
        last_end: AtomicU64::new(0),
    });
    if let Some((io, info, remote)) = server {
        *conn.info.lock().unwrap() = (Some(info), remote);
        // The client is only offered h2 when the server chose it.
        let sender = conn.h2_handshake(io).await?;
        *conn.sender.lock().await = Some(sender);
    }
    let watched = conn.clone();
    let service = hyper::service::service_fn(move |req| {
        let conn = conn.clone();
        async move { Ok::<_, Infallible>(handle(conn, req).await) }
    });
    let serving = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
        .adaptive_window(true)
        .max_header_list_size(MAX_HEADERS)
        .serve_connection(TokioIo::new(client), service);
    tokio::pin!(serving);
    // A connection with no stream under way is closed like an idle HTTP/1 one: after the
    // head limit when it never carried a request, after the idle limit otherwise.
    let mut closing = false;
    loop {
        tokio::select! {
            r = &mut serving => return r.map_err(io::Error::other),
            // Told to finish and still here (a client that never spoke HTTP/2 at all).
            () = tokio::time::sleep(Duration::from_secs(3)), if closing => return Ok(()),
            () = tokio::time::sleep(Duration::from_secs(1)), if !closing => {
                let limits = Limits::of(&watched.app);
                let last = watched.last_end.load(Ordering::Acquire);
                let limit = if last == 0 { limits.head } else { limits.idle };
                let quiet = watched
                    .born
                    .elapsed()
                    .saturating_sub(Duration::from_millis(last));
                if watched.streams.load(Ordering::Acquire) == 0
                    && limit.is_some_and(|limit| quiet >= limit)
                {
                    serving.as_mut().graceful_shutdown();
                    closing = true;
                }
            }
        }
    }
}

fn error(status: StatusCode, message: &str) -> Response<ProxyBody> {
    let mut r = Response::new(full(format!("Hermaion: {message}\n").into_bytes(), None));
    *r.status_mut() = status;
    r.headers_mut().insert(
        "content-type",
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    r.headers_mut()
        .insert("x-hermaion-error", HeaderValue::from_static("1"));
    r
}

/// The request head in the HTTP/1 form the history, rules and intercept work on.
fn request_head(parts: &http::request::Parts, tunnel: &Tunnel) -> Vec<u8> {
    let path = parts.uri.path_and_query().map_or("/", |p| p.as_str());
    let host = parts
        .uri
        .authority()
        .map(|a| a.as_str().to_string())
        .or_else(|| {
            parts
                .headers
                .get("host")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        })
        .unwrap_or_else(|| upstream::authority(&tunnel.host, tunnel.port, 443));
    let mut h = format!("{} {path} HTTP/2\r\nHost: {host}\r\n", parts.method).into_bytes();
    let mut cookies_done = false;
    for (name, value) in &parts.headers {
        if name == "host" {
            continue;
        }
        if name == "cookie" {
            if cookies_done {
                continue;
            }
            cookies_done = true;
            h.extend_from_slice(b"cookie: ");
            let all: Vec<&[u8]> = parts
                .headers
                .get_all("cookie")
                .iter()
                .map(|v| v.as_bytes())
                .collect();
            h.extend_from_slice(&all.join(&b"; "[..]));
        } else {
            h.extend_from_slice(name.as_str().as_bytes());
            h.extend_from_slice(b": ");
            h.extend_from_slice(value.as_bytes());
        }
        h.extend_from_slice(b"\r\n");
    }
    h.extend_from_slice(b"\r\n");
    h
}

fn response_head(parts: &http::response::Parts) -> Vec<u8> {
    let status = parts.status;
    let mut h = format!("HTTP/2 {}", status.as_u16()).into_bytes();
    if let Some(reason) = status.canonical_reason() {
        h.push(b' ');
        h.extend_from_slice(reason.as_bytes());
    }
    h.extend_from_slice(b"\r\n");
    for (name, value) in &parts.headers {
        h.extend_from_slice(name.as_str().as_bytes());
        h.extend_from_slice(b": ");
        h.extend_from_slice(value.as_bytes());
        h.extend_from_slice(b"\r\n");
    }
    h.extend_from_slice(b"\r\n");
    h
}

fn header_map<'a>(
    lines: impl Iterator<Item = (&'a [u8], &'a [u8])>,
    skip_host: bool,
) -> Result<HeaderMap, String> {
    let mut map = HeaderMap::new();
    for (name, value) in lines {
        let name = HeaderName::from_bytes(name)
            .map_err(|_| format!("invalid header name {:?}", String::from_utf8_lossy(name)))?;
        if HOP.contains(&name.as_str())
            || skip_host && name == "host"
            || name == "te" && value != b"trailers"
        {
            continue;
        }
        let value = HeaderValue::from_bytes(value)
            .map_err(|_| format!("invalid value for header {name}"))?;
        map.append(name, value);
    }
    Ok(map)
}

fn h2_request(h: &[u8], tunnel: &Tunnel, body: ProxyBody) -> Result<Request<ProxyBody>, String> {
    let (method, path, _) = head::request_line(h).ok_or("invalid request line")?;
    let authority = head::value(h, "host")
        .map(|v| String::from_utf8_lossy(v).into_owned())
        .unwrap_or_else(|| upstream::authority(&tunnel.host, tunnel.port, 443));
    let uri = http::Uri::builder()
        .scheme("https")
        .authority(authority)
        .path_and_query(path)
        .build()
        .map_err(|e| format!("invalid target: {e}"))?;
    let mut req = Request::new(body);
    *req.method_mut() = method.parse().map_err(|_| "invalid method")?;
    *req.uri_mut() = uri;
    *req.version_mut() = http::Version::HTTP_2;
    *req.headers_mut() = header_map(head::headers(h), true)?;
    Ok(req)
}

fn h2_response(h: &[u8], body: ProxyBody) -> Response<ProxyBody> {
    let status = head::status_code(h).and_then(|c| StatusCode::from_u16(c).ok());
    let mut r = Response::new(body);
    *r.status_mut() = status.unwrap_or(StatusCode::BAD_GATEWAY);
    for (name, value) in head::headers(h) {
        // A header an edit made invalid is left out rather than failing the response.
        if let Ok(mut one) = header_map(std::iter::once((name, value)), false) {
            r.headers_mut()
                .extend(one.drain().filter_map(|(n, v)| Some((n?, v))));
        }
    }
    r
}

type Source = Incoming;

const FROM_SERVER: &str = "waiting for the response body";

async fn next_frame(source: &mut Source) -> io::Result<Option<Frame<Bytes>>> {
    BodyExt::frame(source)
        .await
        .transpose()
        .map_err(io::Error::other)
}

enum Buffered {
    Full(Vec<u8>, Option<HeaderMap>),
    Stream(Vec<u8>),
}

async fn buffer(source: &mut Source, limit: Option<Duration>, what: &str) -> io::Result<Buffered> {
    let (mut data, mut trailers) = (Vec::new(), None);
    while let Some(frame) = within(limit, what, next_frame(source)).await? {
        match frame.into_data() {
            Ok(d) => data.extend_from_slice(&d),
            Err(f) => trailers = f.into_trailers().ok(),
        }
        if data.len() > MAX_BUFFER {
            return Ok(Buffered::Stream(data));
        }
    }
    Ok(Buffered::Full(data, trailers))
}

/// Feed the rest of a request body to the server, recording it.
async fn send_frames(
    prefix: Vec<u8>,
    mut source: Source,
    sink: Sink,
    tx: mpsc::Sender<io::Result<Frame<Bytes>>>,
    limit: Option<Duration>,
    upload: Arc<Upload>,
) {
    // However this ends, the wait for the response is timed from here.
    struct Over(Arc<Upload>);
    impl Drop for Over {
        fn drop(&mut self) {
            self.0.end();
        }
    }
    let _over = Over(upload.clone());
    if !prefix.is_empty() {
        sink.lock().unwrap().push(&prefix);
        if tx.send(Ok(Frame::data(Bytes::from(prefix)))).await.is_err() {
            return;
        }
    }
    loop {
        let frame = tokio::select! {
            f = within(limit, "reading the request body", next_frame(&mut source)) => f,
            () = tx.closed() => return,
        };
        upload.touch();
        let Some(frame) = frame.transpose() else {
            return;
        };
        if let Ok(f) = &frame
            && let Some(d) = f.data_ref()
        {
            sink.lock().unwrap().push(d);
        }
        let failed = frame.is_err();
        if tx.send(frame).await.is_err() || failed {
            return;
        }
    }
}

enum RequestBody {
    Full(Vec<u8>, Option<HeaderMap>),
    Stream(Vec<u8>, Source),
}

async fn handle(conn: Arc<Conn>, req: Request<Incoming>) -> Response<ProxyBody> {
    let stream = Stream::new(&conn);
    let limits = Limits::of(&conn.app);
    let (parts, incoming) = req.into_parts();
    let t = &conn.tunnel;
    let h = request_head(&parts, t);
    let mut ex = Exchange::new(conn.app.clone(), "proxy", "https", &t.host, t.port, &h);
    let ended = incoming.is_end_stream();
    let mut source = incoming;
    let body = if ended {
        Buffered::Full(Vec::new(), None)
    } else if ex.wants_request_body() {
        match buffer(&mut source, limits.body, "reading the request body").await {
            Ok(b) => b,
            Err(e) => {
                ex.fail(format!("reading the request body: {e}"));
                let status = if timed_out(&e) {
                    StatusCode::REQUEST_TIMEOUT
                } else {
                    StatusCode::BAD_REQUEST
                };
                return error(status, &format!("could not read the request body: {e}"));
            }
        }
    } else {
        Buffered::Stream(Vec::new())
    };
    let (held, trailers, prefix) = match body {
        Buffered::Full(d, t) => (Some(d), t, Vec::new()),
        Buffered::Stream(p) => (None, None, p),
    };
    let Ok((h, held)) = ex.request(h, held).await else {
        ex.fail("dropped by user");
        return error(StatusCode::BAD_GATEWAY, "request dropped");
    };
    let body = match held {
        Some(d) => RequestBody::Full(d, trailers),
        None => RequestBody::Stream(prefix, source),
    };
    forward(&conn, ex, h, body, limits, stream).await
}

/// Record why the exchange failed and tell the client.
fn bad_gateway(mut ex: Exchange, message: String) -> Response<ProxyBody> {
    let response = error(StatusCode::BAD_GATEWAY, &message);
    ex.fail(message);
    response
}

/// The same for a server that was waited for in vain: 504, as over HTTP/1.
fn gateway_timeout(mut ex: Exchange, e: &io::Error) -> Response<ProxyBody> {
    let response = error(StatusCode::GATEWAY_TIMEOUT, &e.to_string());
    ex.fail(e.to_string());
    response
}

async fn forward(
    conn: &Conn,
    mut ex: Exchange,
    h: Vec<u8>,
    body: RequestBody,
    limits: Limits,
    stream: Stream,
) -> Response<ProxyBody> {
    let mut sender = match conn.server().await {
        Ok(s) => s,
        Err(e) if timed_out(&e) => return gateway_timeout(ex, &e),
        Err(e) => return bad_gateway(ex, e.to_string()),
    };
    let (tls, remote) = conn.info.lock().unwrap().clone();
    ex.upstream(tls, remote);
    let upload = Upload::new(matches!(body, RequestBody::Full(..)));
    let body = match body {
        RequestBody::Full(data, trailers) => full(data, trailers),
        RequestBody::Stream(prefix, source) => {
            let (tx, rx) = mpsc::channel(4);
            let sink = ex.request_sink();
            let frames = send_frames(prefix, source, sink, tx, limits.body, upload.clone());
            tokio::spawn(frames);
            Channel(rx).boxed_unsync()
        }
    };
    let req = match h2_request(&h, &conn.tunnel, body) {
        Ok(r) => r,
        Err(e) => return bad_gateway(ex, format!("cannot be sent over HTTP/2: {e}")),
    };
    let sent = async {
        sender.ready().await?;
        sender.send_request(req).await
    };
    // Giving up drops the request, which resets its stream at the server.
    let answered = async {
        tokio::pin!(sent);
        loop {
            let left = match limits.response {
                None => Duration::from_secs(3600),
                Some(limit) => match upload.left(limit) {
                    Some(left) => left,
                    None => {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            format!(
                                "timed out waiting for the response head (limit {} s)",
                                limit.as_secs()
                            ),
                        ));
                    }
                },
            };
            tokio::select! {
                biased;
                r = &mut sent => return Ok(r),
                () = tokio::time::sleep(left) => {}
            }
        }
    };
    let (parts, mut source) = match answered.await {
        Ok(Ok(r)) => r.into_parts(),
        Ok(Err(e)) => return bad_gateway(ex, format!("upstream: {e}")),
        Err(e) => return gateway_timeout(ex, &e),
    };
    let h = response_head(&parts);
    let method = ex.flow.method.as_str();
    let bodiless = source.is_end_stream()
        || method.eq_ignore_ascii_case("HEAD")
        || matches!(parts.status.as_u16(), 204 | 304);

    let buffered = if bodiless {
        Some(Buffered::Full(Vec::new(), None))
    } else if ex.wants_response_body(&h) {
        match buffer(&mut source, limits.body, FROM_SERVER).await {
            Ok(b) => Some(b),
            Err(e) if timed_out(&e) => return gateway_timeout(ex, &e),
            Err(e) => return bad_gateway(ex, e.to_string()),
        }
    } else {
        None
    };
    let (held, trailers, prefix) = match buffered {
        Some(Buffered::Full(d, t)) => (Some(d), t, Vec::new()),
        Some(Buffered::Stream(p)) => (None, None, p),
        None => (None, None, Vec::new()),
    };
    let Ok((h, held)) = ex.response_message(h, held).await else {
        ex.fail("response dropped by user");
        return error(StatusCode::BAD_GATEWAY, "response dropped");
    };
    if let Some(data) = held {
        ex.finish();
        return h2_response(&h, full(data, trailers));
    }
    let (tx, rx) = mpsc::channel(4);
    let idle = limits.body;
    tokio::spawn(async move {
        let _stream = stream;
        if !prefix.is_empty() {
            ex.response_data(&prefix);
            if tx.send(Ok(Frame::data(Bytes::from(prefix)))).await.is_err() {
                return ex.fail("client closed the stream");
            }
        }
        loop {
            let frame = tokio::select! {
                f = within(idle, FROM_SERVER, next_frame(&mut source)) => f,
                () = tx.closed() => return ex.fail("client closed the stream"),
            };
            match frame {
                Ok(Some(f)) => {
                    if let Some(d) = f.data_ref() {
                        ex.response_data(d);
                    }
                    // A client that has stopped reading holds this send up.
                    let passed = async { tx.send(Ok(f)).await.map_err(io::Error::other) };
                    match within(idle, "writing to the client", passed).await {
                        Ok(()) => {}
                        Err(e) if timed_out(&e) => return ex.fail(format!("client: {e}")),
                        Err(_) => return ex.fail("client closed the stream"),
                    }
                }
                Ok(None) => return ex.finish(),
                Err(e) => {
                    ex.fail(e.to_string());
                    let _ = tx.send(Err(e)).await;
                    return;
                }
            }
        }
    });
    h2_response(&h, Channel(rx).boxed_unsync())
}
