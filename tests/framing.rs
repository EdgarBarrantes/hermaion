//! Where a message ends, who gets which bytes, and how long anyone is waited for.
//! Every peer here is a scripted TCP socket on loopback, so the bytes are exact.

mod common;

use std::future::Future;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::{Engine, engine::general_purpose::STANDARD as B64};
use common::*;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};

type Seen = Arc<Mutex<Vec<String>>>;
/// What each connection of `exact_upstream` got, and whether it was closed afterwards.
type Received = Arc<Mutex<Vec<(Vec<u8>, bool)>>>;

/// A server whose every connection runs `script(connection, index)`.
async fn server<F, Fut>(script: F) -> SocketAddr
where
    F: Fn(TcpStream, usize) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let mut n = 0;
        while let Ok((tcp, _)) = listener.accept().await {
            tokio::spawn(script(tcp, n));
            n += 1;
        }
    });
    addr
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Read up to and including the blank line. Shorter when the peer closed first.
async fn read_head(tcp: &mut TcpStream) -> Vec<u8> {
    let mut got = Vec::new();
    while !got.ends_with(b"\r\n\r\n") {
        match tcp.read_u8().await {
            Ok(b) => got.push(b),
            Err(_) => break,
        }
    }
    got
}

/// Everything that arrives until the peer has been silent for `quiet` (or closed).
/// The flag says whether it closed.
async fn read_quiet(tcp: &mut TcpStream, quiet: Duration) -> (Vec<u8>, bool) {
    let mut got = Vec::new();
    let mut buf = [0; 16384];
    loop {
        match tokio::time::timeout(quiet, tcp.read(&mut buf)).await {
            Ok(Ok(0)) | Ok(Err(_)) => return (got, true),
            Ok(Ok(n)) => got.extend_from_slice(&buf[..n]),
            Err(_) => return (got, false),
        }
    }
}

/// Everything until the peer closes; panics if it has not within `limit`.
async fn read_closed(tcp: &mut TcpStream, limit: Duration) -> Vec<u8> {
    let mut got = Vec::new();
    tokio::time::timeout(limit, tcp.read_to_end(&mut got))
        .await
        .unwrap_or_else(|_| panic!("still open after {limit:?}, got {:?}", text(&got)))
        .ok();
    got
}

/// One response with a `Content-Length`, as text.
async fn read_response(tcp: &mut TcpStream) -> String {
    let head = text(&read_head(tcp).await);
    let len = head
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    let mut body = vec![0; len];
    tcp.read_exact(&mut body).await.unwrap();
    head + &text(&body)
}

async fn proxy(env: &Env) -> TcpStream {
    TcpStream::connect(env.proxy).await.unwrap()
}

async fn send(tcp: &mut TcpStream, bytes: impl AsRef<[u8]>) {
    tcp.write_all(bytes.as_ref()).await.unwrap();
}

/// A whole request, as a well behaved server reads it: the head, then the body its
/// `Content-Length` or plain `chunked` announces. `None` when the connection ended first.
async fn read_request(tcp: &mut TcpStream) -> Option<String> {
    let mut got = read_head(tcp).await;
    if !got.ends_with(b"\r\n\r\n") {
        return None;
    }
    let head = text(&got).to_ascii_lowercase();
    if head.contains("\r\ntransfer-encoding: chunked\r\n") {
        let from = got.len();
        // Enough for the bodies these tests send: a last chunk, then a blank line.
        let ended = |body: &[u8]| {
            body.ends_with(b"\r\n\r\n")
                && (body.starts_with(b"0\r\n") || body.windows(5).any(|w| w == b"\r\n0\r\n"))
        };
        while !ended(&got[from..]) {
            got.push(tcp.read_u8().await.ok()?);
        }
    } else if let Some(n) = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length: ")?.parse::<usize>().ok())
    {
        let mut body = vec![0; n];
        tcp.read_exact(&mut body).await.ok()?;
        got.extend_from_slice(&body);
    }
    Some(text(&got))
}

/// Answers every whole request with a small keep-alive 200 and records it.
async fn recorder() -> (SocketAddr, Seen, Arc<AtomicUsize>) {
    let seen: Seen = Default::default();
    let connections = Arc::new(AtomicUsize::new(0));
    let (s, c) = (seen.clone(), connections.clone());
    let addr = server(move |mut tcp, _| {
        let s = s.clone();
        c.fetch_add(1, Ordering::SeqCst);
        async move {
            loop {
                let Some(request) = read_request(&mut tcp).await else {
                    return;
                };
                s.lock().unwrap().push(request);
                let _ = tcp
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nreal-B")
                    .await;
            }
        }
    })
    .await;
    (addr, seen, connections)
}

fn get(up: SocketAddr, path: &str) -> String {
    format!("GET http://{up}{path} HTTP/1.1\r\nHost: {up}\r\n\r\n")
}

async fn timeouts(env: &Env, fields: Value) {
    env.put("/settings", fields).await;
}

// ---------------------------------------------------------------------------------------
// High 3: a response read until close must never leave the client connection usable.

#[tokio::test]
async fn length_beside_a_foreign_transfer_coding_ends_the_connection() {
    let env = start().await;
    let a = server(|mut tcp, _| async move {
        read_head(&mut tcp).await;
        let _ = tcp
            .write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\nContent-Length: 5\r\n\r\nhello",
            )
            .await;
        // A client that goes by the length has sent its next request by now.
        tokio::time::sleep(Duration::from_millis(600)).await;
        let _ = tcp
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 25\r\n\r\n<script>from-A()</script>")
            .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    })
    .await;
    let (b, b_seen, _) = recorder().await;

    let mut c = proxy(&env).await;
    send(&mut c, get(a, "/one")).await;
    let mut first = Vec::new();
    while !first.ends_with(b"hello") {
        first.push(c.read_u8().await.unwrap());
    }
    let _ = c
        .write_all(
            format!(
                "GET http://{b}/two HTTP/1.1\r\nHost: {b}\r\nCookie: session=for-B-only\r\n\r\n"
            )
            .as_bytes(),
        )
        .await;
    let (after, closed) = read_quiet(&mut c, Duration::from_millis(1500)).await;
    let after = text(&after);
    assert!(!after.contains("from-A"), "bytes of A answered B: {after}");
    assert!(closed, "the client connection was kept: {after}");
    assert!(
        after.is_empty() || after.contains("real-B"),
        "unexpected bytes: {after}"
    );
    let _ = b_seen;
    let f = env.flow("/one").await;
    assert_eq!(f["status"], 200);
    assert!(raw(&f["response"]).ends_with("\r\n\r\nhello"));
}

#[tokio::test]
async fn until_close_response_closes_the_client_connection() {
    let env = start().await;
    // No length at all: the body is everything until the server closes.
    let a = server(|mut tcp, _| async move {
        read_head(&mut tcp).await;
        let _ = tcp.write_all(b"HTTP/1.1 200 OK\r\n\r\npart one, ").await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _ = tcp.write_all(b"part two").await;
    })
    .await;
    let mut c = proxy(&env).await;
    send(&mut c, get(a, "/close")).await;
    let got = text(&read_closed(&mut c, Duration::from_secs(5)).await);
    assert_eq!(got, "HTTP/1.1 200 OK\r\n\r\npart one, part two");

    // A length only a lenient reader sees: delivered by it, then closed, so a strict reader
    // (who waits for the close) and a lenient one end at the same byte.
    let a = server(|mut tcp, _| async move {
        read_head(&mut tcp).await;
        let _ = tcp
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length : 5\r\n\r\nhelloEXTRA")
            .await;
        tokio::time::sleep(Duration::from_secs(2)).await;
    })
    .await;
    let mut c = proxy(&env).await;
    send(&mut c, get(a, "/spaced")).await;
    let got = text(&read_closed(&mut c, Duration::from_secs(1)).await);
    assert_eq!(got, "HTTP/1.1 200 OK\r\nContent-Length : 5\r\n\r\nhello");
}

#[tokio::test]
async fn response_that_two_readers_would_end_differently_is_refused() {
    let env = start().await;
    for (path, head) in [
        // Chunked for a reader that ends lines at a bare LF, a length for one that does not.
        (
            "/lf",
            "HTTP/1.1 200 OK\r\nX: a\nTransfer-Encoding: chunked\r\nContent-Length: 5\r\n\r\n",
        ),
        (
            "/list",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked, identity\r\nContent-Length: 5\r\n\r\n",
        ),
        (
            "/fold",
            "HTTP/1.1 200 OK\r\nX: a\r\n Transfer-Encoding: chunked\r\nContent-Length: 5\r\n\r\n",
        ),
        (
            "/two",
            "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\n",
        ),
        ("/plus", "HTTP/1.1 200 OK\r\nContent-Length: +5\r\n\r\n"),
    ] {
        let a = server(move |mut tcp, _| async move {
            read_head(&mut tcp).await;
            let _ = tcp.write_all(head.as_bytes()).await;
            let _ = tcp.write_all(b"5\r\nhello\r\n0\r\n\r\n").await;
            tokio::time::sleep(Duration::from_millis(500)).await;
        })
        .await;
        let mut c = proxy(&env).await;
        send(&mut c, get(a, path)).await;
        let got = text(&read_closed(&mut c, Duration::from_secs(5)).await);
        assert!(got.starts_with("HTTP/1.1 502"), "{path}: {got}");
        assert!(got.contains("X-Hermaion-Error"), "{path}: {got}");
        let f = env.flow(path).await;
        assert!(f["error"].as_str().is_some(), "{path}: {f}");
    }
    // The plain case every reader agrees on still passes, on a connection that is then closed.
    let a = server(|mut tcp, _| async move {
        read_head(&mut tcp).await;
        let _ = tcp
            .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 5\r\n\r\n5\r\nhello\r\n0\r\n\r\n")
            .await;
        tokio::time::sleep(Duration::from_secs(2)).await;
    })
    .await;
    let mut c = proxy(&env).await;
    send(&mut c, get(a, "/both")).await;
    let got = text(&read_closed(&mut c, Duration::from_secs(1)).await);
    assert!(got.ends_with("\r\n\r\n5\r\nhello\r\n0\r\n\r\n"), "{got}");
}

// ---------------------------------------------------------------------------------------
// High 4: a 101 nobody asked for.

#[tokio::test]
async fn unsolicited_101_is_refused() {
    let env = start().await;
    let a_seen: Seen = Default::default();
    let s = a_seen.clone();
    let a = server(move |mut tcp, _| {
        let s = s.clone();
        async move {
            read_head(&mut tcp).await;
            let _ = tcp
                .write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
                .await;
            let (more, _) = read_quiet(&mut tcp, Duration::from_millis(1200)).await;
            s.lock().unwrap().push(text(&more));
            let _ = tcp
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nfrom-evil")
                .await;
        }
    })
    .await;
    let (b, _, _) = recorder().await;

    let mut c = proxy(&env).await;
    send(&mut c, get(a, "/plain")).await;
    let (first, _) = read_quiet(&mut c, Duration::from_millis(500)).await;
    let first = text(&first);
    assert!(first.starts_with("HTTP/1.1 502"), "{first}");
    let _ = c
        .write_all(
            format!(
                "GET http://{b}/account HTTP/1.1\r\nHost: {b}\r\nCookie: session=for-B-only\r\n\r\n"
            )
            .as_bytes(),
        )
        .await;
    let (after, closed) = read_quiet(&mut c, Duration::from_millis(1800)).await;
    let after = text(&after);
    assert!(!after.contains("from-evil"), "{after}");
    assert!(closed, "the connection stayed open: {after}");
    for got in a_seen.lock().unwrap().iter() {
        assert!(!got.contains("for-B-only"), "A received B's request: {got}");
    }
    let f = env.flow("/plain").await;
    assert!(
        f["error"].as_str().unwrap().contains("101"),
        "{}",
        f["error"]
    );
    assert_eq!(f["is_websocket"], false);
}

#[tokio::test]
async fn requested_upgrade_still_tunnels() {
    let env = start().await;
    let a = server(|mut tcp, _| async move {
        read_head(&mut tcp).await;
        let _ = tcp
            .write_all(
                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: echo\r\nConnection: Upgrade\r\n\r\n",
            )
            .await;
        let mut buf = [0; 64];
        while let Ok(n) = tcp.read(&mut buf).await {
            if n == 0 || tcp.write_all(&buf[..n]).await.is_err() {
                break;
            }
        }
    })
    .await;
    let mut c = proxy(&env).await;
    send(
        &mut c,
        format!("GET http://{a}/up HTTP/1.1\r\nHost: {a}\r\nConnection: keep-alive, Upgrade\r\nUpgrade: echo\r\n\r\n"),
    )
    .await;
    let head = text(&read_head(&mut c).await);
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    send(&mut c, "ping-1").await;
    let mut echo = [0; 6];
    c.read_exact(&mut echo).await.unwrap();
    assert_eq!(&echo, b"ping-1");
}

// ---------------------------------------------------------------------------------------
// Medium: half-close.

#[tokio::test]
async fn half_closing_client_gets_its_response() {
    let env = start().await;
    let a = server(|mut tcp, _| async move {
        read_head(&mut tcp).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let _ = tcp
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nslow")
            .await;
    })
    .await;
    let mut c = proxy(&env).await;
    send(
        &mut c,
        format!("GET http://{a}/half HTTP/1.0\r\nHost: {a}\r\n\r\n"),
    )
    .await;
    c.shutdown().await.unwrap();
    let got = text(&read_closed(&mut c, Duration::from_secs(5)).await);
    assert!(got.ends_with("\r\n\r\nslow"), "{got:?}");
    let f = env.flow("/half").await;
    assert_eq!(f["status"], 200);
    assert_eq!(f["error"], Value::Null);

    // Also with a body and HTTP/1.1.
    let (b, seen, _) = recorder().await;
    let mut c = proxy(&env).await;
    send(
        &mut c,
        format!("POST http://{b}/half-post HTTP/1.1\r\nHost: {b}\r\nContent-Length: 3\r\n\r\nabc"),
    )
    .await;
    c.shutdown().await.unwrap();
    let got = text(&read_closed(&mut c, Duration::from_secs(5)).await);
    assert!(got.ends_with("real-B"), "{got:?}");
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn held_request_survives_a_half_close_but_not_a_client_that_left() {
    let env = start().await;
    let (up, seen, _) = recorder().await;
    env.put("/intercept", json!({"enabled": true})).await;
    // Said it would send nothing more, and closed its sending side: still waiting.
    let mut c = proxy(&env).await;
    send(
        &mut c,
        format!("GET http://{up}/held-half HTTP/1.1\r\nHost: {up}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    c.shutdown().await.unwrap();
    let item = env.held(1).await.remove(0);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(env.held(1).await[0]["id"], item["id"]);
    forward(&env, &item, None).await;
    let got = text(&read_closed(&mut c, Duration::from_secs(5)).await);
    assert!(got.ends_with("real-B"), "{got:?}");

    // Asked to keep the connection, then ended it: gone, and its request with it.
    let mut c = proxy(&env).await;
    send(&mut c, get(up, "/held-left")).await;
    env.held(1).await;
    drop(c);
    env.held(0).await;
    let f = env.flow("/held-left").await;
    assert!(
        f["error"]
            .as_str()
            .unwrap()
            .contains("while the request was held")
    );
    assert_eq!(seen.lock().unwrap().len(), 1);
}

// ---------------------------------------------------------------------------------------
// Medium: chunked bodies and framing headers.

#[tokio::test]
async fn malformed_request_chunks_are_refused_with_a_flow() {
    let env = start().await;
    let (up, seen, _) = recorder().await;
    for (i, body) in [
        "5\r\nhelloJUNK-THAT-IS-NOT-CRLF\r\n0\r\n\r\n",
        "+5\r\nhello\r\n0\r\n\r\n",
        " 5 ;x\r\nhello\r\n0\r\n\r\n",
        "5\nhello\n0\n\n",
        "0x5\r\nhello\r\n0\r\n\r\n",
        "5\r\nhello\r\nzz\r\n",
        "ffffffffffffffffff\r\nhello\r\n0\r\n\r\n",
    ]
    .into_iter()
    .enumerate()
    {
        let path = format!("/bad-chunk-{i}");
        let mut c = proxy(&env).await;
        send(
            &mut c,
            format!(
                "POST http://{up}{path} HTTP/1.1\r\nHost: {up}\r\nTransfer-Encoding: chunked\r\n\r\n{body}"
            ),
        )
        .await;
        let got = text(&read_closed(&mut c, Duration::from_secs(5)).await);
        assert!(got.starts_with("HTTP/1.1 400"), "{body:?}: {got}");
        let f = env.flow(&path).await;
        assert!(
            f["error"].as_str().is_some_and(|e| e.contains("chunk")),
            "{body:?}: {f}"
        );
        assert_eq!(f["status"], Value::Null);
    }
    // The head may have gone ahead of the body, but never a request a server would act on.
    assert!(
        seen.lock().unwrap().is_empty(),
        "a refused request reached the server whole: {:?}",
        seen.lock().unwrap()
    );

    // Well formed, with an extension and trailers: passes, re-chunked.
    let mut c = proxy(&env).await;
    send(
        &mut c,
        format!(
            "POST http://{up}/good-chunk HTTP/1.1\r\nHost: {up}\r\nTransfer-Encoding: chunked\r\n\r\n5;ext=1\r\nhello\r\nA\r\n0123456789\r\n0\r\nT: 1\r\n\r\n"
        ),
    )
    .await;
    assert!(read_response(&mut c).await.ends_with("real-B"));
    let f = env.flow("/good-chunk").await;
    assert!(raw(&f["request"]).ends_with("\r\n\r\nhello0123456789"));
}

#[tokio::test]
async fn malformed_response_chunks_fail_the_flow() {
    let env = start().await;
    let a = server(|mut tcp, _| async move {
        read_head(&mut tcp).await;
        let _ = tcp
            .write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhelloJUNK\r\n0\r\n\r\n",
            )
            .await;
        tokio::time::sleep(Duration::from_secs(1)).await;
    })
    .await;
    let mut c = proxy(&env).await;
    send(&mut c, get(a, "/junk")).await;
    let got = text(&read_closed(&mut c, Duration::from_secs(5)).await);
    // The head had gone out already; the body must not end as if it were complete.
    assert!(!got.contains("JUNK"), "{got}");
    assert!(!got.ends_with("0\r\n\r\n"), "{got}");
    let f = env.flow("/junk").await;
    assert!(
        f["error"].as_str().is_some_and(|e| e.contains("chunk")),
        "{f}"
    );
}

/// A raw upstream: records all it gets within a quiet period, answers, then says whether
/// the proxy closed the connection afterwards.
async fn exact_upstream(reply: &'static [u8]) -> (SocketAddr, Received) {
    let got: Received = Default::default();
    let g = got.clone();
    let addr = server(move |mut tcp, _| {
        let g = g.clone();
        async move {
            let (bytes, _) = read_quiet(&mut tcp, Duration::from_millis(400)).await;
            let _ = tcp.write_all(reply).await;
            let (more, closed) = read_quiet(&mut tcp, Duration::from_millis(1500)).await;
            assert!(more.is_empty(), "{}", text(&more));
            g.lock().unwrap().push((bytes, closed));
        }
    })
    .await;
    (addr, got)
}

async fn wait_for<T: Clone>(got: &Arc<Mutex<Vec<T>>>, n: usize) -> Vec<T> {
    for _ in 0..200 {
        if got.lock().unwrap().len() >= n {
            return got.lock().unwrap().clone();
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the upstream never finished");
}

#[tokio::test]
async fn odd_request_framing_is_forwarded_unchanged_and_not_reused() {
    let env = start().await;
    for (path, extra, body, sent_body) in [
        ("/spaced", "Content-Length : 5", "hello", "hello"),
        ("/folded", "X-A: b\r\n Content-Length: 5", "hello", "hello"),
        (
            "/foreign",
            "Transfer-Encoding: xchunked\r\nContent-Length: 5",
            "hello",
            "hello",
        ),
        (
            "/cl-te",
            "Content-Length: 5\r\nTransfer-Encoding: chunked",
            "5\r\nhello\r\n0\r\n\r\n",
            "5\r\nhello\r\n0\r\n\r\n",
        ),
        ("/bare-lf", "X-A: b\nContent-Length: 5", "hello", "hello"),
    ] {
        let (up, got) = exact_upstream(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await;
        let mut c = proxy(&env).await;
        send(
            &mut c,
            format!("POST http://{up}{path} HTTP/1.1\r\nHost: {up}\r\n{extra}\r\n\r\n{body}"),
        )
        .await;
        let answer = text(&read_closed(&mut c, Duration::from_secs(5)).await);
        assert!(answer.ends_with("\r\n\r\nok"), "{path}: {answer}");
        let (bytes, closed) = wait_for(&got, 1).await.remove(0);
        assert_eq!(
            text(&bytes),
            format!("POST {path} HTTP/1.1\r\nHost: {up}\r\n{extra}\r\n\r\n{sent_body}"),
            "{path}"
        );
        assert!(closed, "{path}: the server connection was kept");
    }

    // Lengths Hermaion cannot read at all are refused, with a flow that says so.
    let (up, seen, _) = recorder().await;
    for (i, extra) in [
        "Content-Length: +5",
        "Content-Length: 5\r\nContent-Length: 6",
        "Content-Length: 5, 5",
        "Content-Length: 0x5",
        "Content-Length: -1",
        "Content-Length: 99999999999999999999999",
    ]
    .into_iter()
    .enumerate()
    {
        let path = format!("/bad-length-{i}");
        let mut c = proxy(&env).await;
        send(
            &mut c,
            format!("POST http://{up}{path} HTTP/1.1\r\nHost: {up}\r\n{extra}\r\n\r\nhello"),
        )
        .await;
        let got = text(&read_closed(&mut c, Duration::from_secs(5)).await);
        assert!(got.starts_with("HTTP/1.1 400"), "{extra}: {got}");
        let f = env.flow(&path).await;
        assert!(
            f["error"]
                .as_str()
                .is_some_and(|e| e.contains("Content-Length")),
            "{extra}: {f}"
        );
    }
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn clean_exchanges_keep_both_connections() {
    let env = start().await;
    let (up, seen, connections) = recorder().await;
    let mut c = proxy(&env).await;
    for i in 0..3 {
        send(
            &mut c,
            format!(
                "POST http://{up}/keep-{i} HTTP/1.1\r\nHost: {up}\r\nContent-Length: 5\r\nContent-Length: 5\r\n\r\nhello"
            ),
        )
        .await;
        assert!(read_response(&mut c).await.ends_with("real-B"));
    }
    // Two requests in one write, the second chunked.
    send(
        &mut c,
        format!(
            "GET http://{up}/pipe-1 HTTP/1.1\r\nHost: {up}\r\n\r\nPOST http://{up}/pipe-2 HTTP/1.1\r\nHost: {up}\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n"
        ),
    )
    .await;
    assert!(read_response(&mut c).await.ends_with("real-B"));
    assert!(read_response(&mut c).await.ends_with("real-B"));
    assert_eq!(seen.lock().unwrap().len(), 5);
    assert_eq!(connections.load(Ordering::SeqCst), 1);
}

// ---------------------------------------------------------------------------------------
// Medium: timeouts.

#[tokio::test]
async fn server_that_never_answers_ends_the_flow() {
    let env = start().await;
    timeouts(&env, json!({"response_timeout_s": 1})).await;
    let mute = server(|mut tcp, _| async move {
        read_head(&mut tcp).await;
        tokio::time::sleep(Duration::from_secs(30)).await;
    })
    .await;
    let mut c = proxy(&env).await;
    let t = Instant::now();
    send(&mut c, get(mute, "/mute")).await;
    let got = text(&read_closed(&mut c, Duration::from_secs(6)).await);
    assert!(got.starts_with("HTTP/1.1 504"), "{got}");
    assert!(
        t.elapsed() >= Duration::from_millis(900),
        "{:?}",
        t.elapsed()
    );
    let f = env.flow("/mute").await;
    assert!(
        f["error"].as_str().is_some_and(|e| e.contains("timed out")),
        "{f}"
    );
    assert_eq!(f["status"], Value::Null);
}

#[tokio::test]
async fn body_timeout_is_idle_time_not_total_time() {
    let env = start().await;
    timeouts(
        &env,
        json!({"body_idle_timeout_s": 1, "response_timeout_s": 1}),
    )
    .await;
    // Slow but alive for three times the limit: must arrive whole.
    let slow = server(|mut tcp, _| async move {
        read_head(&mut tcp).await;
        let _ = tcp
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n")
            .await;
        for i in 0..8 {
            tokio::time::sleep(Duration::from_millis(400)).await;
            let _ = tcp.write_all(format!("data: {i}\n\n").as_bytes()).await;
        }
    })
    .await;
    let mut c = proxy(&env).await;
    send(&mut c, get(slow, "/stream")).await;
    let got = text(&read_closed(&mut c, Duration::from_secs(10)).await);
    assert!(got.ends_with("data: 7\n\n"), "{got}");
    assert_eq!(env.flow("/stream").await["error"], Value::Null);

    // A body that stops half way.
    let stalls = server(|mut tcp, _| async move {
        read_head(&mut tcp).await;
        let _ = tcp
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nonly this")
            .await;
        tokio::time::sleep(Duration::from_secs(30)).await;
    })
    .await;
    let mut c = proxy(&env).await;
    send(&mut c, get(stalls, "/stall")).await;
    let got = text(&read_closed(&mut c, Duration::from_secs(6)).await);
    assert!(got.ends_with("only this"), "{got}");
    let f = env.flow("/stall").await;
    assert!(
        f["error"].as_str().is_some_and(|e| e.contains("timed out")),
        "{f}"
    );

    // A request body that stops half way.
    let (up, seen, _) = recorder().await;
    let mut c = proxy(&env).await;
    send(
        &mut c,
        format!("POST http://{up}/upload-stall HTTP/1.1\r\nHost: {up}\r\nContent-Length: 100\r\n\r\nonly this"),
    )
    .await;
    let got = text(&read_closed(&mut c, Duration::from_secs(6)).await);
    assert!(got.starts_with("HTTP/1.1 408"), "{got}");
    let f = env.flow("/upload-stall").await;
    assert!(
        f["error"].as_str().is_some_and(|e| e.contains("timed out")),
        "{f}"
    );
    let _ = seen;
}

#[tokio::test]
async fn silent_clients_are_closed() {
    let env = start().await;
    timeouts(
        &env,
        json!({"head_timeout_s": 1, "client_idle_timeout_s": 2}),
    )
    .await;
    let (up, _, _) = recorder().await;

    // Says nothing at all.
    let mut silent = proxy(&env).await;
    // Stops inside a head.
    let mut partial = proxy(&env).await;
    send(
        &mut partial,
        format!("GET http://{up}/partial HTTP/1.1\r\nHost:"),
    )
    .await;
    // Opens a tunnel and never uses it.
    let mut tunnel = env.tunnel(up).await;
    // Finishes one exchange and then idles.
    let mut idle = proxy(&env).await;
    let t = Instant::now();
    send(&mut idle, get(up, "/idle")).await;
    assert!(read_response(&mut idle).await.ends_with("real-B"));

    let (a, b, c, d) = tokio::join!(
        read_closed(&mut silent, Duration::from_secs(8)),
        read_closed(&mut partial, Duration::from_secs(8)),
        read_closed(&mut tunnel, Duration::from_secs(8)),
        async {
            let got = read_closed(&mut idle, Duration::from_secs(8)).await;
            (got, t.elapsed())
        },
    );
    assert!(a.is_empty(), "{}", text(&a));
    assert!(text(&b).starts_with("HTTP/1.1 408"), "{}", text(&b));
    assert!(c.is_empty(), "{}", text(&c));
    assert!(d.0.is_empty(), "{}", text(&d.0));
    // The keep-alive wait is the longer one.
    assert!(d.1 >= Duration::from_secs(2), "{:?}", d.1);
}

#[tokio::test]
async fn upstream_connect_has_a_timeout() {
    let env = start().await;
    timeouts(&env, json!({"connect_timeout_s": 1})).await;
    // A listener that never accepts, with its queue full: further connects hang.
    let socket = TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let listener = socket.listen(1).unwrap();
    let full = listener.local_addr().unwrap();
    let mut fillers = Vec::new();
    for _ in 0..8 {
        if let Ok(Ok(s)) =
            tokio::time::timeout(Duration::from_millis(200), TcpStream::connect(full)).await
        {
            fillers.push(s);
        }
    }
    let mut c = proxy(&env).await;
    let t = Instant::now();
    send(&mut c, get(full, "/unreachable")).await;
    let got = tokio::time::timeout(Duration::from_secs(6), read_response(&mut c))
        .await
        .expect("no answer");
    assert!(got.starts_with("HTTP/1.1 504"), "{got}");
    assert!(t.elapsed() < Duration::from_secs(4), "{:?}", t.elapsed());
    let f = env.flow("/unreachable").await;
    assert!(
        f["error"].as_str().is_some_and(|e| e.contains("timed out")),
        "{f}"
    );
    drop(listener);
}

#[tokio::test]
async fn timeout_defaults_are_in_settings() {
    let env = start().await;
    let s = env.get("/settings").await;
    assert_eq!(s["client_idle_timeout_s"], 120);
    assert_eq!(s["head_timeout_s"], 30);
    assert_eq!(s["connect_timeout_s"], 15);
    assert_eq!(s["response_timeout_s"], 120);
    assert_eq!(s["body_idle_timeout_s"], 300);
}

// ---------------------------------------------------------------------------------------
// Low: silent closes, replayed requests, the refusal code.

#[tokio::test]
async fn oversized_request_head_is_answered_and_recorded() {
    let env = start().await;
    let (up, seen, _) = recorder().await;
    let mut c = proxy(&env).await;
    let head = format!(
        "GET http://{up}/big-head HTTP/1.1\r\nHost: {up}\r\nX-Big: {}\r\n\r\n",
        "a".repeat(300_000)
    );
    // The answer can come before everything is written.
    let _ = c.write_all(head.as_bytes()).await;
    let (got, _) = read_quiet(&mut c, Duration::from_secs(2)).await;
    let got = text(&got);
    assert!(got.starts_with("HTTP/1.1 431"), "{got}");
    let f = env.flow("/big-head").await;
    assert!(
        f["error"].as_str().is_some_and(|e| e.contains("too large")),
        "{f}"
    );
    assert_eq!(f["host"], "127.0.0.1");
    assert_eq!(f["port"], up.port());
    assert!(seen.lock().unwrap().is_empty());
}

/// First connection: answers one GET, then reads the next request and closes without a
/// word. Later connections answer everything.
async fn closes_on_second_request() -> (SocketAddr, Seen) {
    let seen: Seen = Default::default();
    let s = seen.clone();
    let addr = server(move |mut tcp, n| {
        let s = s.clone();
        async move {
            loop {
                let head = read_head(&mut tcp).await;
                if head.is_empty() {
                    return;
                }
                let line = text(&head).lines().next().unwrap_or_default().to_string();
                let first = s.lock().unwrap().is_empty();
                s.lock().unwrap().push(line);
                if n == 0 && !first {
                    // Read the body too, so the request really was received.
                    let _ = read_quiet(&mut tcp, Duration::from_millis(100)).await;
                    return;
                }
                let _ = tcp
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nreal-B")
                    .await;
            }
        }
    })
    .await;
    (addr, seen)
}

#[tokio::test]
async fn post_is_not_replayed_when_a_reused_connection_dies() {
    let env = start().await;
    let (up, seen) = closes_on_second_request().await;
    let mut c = proxy(&env).await;
    send(&mut c, get(up, "/warm")).await;
    assert!(read_response(&mut c).await.ends_with("real-B"));
    send(
        &mut c,
        format!(
            "POST http://{up}/pay HTTP/1.1\r\nHost: {up}\r\nContent-Length: 9\r\n\r\namount=10"
        ),
    )
    .await;
    let (got, _) = read_quiet(&mut c, Duration::from_secs(2)).await;
    let got = text(&got);
    assert!(got.starts_with("HTTP/1.1 502"), "{got}");
    let lines = seen.lock().unwrap().clone();
    assert_eq!(
        lines.iter().filter(|l| l.starts_with("POST /pay")).count(),
        1,
        "{lines:?}"
    );
    let f = env.flow("/pay").await;
    assert!(
        f["error"]
            .as_str()
            .is_some_and(|e| e.contains("not sent again")),
        "{f}"
    );

    // A GET in the same position is sent again, once.
    let (up, seen) = closes_on_second_request().await;
    let mut c = proxy(&env).await;
    send(&mut c, get(up, "/warm")).await;
    assert!(read_response(&mut c).await.ends_with("real-B"));
    send(&mut c, get(up, "/again")).await;
    assert!(read_response(&mut c).await.ends_with("real-B"));
    let lines = seen.lock().unwrap().clone();
    assert_eq!(
        lines.iter().filter(|l| l.starts_with("GET /again")).count(),
        2,
        "{lines:?}"
    );
}

#[tokio::test]
async fn connection_closed_while_idle_is_replaced_before_anything_is_written() {
    let env = start().await;
    let seen: Seen = Default::default();
    let s = seen.clone();
    // Every connection answers one request and closes without saying so.
    let up = server(move |mut tcp, _| {
        let s = s.clone();
        async move {
            let head = read_head(&mut tcp).await;
            let (body, _) = read_quiet(&mut tcp, Duration::from_millis(100)).await;
            s.lock().unwrap().push(text(&head) + &text(&body));
            let _ = tcp
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nreal-B")
                .await;
        }
    })
    .await;
    let mut c = proxy(&env).await;
    send(&mut c, get(up, "/first")).await;
    assert!(read_response(&mut c).await.ends_with("real-B"));
    tokio::time::sleep(Duration::from_millis(400)).await;
    send(
        &mut c,
        format!("POST http://{up}/second HTTP/1.1\r\nHost: {up}\r\nContent-Length: 3\r\n\r\nabc"),
    )
    .await;
    assert!(read_response(&mut c).await.ends_with("real-B"));
    let all = seen.lock().unwrap().clone();
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(all[1].starts_with("POST /second") && all[1].ends_with("abc"));
}

#[tokio::test]
async fn own_listeners_are_refused_with_403_either_way() {
    let env = start().await;
    for port in [env.app.port(), env.proxy.port()] {
        let plain = roundtrip(
            env.proxy,
            &format!("GET http://127.0.0.1:{port}/api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert!(plain.starts_with("HTTP/1.1 403"), "{plain}");
        assert!(!plain.contains("ca_sha256"));
        let tunnel = roundtrip(
            env.proxy,
            &format!("CONNECT 127.0.0.1:{port} HTTP/1.1\r\n\r\n"),
        )
        .await;
        assert!(tunnel.starts_with("HTTP/1.1 403"), "{tunnel}");
    }
}

// ---------------------------------------------------------------------------------------
// Extra: an edited message goes out exactly as given.

async fn forward(env: &Env, item: &Value, raw: Option<&[u8]>) {
    let body = match raw {
        Some(raw) => json!({"raw_b64": B64.encode(raw)}),
        None => json!({}),
    };
    env.post(&format!("/intercept/{}/forward", item["id"]), body)
        .await;
}

#[tokio::test]
async fn edited_request_is_sent_exactly_as_given() {
    let env = start().await;
    env.put("/intercept", json!({"enabled": true})).await;
    for (path, edited) in [
        // Bare LF line ends, a length that is wrong, a transfer coding beside it, and a
        // second request hidden behind the chunked end.
        (
            "/smuggle",
            &b"POST /smuggle HTTP/1.1\nHost: lab\r\nContent-Length: 4\nTransfer-Encoding: chunked\n\n0\r\n\r\nGET /admin HTTP/1.1\r\nX: "[..],
        ),
        // No blank line at all.
        ("/no-blank", &b"GET /no-blank HTTP/1.1\nHost: lab\nX-Last: 1"[..]),
        // A foreign transfer coding beside a length: neither header may be touched.
        (
            "/foreign",
            &b"POST /foreign HTTP/1.1\r\nHost: lab\r\nTransfer-Encoding: gzip\r\nContent-Length: 2\r\n\r\nlonger than two"[..],
        ),
        // Length kept wrong on purpose.
        (
            "/short",
            &b"POST /short HTTP/1.1\r\nHost: lab\r\nContent-Length: 3\r\n\r\nabcdef"[..],
        ),
    ] {
        let (up, got) = exact_upstream(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await;
        let mut c = proxy(&env).await;
        send(
            &mut c,
            format!("POST http://{up}/original HTTP/1.1\r\nHost: {up}\r\nContent-Length: 4\r\n\r\nbody"),
        )
        .await;
        let item = env.held(1).await.remove(0);
        forward(&env, &item, Some(edited)).await;
        assert!(
            read_response(&mut c).await.ends_with("\r\n\r\nok"),
            "{path}"
        );
        let (bytes, closed) = wait_for(&got, 1).await.remove(0);
        assert_eq!(text(&bytes), text(edited), "{path}");
        assert!(closed, "{path}: the server connection was kept");
        let f = env.flow(path).await;
        assert_eq!(f["edited"], true);
        assert_eq!(
            B64.decode(f["request"]["raw_b64"].as_str().unwrap()).unwrap(),
            edited,
            "{path}"
        );
        assert!(raw(&f["original_request"]).starts_with("POST /original "));
    }
}

#[tokio::test]
async fn cleanly_edited_request_keeps_the_server_connection() {
    let env = start().await;
    let (up, seen, connections) = recorder().await;
    env.put("/intercept", json!({"enabled": true})).await;
    let mut c = proxy(&env).await;
    for i in 0..2 {
        send(
            &mut c,
            format!("POST http://{up}/o HTTP/1.1\r\nHost: {up}\r\nContent-Length: 4\r\n\r\nbody"),
        )
        .await;
        let item = env.held(1).await.remove(0);
        let edited =
            format!("POST /clean-{i} HTTP/1.1\r\nHost: {up}\r\nContent-Length: 6\r\n\r\nlonger");
        forward(&env, &item, Some(edited.as_bytes())).await;
        assert!(read_response(&mut c).await.ends_with("real-B"));
    }
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    // Unchanged bytes mean "as is".
    send(
        &mut c,
        format!("POST http://{up}/as-is HTTP/1.1\r\nHost: {up}\r\nContent-Length: 4\r\n\r\nbody"),
    )
    .await;
    let item = env.held(1).await.remove(0);
    let shown = B64
        .decode(item["message"]["raw_b64"].as_str().unwrap())
        .unwrap();
    forward(&env, &item, Some(&shown)).await;
    assert!(read_response(&mut c).await.ends_with("real-B"));
    assert_eq!(env.flow("/as-is").await["edited"], false);
    assert_eq!(connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn edited_response_is_sent_exactly_as_given() {
    let env = start().await;
    env.put("/intercept", json!({"enabled": true, "responses": true}))
        .await;
    let (up, _, _) = recorder().await;
    for (path, edited, closes) in [
        // Bare LF, a length longer than the body, no carriage returns anywhere.
        (
            "/r-lf",
            &b"HTTP/1.1 200 OK\nContent-Length: 99\nX: 1\n\nshort"[..],
            true,
        ),
        // Chunked head with a body that is not chunked.
        (
            "/r-chunked",
            &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nnot chunks"[..],
            true,
        ),
        // No blank line.
        ("/r-no-blank", &b"HTTP/1.1 200 OK\r\nX: 1"[..], true),
        // A clean edit: exact too, and the connection stays.
        (
            "/r-clean",
            &b"HTTP/1.1 418 Teapot\r\nContent-Length: 3\r\n\r\ntea"[..],
            false,
        ),
    ] {
        let mut c = proxy(&env).await;
        send(&mut c, get(up, path)).await;
        forward(&env, &env.held(1).await[0], None).await;
        let item = loop {
            let item = env.held(1).await.remove(0);
            if item["kind"] == "response" {
                break item;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        forward(&env, &item, Some(edited)).await;
        let (got, closed) = read_quiet(&mut c, Duration::from_millis(700)).await;
        assert_eq!(text(&got), text(edited), "{path}");
        assert_eq!(closed, closes, "{path}");
        let f = env.flow(path).await;
        assert_eq!(f["edited"], true);
        assert_eq!(
            B64.decode(
                env.get(&format!("/flows/{}?decode=0", f["id"])).await["response"]["raw_b64"]
                    .as_str()
                    .unwrap()
            )
            .unwrap(),
            edited,
            "{path}"
        );
    }
}

// ---------------------------------------------------------------------------------------
// The same limits over HTTP/2.

/// An HTTPS server that speaks HTTP/2, with routes that go quiet in different ways.
async fn h2_server() -> SocketAddr {
    use axum::body::{Body, Bytes};
    use axum::routing::get;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use std::convert::Infallible;

    /// `n` pieces 400 ms apart, then the end or silence.
    fn pieces(n: usize, then_silence: bool) -> Body {
        Body::from_stream(futures_util::stream::unfold(0, move |i| async move {
            if i == n {
                if then_silence {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
                return None;
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
            Some((
                Ok::<_, Infallible>(Bytes::from(format!("piece {i}\n"))),
                i + 1,
            ))
        }))
    }
    let app = axum::Router::new()
        .route(
            "/mute",
            get(|| async {
                tokio::time::sleep(Duration::from_secs(60)).await;
                "late"
            }),
        )
        .route("/slow", get(|| async { pieces(8, false) }))
        .route("/stall", get(|| async { pieces(1, true) }))
        .route("/ok", get(|| async { "fine" }));

    init();
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    let mut config =
        rustls::ServerConfig::builder_with_provider(hermaion::proxy::upstream::crypto())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(cert.der().to_vec())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
            )
            .unwrap();
    config.alpn_protocols = vec![b"h2".to_vec()];
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let (acceptor, app) = (acceptor.clone(), app.clone());
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let service = hyper_util::service::TowerToHyperService::new(app);
                let _ = hyper_util::server::conn::auto::Builder::new(
                    hyper_util::rt::TokioExecutor::new(),
                )
                .serve_connection(hyper_util::rt::TokioIo::new(tls), service)
                .await;
            });
        }
    });
    addr
}

#[tokio::test]
async fn h2_stream_that_is_never_answered_ends_with_a_504() {
    let env = start().await;
    timeouts(
        &env,
        json!({"response_timeout_s": 1, "body_idle_timeout_s": 1}),
    )
    .await;
    let up = h2_server().await;
    let client = env.client().build().unwrap();

    let t = Instant::now();
    let res = client
        .get(format!("https://{up}/mute"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.version(), reqwest::Version::HTTP_2);
    assert_eq!(res.status(), 504);
    assert!(res.headers().contains_key("x-hermaion-error"));
    assert!(res.text().await.unwrap().contains("timed out"));
    assert!(
        t.elapsed() >= Duration::from_millis(900),
        "{:?}",
        t.elapsed()
    );
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    let f = env.flow("/mute").await;
    assert_eq!(f["http_version"], "2");
    assert_eq!(f["status"], Value::Null);
    assert!(
        f["error"]
            .as_str()
            .is_some_and(|e| e.contains("timed out waiting for the response head")),
        "{f}"
    );

    // Slow but alive for three times the limit: arrives whole.
    let res = client
        .get(format!("https://{up}/slow"))
        .send()
        .await
        .unwrap();
    assert!(res.text().await.unwrap().ends_with("piece 7\n"));
    assert_eq!(env.flow("/slow").await["error"], Value::Null);

    // A body that stops half way: the stream fails instead of hanging.
    let res = client
        .get(format!("https://{up}/stall"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body = tokio::time::timeout(Duration::from_secs(6), res.text())
        .await
        .expect("the stalled stream was left open");
    assert!(body.is_err(), "{body:?}");
    let f = env.flow("/stall").await;
    assert!(
        f["error"]
            .as_str()
            .is_some_and(|e| e.contains("timed out waiting for the response body")),
        "{f}"
    );

    // The connection is still good for other streams.
    let res = client.get(format!("https://{up}/ok")).send().await.unwrap();
    assert_eq!(res.text().await.unwrap(), "fine");
}

#[tokio::test]
async fn idle_h2_connection_is_closed() {
    let env = start().await;
    timeouts(
        &env,
        json!({"head_timeout_s": 1, "client_idle_timeout_s": 2}),
    )
    .await;
    let up = h2_server().await;
    let tcp = env.tunnel(up).await;
    let mut roots = rustls::RootCertStore::empty();
    roots.add(env.hermaion.app.ca.cert_der.clone()).unwrap();
    let mut config =
        rustls::ClientConfig::builder_with_provider(hermaion::proxy::upstream::crypto())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec()];
    let name = rustls::pki_types::ServerName::try_from("127.0.0.1").unwrap();
    let mut tls = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
        .unwrap();
    assert_eq!(tls.get_ref().1.alpn_protocol(), Some(&b"h2"[..]));
    // The preface and an empty SETTINGS frame, then nothing.
    tls.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\x00\x00\x00\x04\x00\x00\x00\x00\x00")
        .await
        .unwrap();
    let mut sink = Vec::new();
    tokio::time::timeout(Duration::from_secs(8), tls.read_to_end(&mut sink))
        .await
        .expect("the idle HTTP/2 connection was kept")
        .ok();
}

// ---------------------------------------------------------------------------------------
// The app listener (UI, API, MCP) has 128 places: none may be held in silence.

#[tokio::test]
async fn app_listener_drops_silent_connections_and_keeps_busy_ones() {
    let env = start().await;
    timeouts(
        &env,
        json!({"head_timeout_s": 1, "client_idle_timeout_s": 3}),
    )
    .await;
    let status = format!(
        "GET /api/status HTTP/1.1\r\nHost: {}\r\nX-Hermaion: 1\r\n\r\n",
        env.app
    );

    // In use, and to stay so: an event stream with nothing to say, and a call whose answer
    // takes longer than both limits.
    let (mut events, _) = tokio_tungstenite::connect_async(format!("ws://{}/api/events", env.app))
        .await
        .unwrap();
    let slow = server(|mut tcp, _| async move {
        read_head(&mut tcp).await;
        tokio::time::sleep(Duration::from_millis(4500)).await;
        let _ = tcp
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nlate")
            .await;
    })
    .await;
    let send = json!({
        "target": {"scheme": "http", "host": "127.0.0.1", "port": slow.port()},
        "raw_b64": b64(&format!("GET /late HTTP/1.1\r\nHost: {slow}\r\n\r\n")),
    });
    let long_call = env.post("/send", send);

    let quiet = async {
        // The clocks start before the step that starts the limit, so that a busy machine can only
        // add to what is measured. The upper bounds tell one limit from the next.
        // Says nothing at all: gone after the head limit.
        let t = Instant::now();
        let mut silent = TcpStream::connect(env.app).await.unwrap();
        // Stops part way through a request head: gone after the idle limit.
        let mut partial = TcpStream::connect(env.app).await.unwrap();
        partial.write_all(b"GET /api/status HTT").await.unwrap();
        // Asked once, then idle: outlives the head limit, gone after the idle limit.
        let mut idle = TcpStream::connect(env.app).await.unwrap();
        idle.write_all(status.as_bytes()).await.unwrap();
        assert!(read_response(&mut idle).await.starts_with("HTTP/1.1 200"));

        read_closed(&mut silent, Duration::from_secs(5)).await;
        let gone = t.elapsed();
        assert!(
            gone >= Duration::from_secs(1) && gone < Duration::from_millis(2800),
            "{gone:?}"
        );
        let t = Instant::now();
        idle.write_all(status.as_bytes()).await.unwrap();
        assert!(read_response(&mut idle).await.starts_with("HTTP/1.1 200"));
        read_closed(&mut idle, Duration::from_secs(8)).await;
        let gone = t.elapsed();
        assert!(
            gone >= Duration::from_secs(3) && gone < Duration::from_secs(7),
            "{gone:?}"
        );
        read_closed(&mut partial, Duration::from_secs(8)).await;
    };
    let (flow, ()) = tokio::join!(long_call, quiet);
    assert_eq!(flow["status"], 200, "{flow}");

    // The event stream is still there, and still delivers.
    env.put("/intercept", json!({"enabled": true})).await;
    let next = tokio::time::timeout(Duration::from_secs(3), events.next()).await;
    assert!(matches!(next, Ok(Some(Ok(_)))), "{next:?}");
}
