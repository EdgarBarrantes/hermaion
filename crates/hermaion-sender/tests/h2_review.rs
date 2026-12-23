//! HTTP/2 cases from review: what is shown must be what is sent, hostile servers, early responses.

mod common;

use common::*;
use hermaion_sender::{send, ErrorKind, SendOptions};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

fn h2_options() -> SendOptions {
    SendOptions {
        http2: true,
        ..options()
    }
}

/// Answers every request and reports the `:method`, `:authority` and `:path` it received.
async fn recorder() -> (u16, mpsc::UnboundedReceiver<(String, String, String)>) {
    let (l, port) = listen().await;
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let io = accept(&l).await;
            let tx = tx.clone();
            tokio::spawn(async move {
                let Ok(mut conn) = h2::server::handshake(io).await else {
                    return;
                };
                while let Some(Ok((request, mut respond))) = conn.accept().await {
                    let uri = request.uri();
                    let _ = tx.send((
                        request.method().to_string(),
                        uri.authority().map_or("", |a| a.as_str()).to_string(),
                        uri.path_and_query().map_or("", |p| p.as_str()).to_string(),
                    ));
                    let _ = respond.send_response(http::Response::new(()), true);
                }
            });
        }
    });
    (port, rx)
}

/// `(method, authority, path)` as the rendered request shows them.
fn shown(request: &[u8]) -> (String, String, String) {
    let text = std::str::from_utf8(request).unwrap();
    let mut lines = text.split("\r\n");
    let line = lines.next().unwrap().strip_suffix(" HTTP/2").unwrap();
    let (method, path) = line.split_once(' ').unwrap();
    let host = lines.next().unwrap().strip_prefix("Host: ").unwrap();
    (method.into(), host.into(), path.into())
}

#[tokio::test]
async fn what_is_shown_is_what_is_sent_or_the_request_is_refused() {
    let (port, mut seen) = recorder().await;
    // (request line, Host, whether it can be expressed)
    let rows = [
        ("GET /a#frag", "lab", false),
        ("OPTIONS *", "lab", true),
        ("GET /p", "lab/evil", false),
        ("GET /p", "lab?x=", false),
        ("GET /p", "lab#x", false),
        ("CONNECT /p", "lab", false),
        ("CONNECT lab:443", "lab", false),
        ("GET /p", "", false),
        ("GET http://lab#x/p", "lab", false),
        ("GET /p?", "lab", true),
        ("GET //double/slash?a=%2f&b=%zz", "lab:8080", true),
        ("GET http://other.test/p", "lab", true),
        ("OPTIONS /", "[::1]:8", true),
    ];
    let mut wrong = Vec::new();
    for (line, host, expressible) in rows {
        let raw = format!("{line} HTTP/1.1\r\nHost: {host}\r\n\r\n");
        let problem = match send(&http(port), raw.as_bytes(), &h2_options()).await {
            Ok(ex) => {
                let wire = seen.recv().await.unwrap();
                let shown = shown(&ex.request);
                (!expressible || shown != wire).then(|| format!("shown {shown:?}, wire {wire:?}"))
            }
            Err(e) => {
                (expressible || e.kind != ErrorKind::Invalid || !e.partial.request.is_empty())
                    .then(|| format!("{:?}: {}", e.kind, e.message))
            }
        };
        if let Some(problem) = problem {
            wrong.push(format!("{line:?} Host {host:?}: {problem}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[tokio::test]
async fn too_many_request_headers_are_refused_not_a_panic() {
    let mut raw = b"GET / HTTP/1.1\r\nHost: lab\r\n".to_vec();
    for i in 0..40_000 {
        raw.extend_from_slice(format!("x{i}: a\r\n").as_bytes());
    }
    raw.extend_from_slice(b"\r\n");
    let err = send(&http(1), &raw, &h2_options()).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Invalid, "{}", err.message);
}

// A server written frame by frame, for things the h2 library will not send.

const DATA: u8 = 0;
const HEADERS: u8 = 1;
const SETTINGS: u8 = 4;
const PUSH_PROMISE: u8 = 5;
const END_STREAM: u8 = 1;
const END_HEADERS: u8 = 4;
const ACK: u8 = 1;

fn frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = (payload.len() as u32).to_be_bytes()[1..].to_vec();
    out.push(kind);
    out.push(flags);
    out.extend_from_slice(&stream.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// HPACK integer with a 7 bit prefix.
fn int(out: &mut Vec<u8>, mut n: usize) {
    if n < 127 {
        out.push(n as u8);
        return;
    }
    out.push(127);
    n -= 127;
    while n >= 128 {
        out.push((n % 128) as u8 | 128);
        n /= 128;
    }
    out.push(n as u8);
}

/// Waits for the client's HEADERS, so the frames sent next refer to an open stream.
async fn await_request(s: &mut TcpStream) {
    s.write_all(&frame(SETTINGS, 0, 0, &[])).await.unwrap();
    read_exact_len(s, 24).await;
    loop {
        let head = read_exact_len(s, 9).await;
        let len = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
        read_exact_len(s, len).await;
        if head[3] == SETTINGS && head[4] & ACK == 0 {
            s.write_all(&frame(SETTINGS, ACK, 0, &[])).await.unwrap();
        }
        if head[3] == HEADERS {
            return;
        }
    }
}

#[tokio::test]
async fn server_push_is_refused() {
    let (l, port) = listen().await;
    tokio::spawn(async move {
        let mut s = accept(&l).await;
        await_request(&mut s).await;
        // Promised stream 2: :method GET, :scheme https, :path /, :authority x
        let mut promise = 2u32.to_be_bytes().to_vec();
        promise.extend_from_slice(&[0x82, 0x87, 0x84, 0x41, 1, b'x']);
        let _ = s
            .write_all(&frame(PUSH_PROMISE, END_HEADERS, 1, &promise))
            .await;
        // A client that accepts the push carries on; answer it so the test can tell.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let _ = s
            .write_all(&frame(HEADERS, END_HEADERS | END_STREAM, 1, &[0x88]))
            .await;
        tokio::time::sleep(Duration::from_secs(10)).await;
    });
    let result = send(&http(port), b"GET / HTTP/2\r\n\r\n", &h2_options()).await;
    let err = result.expect_err("the push was accepted");
    assert_eq!(err.kind, ErrorKind::Malformed, "{}", err.message);
}

/// A head of one 4000 byte header and `repeats` one byte references to it.
async fn repeated_header_head(repeats: usize) -> u16 {
    let (l, port) = listen().await;
    tokio::spawn(async move {
        let mut s = accept(&l).await;
        await_request(&mut s).await;
        // :status 200, then a literal added to the dynamic table.
        let mut block = vec![0x88, 0x40, 1, b'x'];
        int(&mut block, 4000);
        block.extend(vec![b'a'; 4000]);
        block.extend(vec![0xbe; repeats]);
        let _ = s.write_all(&frame(HEADERS, END_HEADERS, 1, &block)).await;
        let _ = s.write_all(&frame(DATA, END_STREAM, 1, b"ok")).await;
        tokio::time::sleep(Duration::from_secs(10)).await;
    });
    port
}

#[tokio::test]
async fn response_header_list_is_capped() {
    // About 8 KB on the wire, 16 MB decoded.
    let port = repeated_header_head(4000).await;
    match send(&http(port), b"GET / HTTP/2\r\n\r\n", &h2_options()).await {
        Ok(ex) => panic!("a head of {} bytes was accepted", ex.head.len()),
        Err(e) => assert_ne!(e.kind, ErrorKind::Timeout, "{}", e.message),
    }
}

#[tokio::test]
async fn a_large_but_reasonable_header_list_is_accepted() {
    let port = repeated_header_head(200).await;
    let ex = send(&http(port), b"GET / HTTP/2\r\n\r\n", &h2_options())
        .await
        .unwrap();
    assert!(ex.head.len() > 800_000);
    assert_eq!(&ex.body[..], b"ok");
}

const UPLOAD: usize = 3_000_000;
const SHOWN_HEAD: &[u8] = b"POST / HTTP/2\r\nHost: x\r\n\r\n";

fn upload() -> Vec<u8> {
    let mut raw = b"POST / HTTP/1.1\r\nHost: x\r\n\r\n".to_vec();
    raw.resize(raw.len() + UPLOAD, b'a');
    raw
}

/// Answers before reading the body, then reads it (`keep_reading`) or leaves it unread.
async fn early_answer(keep_reading: bool) -> (u16, Arc<AtomicUsize>) {
    let (l, port) = listen().await;
    let got = Arc::new(AtomicUsize::new(0));
    let count = got.clone();
    tokio::spawn(async move {
        let mut conn = h2::server::handshake(accept(&l).await).await.unwrap();
        while let Some(Ok((request, mut respond))) = conn.accept().await {
            let count = count.clone();
            tokio::spawn(async move {
                let mut body = request.into_body();
                respond
                    .send_response(http::Response::new(()), true)
                    .unwrap();
                while let Some(Ok(data)) = body.data().await {
                    count.fetch_add(data.len(), Ordering::SeqCst);
                    if keep_reading {
                        let _ = body.flow_control().release_capacity(data.len());
                    }
                }
                // Keep the stream open: dropping it would reset it.
                tokio::time::sleep(Duration::from_secs(10)).await;
            });
        }
    });
    (port, got)
}

#[tokio::test]
async fn early_response_still_gets_the_whole_upload() {
    let (port, got) = early_answer(true).await;
    let ex = send(&http(port), &upload(), &h2_options()).await.unwrap();
    assert_eq!(ex.status, Some(200));
    assert_eq!(ex.request.len(), SHOWN_HEAD.len() + UPLOAD);
    for _ in 0..200 {
        if got.load(Ordering::SeqCst) == UPLOAD {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(got.load(Ordering::SeqCst), UPLOAD);
}

#[tokio::test]
async fn a_cut_upload_is_not_reported_as_sent() {
    let (port, got) = early_answer(false).await;
    let ex = send(&http(port), &upload(), &h2_options()).await.unwrap();
    assert_eq!(ex.status, Some(200));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let got = got.load(Ordering::SeqCst);
    assert!(got > 0 && got < UPLOAD, "{got}");
    assert!(ex.request.starts_with(SHOWN_HEAD));
    assert_eq!(ex.request.len(), SHOWN_HEAD.len() + got);
}

#[tokio::test]
async fn a_timeout_mid_upload_reports_only_what_left() {
    let (l, port) = listen().await;
    tokio::spawn(async move {
        let mut s = accept(&l).await;
        s.write_all(&frame(SETTINGS, 0, 0, &[])).await.unwrap();
        let mut sink = [0; 4096];
        while s.read(&mut sink).await.is_ok_and(|n| n > 0) {}
    });
    let opts = SendOptions {
        total_timeout: Duration::from_millis(500),
        ..h2_options()
    };
    let err = send(&http(port), &upload(), &opts).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Timeout, "{}", err.message);
    // The default flow control window is all a silent server lets through.
    assert_eq!(err.partial.request.len(), SHOWN_HEAD.len() + 65_535);
}

#[tokio::test]
async fn a_server_that_hangs_up_is_a_reset_not_a_protocol_error() {
    let (l, port) = listen().await;
    tokio::spawn(async move {
        let mut s = accept(&l).await;
        await_request(&mut s).await;
    });
    let err = send(&http(port), b"GET / HTTP/2\r\n\r\n", &h2_options())
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Reset, "{}", err.message);
}
