use crate::http1::{read_response, Accumulator};
use crate::message::{head_end_from, parse_head, update_content_length};
use crate::types::{ErrorKind, Exchange, Fail, Scheme, SendError, SendOptions, Target};
use crate::{http2, tls};
use bytes::Bytes;
use rustls::pki_types::ServerName;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

fn ms(since: Instant) -> u64 {
    since.elapsed().as_millis() as u64
}

/// Sends one request on a fresh connection and reads one response.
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
    let start = Instant::now();
    let mut ex = Exchange::default();
    let mut acc = Accumulator::new(options.max_body);

    // `timeout` copes with durations too large to add to the clock.
    let result = match tokio::time::timeout(
        options.total_timeout,
        run(target, raw_request, options, start, &mut ex, &mut acc),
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
    start: Instant,
    ex: &mut Exchange,
    acc: &mut Accumulator,
) -> Result<(), Fail> {
    target.check_host()?;
    let request = if options.update_content_length {
        update_content_length(raw)
    } else {
        raw.to_vec()
    };
    let proxy = options
        .upstream_proxy
        .as_deref()
        .map(parse_proxy)
        .transpose()?;
    let prepared = if options.http2 {
        Some(http2::prepare(&request, target)?)
    } else {
        None
    };

    let limit = options.connect_timeout;
    let stream: Box<dyn Stream> =
        tokio::time::timeout(limit, connect(target, options, proxy.as_ref(), start, ex))
            .await
            .map_err(|_| {
                Fail::new(
                    ErrorKind::Timeout,
                    format!("connect timeout of {} ms exceeded", limit.as_millis()),
                )
            })??;

    match prepared {
        Some(prepared) => {
            ex.request = prepared.rendered.clone();
            http2::exchange(stream, prepared, acc, &mut ex.request).await
        }
        None => {
            let request = Bytes::from(request);
            ex.request = request.clone();
            exchange_http1(stream, request, acc, &mut ex.request).await
        }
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

/// Writes and reads at the same time, so an early response to a large request is not lost.
/// `shown` holds the whole request, and is cut if not all of it gets written.
async fn exchange_http1(
    stream: Box<dyn Stream>,
    request: Bytes,
    acc: &mut Accumulator,
    shown: &mut Bytes,
) -> Result<(), Fail> {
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
            let n = writer.write(&request[written.len..]).await?;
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
            result
        }
        Some(Err(e)) => result.map_err(|f| {
            Fail::new(
                f.kind,
                format!("{} (writing the request failed: {e})", f.message),
            )
        }),
        _ => result,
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
    start: Instant,
    ex: &mut Exchange,
) -> Result<Box<dyn Stream>, Fail> {
    let (host, port) = match proxy {
        Some(p) => (p.host.as_str(), p.port),
        None => (target.bare_host(), target.port),
    };
    let addrs: Vec<_> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| Fail::new(ErrorKind::Dns, format!("cannot resolve {host}: {e}")))?
        .collect();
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

    if target.scheme == Scheme::Http {
        return Ok(Box::new(tcp));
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
    Ok(Box::new(stream))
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
