use crate::http1::{read_response, Accumulator};
use crate::message::{head_end_from, parse_head, update_content_length};
use crate::pool::{response_keeps_alive, reusable_request, Conn, Http1, Link, Pool, Stream};
use crate::types::{ErrorKind, Exchange, Fail, Scheme, SendError, SendOptions, Target};
use crate::{http2, tls};
use bytes::Bytes;
use rustls::pki_types::ServerName;
use std::os::fd::AsFd;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

fn ms(since: Instant) -> u64 {
    since.elapsed().as_millis() as u64
}

pub(crate) fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Sends one request on a fresh connection and reads one response.
/// [`SendOptions::reuse_connections`] has no effect here.
///
/// **HTTP/1.1** (default): the bytes are written exactly as given; nothing is validated, so
/// malformed and ambiguous requests go out untouched. The only edit, reflected in
/// [`Exchange::request`], is `Content-Length` when `update_content_length` is set.
/// The request method (first word) decides HEAD handling.
///
/// Both ways, an upload that is cut short (an early response and then 1 s without finishing, a
/// timeout, an error) shortens [`Exchange::request`] to what was really sent.
///
/// The connection goes to `target` and nowhere else: through an upstream proxy it is always a
/// `CONNECT` tunnel, and a target host that is not a plain name or address is refused.
///
/// **HTTP/2** (`http2: true`) is a translation, not a byte copy. Limits: header names are
/// lowercased; `Host` becomes `:authority`; connection-specific headers (`Connection` and the
/// headers it names, `Keep-Alive`, `Proxy-Connection`, `Transfer-Encoding`, `Upgrade`, `TE`
/// other than `trailers`) are dropped; repeated headers are grouped by name; pseudo-header
/// order is fixed by the `h2` library; lines without a colon are dropped; methods, names,
/// values or paths that are not legal in HTTP are refused with [`ErrorKind::Invalid`]; a
/// chunked body is sent as its literal bytes; `CONNECT` is refused; a `Host` or request target
/// that would go out rewritten (a `/` in `Host`, a `#` in the path) is refused with
/// [`ErrorKind::Invalid`]. HTTP/2 downgrade smuggling payloads (CR/LF in values, forbidden
/// headers) therefore cannot be produced here.
pub async fn send(
    target: &Target,
    raw_request: &[u8],
    options: &SendOptions,
) -> Result<Exchange, SendError> {
    send_with(target, raw_request, options, None).await
}

/// [`send`], over a kept connection from `pool` where one is fit for this request.
pub(crate) async fn send_with(
    target: &Target,
    raw_request: &[u8],
    options: &SendOptions,
    pool: Option<&Pool>,
) -> Result<Exchange, SendError> {
    let start = Instant::now();
    let mut ex = Exchange::default();
    ex.timings.started_ms = unix_ms();
    let mut acc = Accumulator::new(options.max_body);

    // `timeout` copes with durations too large to add to the clock.
    let result = match tokio::time::timeout(
        options.total_timeout,
        run(target, raw_request, options, pool, start, &mut ex, &mut acc),
    )
    .await
    {
        Ok(r) => r,
        Err(_) => Err(Fail::new(
            ErrorKind::Timeout,
            format!(
                "total timeout of {} ms exceeded",
                options.total_timeout.as_millis()
            ),
        )),
    };

    ex.timings.first_byte_ms = acc
        .first_byte
        .map(|t| t.duration_since(start).as_millis() as u64);
    // Once the cap is hit the kept data is complete; trouble while draining is not a failure.
    let drained_only = acc.truncated && acc.status.is_some();
    acc.move_into(&mut ex);
    ex.timings.total_ms = ms(start);
    match result {
        Err(f) if !drained_only => Err(SendError {
            kind: f.kind,
            message: f.message,
            partial: Box::new(ex),
        }),
        _ => Ok(ex),
    }
}

async fn run(
    target: &Target,
    raw: &[u8],
    options: &SendOptions,
    pool: Option<&Pool>,
    start: Instant,
    ex: &mut Exchange,
    acc: &mut Accumulator,
) -> Result<(), Fail> {
    target.check_host()?;
    let request = Bytes::from(if options.update_content_length {
        update_content_length(raw)
    } else {
        raw.to_vec()
    });
    let proxy = options
        .upstream_proxy
        .as_deref()
        .map(parse_proxy)
        .transpose()?;
    let prepare = || {
        options
            .http2
            .then(|| http2::prepare(&request, target))
            .transpose()
    };
    let mut prepared = prepare()?;
    // An ambiguous request neither takes a kept connection nor leaves one behind.
    let pool = pool.filter(|_| reusable_request(&request, options.http2));

    if let Some(pool) = pool {
        if let Some(mut conn) = pool.take().await {
            ex.reused = true;
            ex.tls = conn.tls.clone();
            ex.remote_addr = conn.remote_addr.clone();
            match transact(&mut conn.link, prepared.take(), &request, ex, acc).await {
                Ok(keep) => {
                    if keep {
                        pool.put(conn).await;
                    }
                    return Ok(());
                }
                // Dead before a single byte of a response: once more, on a new connection.
                Err(broken)
                    if broken.dead
                        && acc.first_byte.is_none()
                        && acc.status.is_none()
                        && acc.buf.is_empty() =>
                {
                    *acc = Accumulator::new(options.max_body);
                    ex.request = Bytes::new();
                    ex.tls = None;
                    ex.remote_addr = None;
                    ex.reused = false;
                    ex.retried = true;
                    prepared = prepare()?;
                }
                Err(broken) => return Err(broken.fail),
            }
        }
    }

    let limit = options.connect_timeout;
    let (stream, probe) = tokio::time::timeout(
        limit,
        connect(target, options, proxy.as_ref(), pool.is_some(), start, ex),
    )
    .await
    .map_err(|_| {
        Fail::new(
            ErrorKind::Timeout,
            format!("connect timeout of {} ms exceeded", limit.as_millis()),
        )
    })??;

    let link = match prepared {
        Some(_) => Link::Http2(http2::handshake(stream).await?),
        None => Link::Http1(Http1 { stream, probe }),
    };
    let mut conn = Conn {
        link,
        tls: ex.tls.clone(),
        remote_addr: ex.remote_addr.clone(),
    };
    let keep = transact(&mut conn.link, prepared, &request, ex, acc)
        .await
        .map_err(|broken| broken.fail)?;
    if let Some(pool) = pool.filter(|_| keep) {
        pool.put(conn).await;
    }
    Ok(())
}

/// A failed exchange on an open connection.
struct Broken {
    fail: Fail,
    /// The connection itself failed, as a kept one that the server closed would.
    dead: bool,
}

/// One request and response on an open connection. `Ok(true)` if it may carry another.
/// `prepared` is the HTTP/2 form of the request, there exactly for an HTTP/2 connection.
async fn transact(
    link: &mut Link,
    prepared: Option<http2::Prepared>,
    request: &Bytes,
    ex: &mut Exchange,
    acc: &mut Accumulator,
) -> Result<bool, Broken> {
    match (link, prepared) {
        (Link::Http2(conn), Some(prepared)) => {
            ex.request = prepared.rendered.clone();
            match http2::exchange(conn, prepared, acc, &mut ex.request).await {
                Ok(complete) => Ok(complete && !acc.truncated),
                Err((fail, dead)) => Err(Broken { fail, dead }),
            }
        }
        (Link::Http1(conn), None) => {
            ex.request = request.clone();
            let uploaded = exchange_http1(&mut conn.stream, request.clone(), acc, &mut ex.request)
                .await
                .map_err(|fail| Broken {
                    dead: fail.kind == ErrorKind::Reset,
                    fail,
                })?;
            Ok(uploaded
                && conn.probe.is_some()
                && acc.delimited
                && !acc.truncated
                && acc.buf.is_empty()
                && acc.interim.is_empty()
                && acc
                    .status
                    .is_some_and(|status| response_keeps_alive(&acc.head, status)))
        }
        _ => Err(Broken {
            fail: Fail::new(ErrorKind::Invalid, "kept connection of the other protocol"),
            dead: false,
        }),
    }
}

/// Cuts the reported request down to what was written, however the exchange ends (including being
/// dropped by the total timeout).
struct Written<'a> {
    request: &'a mut Bytes,
    len: usize,
}

impl Drop for Written<'_> {
    fn drop(&mut self) {
        self.request.truncate(self.len);
    }
}

/// Most request bytes handed to the connection before they are flushed and counted.
const WRITE_SIZE: usize = 16 * 1024;

/// Writes and reads at the same time, so an early response to a large request is not lost.
/// `shown` holds the whole request, and is cut if not all of it gets written.
/// `Ok(true)` if all of it was written before the response was complete.
async fn exchange_http1(
    stream: &mut Box<dyn Stream>,
    request: Bytes,
    acc: &mut Accumulator,
    shown: &mut Bytes,
) -> Result<bool, Fail> {
    let mut written = Written {
        request: shown,
        len: 0,
    };
    let method = request
        .split(|&b| b == b' ')
        .next()
        .unwrap_or_default()
        .to_vec();
    let (mut reader, mut writer) = tokio::io::split(stream);
    let write = async {
        while written.len < request.len() {
            // A TLS record at a time: given more, TLS takes megabytes and the flush that counts
            // them may never end.
            let end = request.len().min(written.len + WRITE_SIZE);
            let n = writer.write(&request[written.len..end]).await?;
            if n == 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::WriteZero));
            }
            // TLS buffers what it accepts; it counts once it has left.
            writer.flush().await?;
            written.len += n;
        }
        Ok(())
    };
    let read = read_response(&mut reader, acc, &method);
    tokio::pin!(write, read);
    let mut write_result = None;
    let result = loop {
        tokio::select! {
            biased;
            w = &mut write, if write_result.is_none() => write_result = Some(w),
            r = &mut read => break r,
        }
    };
    match write_result {
        // The response arrived first: still try to get every byte out.
        None if result.is_ok() => {
            let _ = tokio::time::timeout(Duration::from_secs(1), write).await;
            result.map(|()| false)
        }
        Some(Ok(())) => result.map(|()| true),
        Some(Err(e)) => result.map(|()| false).map_err(|f| {
            Fail::new(
                f.kind,
                format!("{} (writing the request failed: {e})", f.message),
            )
        }),
        None => result.map(|()| false),
    }
}

struct Proxy {
    host: String,
    port: u16,
}

fn parse_proxy(text: &str) -> Result<Proxy, Fail> {
    let bad = || {
        Fail::new(
            ErrorKind::Invalid,
            "upstream proxy must be http://host:port (no credentials)",
        )
    };
    let rest = text.strip_prefix("http://").unwrap_or(text);
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.contains(['/', '@']) {
        return Err(bad());
    }
    let (host, port) = rest.rsplit_once(':').ok_or_else(bad)?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let port = port.parse().map_err(|_| bad())?;
    if host.is_empty() {
        return Err(bad());
    }
    Ok(Proxy {
        host: host.to_string(),
        port,
    })
}

async fn connect(
    target: &Target,
    options: &SendOptions,
    proxy: Option<&Proxy>,
    keep: bool,
    start: Instant,
    ex: &mut Exchange,
) -> Result<(Box<dyn Stream>, Option<std::net::TcpStream>), Fail> {
    let (host, port) = match proxy {
        Some(p) => (p.host.as_str(), p.port),
        None => (target.bare_host(), target.port),
    };
    let pinned = match proxy {
        Some(_) => &options.proxy_connect_to,
        None => &options.connect_to,
    };
    if let Some(addr) = pinned.iter().find(|a| a.port() != port) {
        return Err(Fail::new(
            ErrorKind::Invalid,
            format!("the address to connect to, {addr}, does not have port {port}"),
        ));
    }
    let addrs: Vec<_> = if pinned.is_empty() {
        tokio::net::lookup_host((host, port))
            .await
            .map_err(|e| Fail::new(ErrorKind::Dns, format!("cannot resolve {host}: {e}")))?
            .collect()
    } else {
        pinned.clone()
    };
    let mut last = Fail::new(ErrorKind::Dns, format!("no addresses for {host}"));
    let mut tcp = None;
    for addr in addrs {
        match TcpStream::connect(addr).await {
            Ok(s) => {
                ex.remote_addr = Some(addr.to_string());
                tcp = Some(s);
                break;
            }
            Err(e) => last = Fail::new(ErrorKind::Connect, format!("connect to {addr}: {e}")),
        }
    }
    let Some(mut tcp) = tcp else { return Err(last) };
    let _ = tcp.set_nodelay(true);
    if proxy.is_some() {
        open_tunnel(&mut tcp, target).await?;
    }
    ex.timings.connect_ms = Some(ms(start));
    let probe = if keep {
        let handle = tcp.as_fd().try_clone_to_owned();
        handle.ok().map(std::net::TcpStream::from)
    } else {
        None
    };

    if target.scheme == Scheme::Http {
        return Ok((Box::new(tcp), probe));
    }
    let began = Instant::now();
    let alpn: &[u8] = if options.http2 { b"h2" } else { b"http/1.1" };
    let (config, failed) = tls::client_config(&options.trust, options.verify_tls, alpn)
        .map_err(|e| Fail::new(ErrorKind::Tls, e.to_string()))?;
    let name = ServerName::try_from(target.bare_host().to_string())
        .map_err(|_| Fail::new(ErrorKind::Tls, "host is not a valid TLS server name"))?;
    let stream = TlsConnector::from(config)
        .connect(name, tcp)
        .await
        .map_err(|e| Fail::new(ErrorKind::Tls, format!("TLS handshake: {e}")))?;
    ex.timings.tls_ms = Some(ms(began));
    let conn = stream.get_ref().1;
    ex.tls = Some(tls::info(conn, !failed.load(Ordering::Relaxed)));
    if options.http2 && conn.alpn_protocol() != Some(b"h2") {
        return Err(Fail::new(ErrorKind::Tls, "server did not negotiate h2"));
    }
    Ok((Box::new(stream), probe))
}

/// Asks the proxy for a tunnel to the target. Bytes after the reply belong to the tunnel (an h2
/// server speaks first), so nothing past its blank line is read.
async fn open_tunnel(tcp: &mut TcpStream, target: &Target) -> Result<(), Fail> {
    let authority = target.authority();
    let request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n");
    let fail = |m: String| Fail::new(ErrorKind::Connect, m);
    let io = |e: std::io::Error| fail(format!("proxy CONNECT: {e}"));
    tcp.write_all(request.as_bytes()).await.map_err(io)?;
    let mut reply = Vec::new();
    while head_end_from(&reply, reply.len().saturating_sub(1)).is_none() {
        if reply.len() >= 64 * 1024 {
            return Err(fail("the proxy's reply to CONNECT is too long".into()));
        }
        // One byte at a time: the reply is short and this happens once per connection.
        let mut byte = [0u8];
        if tcp.read(&mut byte).await.map_err(io)? == 0 {
            return Err(fail("proxy closed during CONNECT".into()));
        }
        reply.push(byte[0]);
    }
    let line = parse_head(&reply).start_line;
    let code = line.split(|&b| b == b' ').nth(1).unwrap_or_default();
    if !(line.starts_with(b"HTTP/") && code.len() == 3 && code[0] == b'2') {
        let hint = if target.port == 443 {
            ""
        } else {
            " (some proxies allow CONNECT to port 443 only)"
        };
        return Err(fail(format!(
            "proxy refused CONNECT to {authority}: {}{hint}",
            String::from_utf8_lossy(line)
        )));
    }
    Ok(())
}
