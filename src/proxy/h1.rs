//! HTTP/1 from the client, forwarded byte-faithfully to an HTTP/1 server.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, ReadHalf, WriteHalf};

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

struct Request {
    scheme: String,
    host: String,
    port: u16,
    head: Vec<u8>,
    framing: Framing,
    keep_alive: bool,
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
    loop {
        let raw = match body::read_head(&mut cr).await {
            Ok(Some(h)) => h,
            _ => break,
        };
        let Some((method, target, version)) = head::request_line(&raw) else {
            reply(&mut cw, "400 Bad Request", "malformed request line", true).await?;
            break;
        };
        let target_info = match &tunnel {
            Some(t) => Some((
                t.scheme.to_string(),
                t.host.clone(),
                t.port,
                origin_form(target),
            )),
            None if method.eq_ignore_ascii_case("CONNECT") => {
                let authority = target.to_string();
                return Ok(Next::Connect(authority, cr, cw));
            }
            None => parse_absolute(target),
        };
        let Some((scheme, host, port, path)) = target_info else {
            reply(
                &mut cw,
                "400 Bad Request",
                "this is the Hermes proxy port: configure it as an HTTP proxy, the UI is on the app port",
                true,
            )
            .await?;
            break;
        };
        let framing = match body::request_framing(&raw) {
            Ok(f) => f,
            Err(e) => {
                reply(&mut cw, "400 Bad Request", &e.to_string(), true).await?;
                break;
            }
        };
        let proxy_close = head::has_token(&raw, "proxy-connection", "close");
        let keep_alive = if version == "HTTP/1.0" {
            head::has_token(&raw, "connection", "keep-alive")
                || head::has_token(&raw, "proxy-connection", "keep-alive")
        } else {
            !head::has_token(&raw, "connection", "close") && !proxy_close
        };
        if framing != Framing::Empty && head::has_token(&raw, "expect", "100-continue") {
            cw.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await?;
            cw.flush().await?;
        }
        let wire = head::remove(
            &head::with_request_line(&raw, &path, None),
            &["proxy-connection", "proxy-authorization"],
        );
        let request = Request {
            scheme,
            host,
            port,
            head: wire,
            framing,
            keep_alive,
        };
        let sni = tunnel.as_ref().and_then(|t| t.sni.as_deref());
        if !exchange(&app, &mut cr, &mut cw, &mut slot, request, sni).await? {
            break;
        }
    }
    let _ = cw.shutdown().await;
    Ok(Next::Close)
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

/// A response made by Hermes itself.
pub async fn reply(
    w: &mut ClientWriter,
    status: &str,
    message: &str,
    close: bool,
) -> io::Result<()> {
    let body = format!("Hermes: {message}\n");
    let close = if close { "Connection: close\r\n" } else { "" };
    w.write_all(
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n{close}X-Hermes-Error: 1\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    )
    .await?;
    w.flush().await
}

enum Body {
    /// The whole body, with any chunked trailers.
    Full(Vec<u8>, Vec<u8>),
    /// Still on the wire, possibly after a prefix that outgrew the buffer.
    Stream(Vec<u8>),
}

/// Read the body into memory; give up (keeping what was read) past `MAX_BUFFER`.
async fn buffer<R: tokio::io::AsyncBufRead + Unpin>(
    r: &mut R,
    reader: &mut BodyReader,
) -> io::Result<Body> {
    let (mut data, mut trailers) = (Vec::new(), Vec::new());
    while let Some(piece) = reader.next(r).await? {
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

/// Resolves when the client closes its side. Pipelined data keeps it pending.
async fn client_gone(cr: &mut ClientReader) {
    match cr.fill_buf().await {
        Ok(buf) if !buf.is_empty() => std::future::pending().await,
        _ => {}
    }
}

enum DownError {
    /// The server sent nothing at all.
    NoResponse(io::Error),
    Upstream(io::Error),
    Client(io::Error),
}

enum Done {
    Response {
        keep_client: bool,
        keep_upstream: bool,
    },
    Upgrade(Vec<u8>),
    Dropped,
}

async fn upload(
    cr: &mut ClientReader,
    w: &mut WriteHalf<Io>,
    h: &[u8],
    body: &Body,
    reader: &mut BodyReader,
    sink: &Sink,
    sent: &AtomicBool,
) -> io::Result<()> {
    let chunked = head::has_token(h, "transfer-encoding", "chunked");
    match body {
        Body::Full(data, trailers) => {
            w.write_all(h).await?;
            body::write_data(w, data, chunked).await?;
            body::write_end(w, trailers, chunked).await?;
        }
        Body::Stream(prefix) => {
            w.write_all(h).await?;
            sink.lock().unwrap().push(prefix);
            body::write_data(w, prefix, chunked).await?;
            let mut trailers = Vec::new();
            // Errors from the client side are marked, so they end the exchange.
            let gone = |e| io::Error::new(io::ErrorKind::ConnectionAborted, e);
            while let Some(piece) = reader.next(cr).await.map_err(gone)? {
                match piece {
                    Piece::Data(d) => {
                        sink.lock().unwrap().push(&d);
                        body::write_data(w, &d, chunked).await?;
                    }
                    Piece::Trailers(t) => trailers = t,
                }
            }
            body::write_end(w, &trailers, chunked).await?;
        }
    }
    sent.store(true, Ordering::Release);
    Ok(())
}

async fn download(
    up: &mut BufReader<ReadHalf<Io>>,
    cw: &mut ClientWriter,
    ex: &mut Exchange,
    method: &str,
) -> Result<Done, DownError> {
    use DownError::{Client, Upstream as Up};
    let mut first = true;
    let (h, status) = loop {
        let h = match body::read_head(up).await {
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
            return Ok(Done::Upgrade(h));
        }
        if status >= 200 {
            break (h, status);
        }
        // The client was already told to continue; other interim responses pass on.
        if status != 100 {
            cw.write_all(&h).await.map_err(Client)?;
            cw.flush().await.map_err(Client)?;
        }
    };
    let framing = body::response_framing(method, status, &h).map_err(Up)?;
    let mut reader = BodyReader::new(framing);
    let keep_upstream = framing != Framing::UntilClose
        && !head::has_token(&h, "connection", "close")
        && (!h.starts_with(b"HTTP/1.0") || head::has_token(&h, "connection", "keep-alive"));

    let buffered = if framing != Framing::Empty && ex.wants_response_body(&h) {
        Some(buffer(up, &mut reader).await.map_err(Up)?)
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
    let chunked = head::has_token(&h, "transfer-encoding", "chunked");
    cw.write_all(&h).await.map_err(Client)?;
    if framing == Framing::Empty {
        // HEAD and 304 heads may describe a body that is not there.
        if let Some(b) = held.filter(|b| !b.is_empty()) {
            body::write_data(cw, &b, chunked).await.map_err(Client)?;
        }
        cw.flush().await.map_err(Client)?;
    } else if let Some(data) = held {
        body::write_data(cw, &data, chunked).await.map_err(Client)?;
        body::write_end(cw, &trailers, chunked)
            .await
            .map_err(Client)?;
    } else {
        cw.flush().await.map_err(Client)?;
        ex.response_data(&prefix);
        body::write_data(cw, &prefix, chunked)
            .await
            .map_err(Client)?;
        let mut trailers = Vec::new();
        while let Some(piece) = reader.next(up).await.map_err(Up)? {
            match piece {
                Piece::Data(d) => {
                    ex.response_data(&d);
                    body::write_data(cw, &d, chunked).await.map_err(Client)?;
                }
                Piece::Trailers(t) => trailers = t,
            }
        }
        body::write_end(cw, &trailers, chunked)
            .await
            .map_err(Client)?;
    }
    // Judged on the head as sent: an edit may have given the response a length.
    let self_delimited =
        framing == Framing::Empty || chunked || head::value(&h, "content-length").is_some();
    let keep_client = self_delimited && !head::has_token(&h, "connection", "close");
    Ok(Done::Response {
        keep_client,
        keep_upstream,
    })
}

/// One request and response. Returns whether the client connection can carry another.
async fn exchange(
    app: &Arc<App>,
    cr: &mut ClientReader,
    cw: &mut ClientWriter,
    slot: &mut Option<Upstream>,
    request: Request,
    sni: Option<&str>,
) -> io::Result<bool> {
    let Request {
        scheme,
        host,
        port,
        head: h,
        framing,
        keep_alive,
    } = request;
    let mut ex = Exchange::new(app.clone(), "proxy", &scheme, &host, port, &h);
    let mut reader = BodyReader::new(framing);
    let body = if framing == Framing::Empty {
        Body::Full(Vec::new(), Vec::new())
    } else if ex.wants_request_body() {
        match buffer(cr, &mut reader).await {
            Ok(b) => b,
            Err(e) => {
                ex.fail(format!("reading the request body: {e}"));
                return Ok(false);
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
        () = client_gone(cr), if consumed => {
            ex.fail("client closed the connection while the request was held");
            return Ok(false);
        }
    };
    let Ok((h, held)) = outcome else {
        reply(cw, "502 Bad Gateway", "request dropped", !keep_alive).await?;
        ex.fail("dropped by user");
        return Ok(keep_alive);
    };
    let body = match held {
        Some(data) => Body::Full(data, trailers),
        None => Body::Stream(prefix),
    };
    let method = ex.flow.method.clone();
    let websocket = head::has_token(&h, "upgrade", "websocket");
    let mut retried = false;

    loop {
        let reusable = slot
            .take()
            .filter(|u| u.scheme == scheme && u.host == host && u.port == port);
        let mut up = match reusable {
            Some(u) => u,
            None => match Upstream::connect(app, &scheme, &host, port, sni).await {
                Ok(u) => u,
                Err(e) => {
                    let keep = keep_alive && consumed;
                    reply(cw, "502 Bad Gateway", &e.to_string(), !keep).await?;
                    ex.fail(e.to_string());
                    return Ok(keep);
                }
            },
        };
        ex.upstream(up.tls.clone(), up.remote.clone());
        let wire = if up.absolute_form {
            let target = head::request_line(&h).map_or("/", |l| l.1);
            head::with_request_line(&h, &absolute_url(&scheme, &host, port, target), None)
        } else {
            h.clone()
        };
        let sink = ex.request_sink();
        let sent = AtomicBool::new(false);
        let result = {
            let send = async {
                upload(cr, &mut up.w, &wire, &body, &mut reader, &sink, &sent).await?;
                // Then notice a client that leaves during a long response.
                if !websocket {
                    client_gone(cr).await;
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "client closed the connection",
                    ));
                }
                Ok(())
            };
            let receive = download(&mut up.r, cw, &mut ex, &method);
            tokio::pin!(send, receive);
            let mut sending = true;
            loop {
                tokio::select! {
                    biased;
                    r = &mut receive => break r,
                    r = &mut send, if sending => {
                        sending = false;
                        // A failed write to the server can still be followed by its answer.
                        if let Err(e) = r && e.kind() == io::ErrorKind::ConnectionAborted {
                            break Err(DownError::Client(e));
                        }
                    }
                }
            }
        };
        let sent = sent.load(Ordering::Acquire);
        match result {
            Ok(Done::Response {
                keep_client,
                keep_upstream,
            }) => {
                ex.finish();
                if sent && keep_upstream {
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
            // A pooled connection the server had already closed: try once on a new one.
            Err(DownError::NoResponse(_))
                if up.reused && !retried && matches!(body, Body::Full(..)) =>
            {
                retried = true;
            }
            Err(DownError::NoResponse(e) | DownError::Upstream(e)) => {
                if ex.flow.status.is_none() {
                    reply(cw, "502 Bad Gateway", &e.to_string(), true).await?;
                }
                ex.fail(e.to_string());
                return Ok(false);
            }
            Err(DownError::Client(e)) => {
                ex.fail(format!("client: {e}"));
                return Ok(false);
            }
        }
    }
}
