//! HTTP/2 path.

use crate::http1::Accumulator;
use crate::message::{parse_head, split_message};
use crate::types::{ErrorKind, Fail, Target};
use bytes::Bytes;
use http::{HeaderName, HeaderValue, Method, Request, Uri};
use std::time::Instant;
use tokio::io::{AsyncRead, AsyncWrite};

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
    let uri: Uri = format!("{}://{authority}{}", target.scheme.as_str(), path)
        .parse()
        .map_err(|e| invalid(format!("bad URI: {e}")))?;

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
        request.headers_mut().append(name, value);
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

fn write_headers(out: &mut Vec<u8>, headers: &http::HeaderMap) {
    for (name, value) in headers {
        out.extend_from_slice(name.as_str().as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(value.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
}

fn h2_error(e: h2::Error) -> Fail {
    let kind = if e.is_io() || e.is_reset() || e.is_go_away() {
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

pub(crate) async fn exchange<S>(
    stream: S,
    prepared: Prepared,
    acc: &mut Accumulator,
) -> Result<(), Fail>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (client, connection) = h2::client::handshake(stream).await.map_err(h2_error)?;
    let _driver = AbortOnDrop(tokio::spawn(async move {
        let _ = connection.await;
    }));
    let mut client = client.ready().await.map_err(h2_error)?;
    let end = prepared.body.is_empty();
    let (response, mut send_stream) = client
        .send_request(prepared.request, end)
        .map_err(h2_error)?;
    if !end {
        // A server may answer and reset before taking the whole body; the response still counts.
        let _ = send_stream.send_data(prepared.body, true);
    }
    let response = response.await.map_err(h2_error)?;
    acc.first_byte = Some(Instant::now());
    let (parts, mut body) = response.into_parts();
    acc.status = Some(parts.status.as_u16());
    let mut head = format!("HTTP/2 {}\r\n", parts.status.as_u16()).into_bytes();
    write_headers(&mut head, &parts.headers);
    head.extend_from_slice(b"\r\n");
    acc.head.extend_from_slice(&head);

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
        acc.trailers.extend_from_slice(&out);
    }
    Ok(())
}
