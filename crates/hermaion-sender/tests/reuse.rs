//! Connection reuse in attacks: when it happens, when it must not, and the retry.
mod common;

use common::*;
use hermaion_sender::{
    run_attack, send, AttackControl, AttackMode, AttackResult, ErrorKind, SendOptions, Target,
    TrustStore,
};
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// What the server does with one request.
#[derive(Clone)]
enum Do {
    /// Write this and keep the connection open.
    Keep(Vec<u8>),
    /// Write this and close.
    Close(Vec<u8>),
    /// Write the first, and the second 40 ms later.
    Late(Vec<u8>, Vec<u8>),
    /// Read the request and then nothing.
    Hold,
}

fn ok(body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// `(connection, request on it, request bytes)`, both numbers from 1.
type Script = dyn Fn(usize, usize, &[u8]) -> Do + Send + Sync;

#[derive(Default)]
struct Seen {
    connections: AtomicUsize,
    requests: Mutex<Vec<Vec<u8>>>,
}

impl Seen {
    fn connections(&self) -> usize {
        self.connections.load(SeqCst)
    }
}

/// Takes each read that holds the end of a head as one request (the client sends one at a time).
async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    mut s: S,
    connection: usize,
    seen: Arc<Seen>,
    script: Arc<Script>,
) {
    let mut chunk = vec![0; 64 * 1024];
    let mut got = Vec::new();
    let mut count = 0;
    loop {
        match s.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => got.extend_from_slice(&chunk[..n]),
        }
        if !got.windows(2).any(|w| w == b"\n\n") && !got.windows(4).any(|w| w == b"\r\n\r\n") {
            continue;
        }
        count += 1;
        let request = std::mem::take(&mut got);
        let what = script(connection, count, &request);
        seen.requests.lock().unwrap().push(request);
        let (first, then, close) = match what {
            Do::Keep(a) => (a, None, false),
            Do::Close(a) => (a, None, true),
            Do::Late(a, b) => (a, Some(b), false),
            Do::Hold => continue,
        };
        if s.write_all(&first).await.is_err() || s.flush().await.is_err() {
            return;
        }
        if let Some(then) = then {
            tokio::time::sleep(Duration::from_millis(40)).await;
            let _ = s.write_all(&then).await;
            let _ = s.flush().await;
        }
        if close {
            let _ = s.shutdown().await;
            return;
        }
    }
}

async fn server(
    tls: bool,
    script: impl Fn(usize, usize, &[u8]) -> Do + Send + Sync + 'static,
) -> (Target, Arc<Seen>, Vec<u8>) {
    let (l, port) = listen().await;
    let (acceptor, der) = acceptor(b"http/1.1");
    let seen = Arc::new(Seen::default());
    let script: Arc<Script> = Arc::new(script);
    let shared = seen.clone();
    tokio::spawn(async move {
        loop {
            let s = accept(&l).await;
            let _ = s.set_nodelay(true);
            let n = shared.connections.fetch_add(1, SeqCst) + 1;
            let (seen, script, acceptor) = (shared.clone(), script.clone(), acceptor.clone());
            tokio::spawn(async move {
                if tls {
                    if let Ok(s) = acceptor.accept(s).await {
                        serve(s, n, seen, script).await;
                    }
                } else {
                    serve(s, n, seen, script).await;
                }
            });
        }
    });
    let target = if tls { https(port) } else { http(port) };
    (target, seen, der)
}

fn reusing() -> SendOptions {
    SendOptions {
        reuse_connections: true,
        ..options()
    }
}

/// Runs `count` requests made from `template`, which has one `§§` position taking 0, 1, 2...
async fn attack(
    target: &Target,
    template: &str,
    count: usize,
    concurrency: usize,
    delay_ms: u64,
    options: SendOptions,
) -> Vec<AttackResult> {
    let mut stream = run_attack(
        target.clone(),
        template.as_bytes(),
        AttackMode::Sniper,
        vec![(0..count).map(|i| i.to_string()).collect()],
        concurrency,
        delay_ms,
        options,
        AttackControl::new(),
    )
    .unwrap();
    let mut results = Vec::new();
    while let Some(r) = stream.next().await {
        results.push(r);
    }
    assert_eq!(results.len(), count);
    results
}

const GET: &str = "GET /§§ HTTP/1.1\r\nHost: a\r\n\r\n";

fn reused(results: &[AttackResult]) -> Vec<bool> {
    results
        .iter()
        .map(|r| match &r.outcome {
            Ok(ex) => ex.reused,
            Err(e) => e.partial.reused,
        })
        .collect()
}

#[tokio::test]
async fn one_connection_serves_an_attack_and_the_bytes_are_untouched() {
    for tls in [false, true] {
        let (target, seen, der) = server(tls, |_, _, _| Do::Keep(ok("hi"))).await;
        let opts = SendOptions {
            trust: TrustStore::only(vec![der]),
            verify_tls: true,
            ..reusing()
        };
        let results = attack(&target, GET, 5, 1, 0, opts).await;
        assert_eq!(seen.connections(), 1, "tls {tls}");
        assert_eq!(reused(&results), [false, true, true, true, true]);
        for r in &results {
            let ex = r.outcome.as_ref().unwrap();
            assert_eq!(&ex.body[..], b"hi");
            assert!(!ex.retried);
            assert_eq!(ex.timings.connect_ms.is_none(), ex.reused);
            assert_eq!(ex.tls.is_some(), tls);
            assert!(ex.tls.as_ref().is_none_or(|t| t.verified));
            assert!(ex.remote_addr.is_some());
        }
        let got = seen.requests.lock().unwrap();
        for (n, request) in got.iter().enumerate() {
            assert_eq!(
                request,
                format!("GET /{n} HTTP/1.1\r\nHost: a\r\n\r\n").as_bytes()
            );
        }
    }
}

#[tokio::test]
async fn reuse_is_off_by_default_and_for_single_sends() {
    let (target, seen, _) = server(false, |_, _, _| Do::Keep(ok(""))).await;
    let results = attack(&target, GET, 3, 1, 0, options()).await;
    assert_eq!(reused(&results), [false; 3]);
    assert_eq!(seen.connections(), 3);
    for _ in 0..2 {
        let ex = send(&target, b"GET / HTTP/1.1\r\n\r\n", &reusing()).await;
        assert!(!ex.unwrap().reused);
    }
    assert_eq!(seen.connections(), 5);
}

#[tokio::test]
async fn kept_connections_never_outnumber_the_workers() {
    let (target, seen, _) = server(false, |_, _, _| Do::Keep(ok(""))).await;
    let results = attack(&target, GET, 500, 7, 0, reusing()).await;
    assert!(results.iter().all(|r| r.outcome.is_ok()));
    assert!(seen.connections() <= 7, "{}", seen.connections());
}

#[tokio::test]
async fn a_chunked_response_and_a_chunked_request_allow_reuse() {
    let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhi\r\n0\r\n\r\n";
    let (target, seen, _) = server(false, move |_, _, _| Do::Keep(chunked.to_vec())).await;
    let template = "POST /§§ HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n";
    let results = attack(&target, template, 3, 1, 0, reusing()).await;
    assert_eq!(seen.connections(), 1);
    for r in results {
        assert_eq!(&r.outcome.unwrap().body[..], b"hi");
    }
}

/// Three requests with a response after which the connection must not be used again, though the
/// server leaves it open.
async fn never_reused_after_response(response: Do, opts: SendOptions, delay_ms: u64) {
    for tls in [false, true] {
        let reply = response.clone();
        let (target, seen, der) = server(tls, move |_, _, _| reply.clone()).await;
        let opts = SendOptions {
            trust: TrustStore::only(vec![der]),
            ..opts.clone()
        };
        let results = attack(&target, GET, 3, 1, delay_ms, opts).await;
        assert_eq!(seen.connections(), 3, "tls {tls}");
        assert_eq!(reused(&results), [false; 3]);
        for r in &results {
            let ex = r.outcome.as_ref().expect("every response is readable");
            assert!(!ex.retried);
        }
    }
}

macro_rules! unsafe_response {
    ($name:ident, $response:expr) => {
        unsafe_response!($name, $response, reusing(), 0);
    };
    ($name:ident, $response:expr, $options:expr, $delay:expr) => {
        #[tokio::test]
        async fn $name() {
            never_reused_after_response($response, $options, $delay).await;
        }
    };
}

fn keep(response: &str) -> Do {
    Do::Keep(response.as_bytes().to_vec())
}

fn close(response: &str) -> Do {
    Do::Close(response.as_bytes().to_vec())
}

unsafe_response!(
    not_after_a_read_to_close_body,
    close("HTTP/1.1 200 OK\r\n\r\nhi")
);
unsafe_response!(
    not_after_connection_close_in_the_response,
    keep("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
);
unsafe_response!(
    not_after_bytes_past_the_response,
    keep("HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nabc")
);
unsafe_response!(
    not_after_bytes_that_arrive_later,
    Do::Late(
        ok("a"),
        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nevil".to_vec()
    ),
    reusing(),
    // Long after the late bytes, even where a handshake is slow.
    600
);
unsafe_response!(
    not_after_a_body_cut_by_the_cap,
    keep("HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n0123456789"),
    SendOptions {
        max_body: 4,
        ..reusing()
    },
    0
);
unsafe_response!(
    not_after_an_http_10_response,
    keep("HTTP/1.0 200 OK\r\nConnection: keep-alive\r\nContent-Length: 0\r\n\r\n")
);
unsafe_response!(
    not_after_both_lengths_in_the_response,
    keep("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n")
);
unsafe_response!(
    not_after_a_repeated_length_in_the_response,
    keep("HTTP/1.1 200 OK\r\nContent-Length: 0\r\nContent-Length: 0\r\n\r\n")
);
unsafe_response!(
    not_after_bare_line_feeds_in_the_response_head,
    keep("HTTP/1.1 200 OK\nContent-Length: 0\n\n")
);
unsafe_response!(
    not_after_bare_line_feeds_in_the_chunks,
    keep("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\nhi\n0\n\n")
);
unsafe_response!(
    not_after_a_204,
    keep("HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n")
);
unsafe_response!(
    not_after_a_304,
    keep("HTTP/1.1 304 Not Modified\r\nContent-Length: 9\r\n\r\n")
);
unsafe_response!(
    not_after_an_interim_response,
    keep("HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
);
unsafe_response!(
    not_after_a_400,
    keep("HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
);
unsafe_response!(
    not_after_the_idle_limit,
    keep("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"),
    SendOptions {
        reuse_max_idle: Duration::from_millis(30),
        ..reusing()
    },
    600
);

/// A good response each time; the request is the doubtful part.
async fn never_reused_for_request(template: &str, update: bool) {
    let (target, seen, _) = server(false, |_, _, _| Do::Keep(ok(""))).await;
    let opts = SendOptions {
        update_content_length: update,
        ..reusing()
    };
    let results = attack(&target, template, 3, 1, 0, opts).await;
    assert_eq!(seen.connections(), 3, "{template:?}");
    assert_eq!(reused(&results), [false; 3]);
    assert!(results.iter().all(|r| r.outcome.is_ok()));
}

macro_rules! unsafe_request {
    ($name:ident, $template:expr) => {
        #[tokio::test]
        async fn $name() {
            never_reused_for_request($template, false).await;
        }
    };
}

unsafe_request!(
    not_with_connection_close_in_the_request,
    "GET /§§ HTTP/1.1\r\nConnection: close\r\n\r\n"
);
unsafe_request!(
    not_with_both_lengths,
    "POST /§§ HTTP/1.1\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"
);
unsafe_request!(
    not_with_a_repeated_length,
    "POST /§§ HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\na"
);
unsafe_request!(
    not_with_a_malformed_length,
    "POST /§§ HTTP/1.1\r\nContent-Length: +1\r\n\r\na"
);
unsafe_request!(
    not_with_a_length_that_is_short,
    "POST /§§ HTTP/1.1\r\nContent-Length: 1\r\n\r\nabc"
);
unsafe_request!(
    not_with_an_obfuscated_transfer_encoding,
    "POST /§§ HTTP/1.1\r\nTransfer-Encoding : chunked\r\n\r\n0\r\n\r\n"
);
unsafe_request!(not_with_bare_line_feeds, "GET /§§ HTTP/1.1\nHost: a\n\n");
unsafe_request!(not_with_http_10, "GET /§§ HTTP/1.0\r\n\r\n");
unsafe_request!(not_with_head, "HEAD /§§ HTTP/1.1\r\n\r\n");
unsafe_request!(
    not_with_a_request_inside_the_body,
    "POST /§§ HTTP/1.1\r\nContent-Length: 18\r\n\r\nGET /x HTTP/1.1\r\n\r"
);

/// One ambiguous request among plain ones neither takes the kept connection nor leaves one.
#[tokio::test]
async fn an_ambiguous_request_in_the_middle_is_kept_apart() {
    let (target, _, _) = server(false, |connection, request, _| {
        Do::Keep(ok(&format!("{connection}.{request}")))
    })
    .await;
    let mut stream = run_attack(
        target,
        "GET /x HTTP/1.1\r\n§h§\r\n\r\n".as_bytes(),
        AttackMode::Sniper,
        vec![["A: 1", "A: 2", "Connection: close", "A: 4"]
            .map(String::from)
            .to_vec()],
        1,
        0,
        reusing(),
        AttackControl::new(),
    )
    .unwrap();
    let mut bodies = Vec::new();
    while let Some(r) = stream.next().await {
        bodies.push(String::from_utf8(r.outcome.unwrap().body.to_vec()).unwrap());
    }
    assert_eq!(bodies, ["1.1", "1.2", "2.1", "1.3"]);
}

/// The first connection answers once, then closes on the next request without a word.
#[tokio::test]
async fn a_dead_kept_connection_is_retried_once() {
    for tls in [false, true] {
        let (target, seen, der) = server(tls, |connection, request, _| {
            if connection == 1 && request == 2 {
                Do::Close(Vec::new())
            } else {
                Do::Keep(ok("fine"))
            }
        })
        .await;
        let opts = SendOptions {
            trust: TrustStore::only(vec![der]),
            ..reusing()
        };
        let results = attack(&target, GET, 3, 1, 0, opts).await;
        assert_eq!(seen.connections(), 2);
        let second = results[1].outcome.as_ref().unwrap();
        assert!(second.retried && !second.reused);
        assert!(second.timings.connect_ms.is_some());
        assert_eq!(&second.body[..], b"fine");
        assert!(second.request.starts_with(b"GET /1 "));
        assert!(results[2].outcome.as_ref().unwrap().reused);
        // Seen twice: the attempt that was dropped and the retry.
        assert_eq!(seen.requests.lock().unwrap().len(), 4);
    }
}

#[tokio::test]
async fn the_retry_is_the_only_one() {
    let (target, seen, _) = server(false, |connection, request, _| {
        if connection == 1 && request == 1 {
            Do::Keep(ok(""))
        } else {
            Do::Close(Vec::new())
        }
    })
    .await;
    let results = attack(&target, GET, 2, 1, 0, reusing()).await;
    let error = results[1].outcome.as_ref().unwrap_err();
    assert_eq!(error.kind, ErrorKind::Reset);
    assert!(error.partial.retried && !error.partial.reused);
    assert_eq!(seen.connections(), 2);
}

#[tokio::test]
async fn a_new_connection_that_fails_is_not_retried() {
    let (target, seen, _) = server(false, |_, _, _| Do::Close(Vec::new())).await;
    let results = attack(&target, GET, 2, 1, 0, reusing()).await;
    for r in results {
        assert!(!r.outcome.unwrap_err().partial.retried);
    }
    assert_eq!(seen.connections(), 2);
}

#[tokio::test]
async fn no_retry_once_a_byte_of_a_response_came() {
    let (target, seen, _) = server(false, |_, request, _| match request {
        1 => Do::Keep(ok("")),
        _ => Do::Close(b"H".to_vec()),
    })
    .await;
    let results = attack(&target, GET, 2, 1, 0, reusing()).await;
    let error = results[1].outcome.as_ref().unwrap_err();
    assert!(error.partial.reused && !error.partial.retried, "{error}");
    assert_eq!(&error.partial.head[..], b"H");
    assert_eq!(seen.connections(), 1);
}

#[tokio::test]
async fn no_retry_after_a_timeout() {
    let (target, seen, _) = server(false, |_, request, _| match request {
        1 => Do::Keep(ok("")),
        _ => Do::Hold,
    })
    .await;
    let opts = SendOptions {
        total_timeout: Duration::from_millis(300),
        ..reusing()
    };
    let results = attack(&target, GET, 2, 1, 0, opts).await;
    let error = results[1].outcome.as_ref().unwrap_err();
    assert_eq!(error.kind, ErrorKind::Timeout);
    assert!(error.partial.reused && !error.partial.retried);
    assert_eq!(seen.connections(), 1);
}

/// A close that is already there is noticed before anything is written, so nothing is sent
/// twice.
#[tokio::test]
async fn a_connection_closed_while_idle_is_dropped_unused() {
    let (target, seen, _) = server(false, |_, _, _| Do::Close(ok(""))).await;
    let results = attack(&target, GET, 3, 1, 50, reusing()).await;
    for r in results {
        let ex = r.outcome.unwrap();
        assert!(!ex.reused && !ex.retried);
    }
    assert_eq!(seen.requests.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn a_pause_closes_the_kept_connections() {
    let (target, seen, _) = server(false, |_, _, _| Do::Keep(ok(""))).await;
    let control = AttackControl::new();
    let mut stream = run_attack(
        target,
        GET.as_bytes(),
        AttackMode::Sniper,
        vec![vec!["a".into(), "b".into()]],
        1,
        100,
        reusing(),
        control.clone(),
    )
    .unwrap();
    stream.next().await.unwrap();
    control.pause();
    tokio::time::sleep(Duration::from_millis(150)).await;
    control.resume();
    assert!(!stream.next().await.unwrap().outcome.unwrap().reused);
    assert_eq!(seen.connections(), 2);
}

/// 50 workers; replies come back in another order than asked, and some connections are closed
/// under the client in each of several ways. Every response must be the one to its request.
#[tokio::test(flavor = "multi_thread")]
async fn responses_are_never_given_to_another_request() {
    for tls in [false, true] {
        let asked = Arc::new(Mutex::new(HashSet::new()));
        let (l, port) = listen().await;
        let (acceptor, der) = acceptor(b"http/1.1");
        let connections = Arc::new(AtomicUsize::new(0));
        let counted = connections.clone();
        tokio::spawn(async move {
            loop {
                let s = accept(&l).await;
                let _ = s.set_nodelay(true);
                counted.fetch_add(1, SeqCst);
                let (asked, acceptor) = (asked.clone(), acceptor.clone());
                tokio::spawn(async move {
                    if tls {
                        if let Ok(s) = acceptor.accept(s).await {
                            jumbled(s, asked).await;
                        }
                    } else {
                        jumbled(s, asked).await;
                    }
                });
            }
        });
        let target = if tls { https(port) } else { http(port) };
        let count = 1500;
        let opts = SendOptions {
            trust: TrustStore::only(vec![der]),
            total_timeout: Duration::from_secs(30),
            ..reusing()
        };
        let results = attack(&target, GET, count, 50, 0, opts).await;
        let (mut reused, mut retried) = (0, 0);
        for (i, r) in results.iter().enumerate() {
            assert_eq!(r.n as usize, i + 1);
            match &r.outcome {
                Ok(ex) => {
                    assert_eq!(&ex.body[..], i.to_string().as_bytes(), "request {i}");
                    assert!(ex.request.starts_with(format!("GET /{i} ").as_bytes()));
                    reused += usize::from(ex.reused);
                    retried += usize::from(ex.retried);
                }
                // Only the ones the server cut in the middle of the response.
                Err(e) => assert_eq!(i % 41, 7, "request {i}: {e}"),
            }
            if i % 41 == 7 {
                assert!(r.outcome.is_err());
            }
        }
        println!("tls {tls}: {reused} reused, {retried} retried, {connections:?} connections");
        assert!(reused > count / 3, "{reused}");
        assert!(retried > 0);
    }
}

async fn jumbled<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, asked: Arc<Mutex<HashSet<usize>>>) {
    for served in 0.. {
        let head = read_request(&mut s).await;
        if head.is_empty() {
            return;
        }
        let text = String::from_utf8(head).unwrap();
        let n: usize = text.split(['/', ' ']).nth(2).unwrap().parse().unwrap();
        let first_time = asked.lock().unwrap().insert(n);
        tokio::time::sleep(Duration::from_millis((n * 7 % 13) as u64)).await;
        // Drop a kept connection without an answer, but answer when asked again. (A new one
        // would be an honest failure: it is not retried.)
        if first_time && served > 0 && n % 29 == 3 {
            return;
        }
        let body = n.to_string();
        let close = if n % 31 == 5 {
            "Connection: close\r\n"
        } else {
            ""
        };
        let reply = format!(
            "HTTP/1.1 200 OK\r\n{close}Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let cut = if n % 41 == 7 {
            reply.len() - 1
        } else {
            reply.len()
        };
        if s.write_all(&reply.as_bytes()[..cut]).await.is_err() || s.flush().await.is_err() {
            return;
        }
        // Closing without saying so: after the answer, or in the middle of it.
        if cut < reply.len() || n % 17 == 2 || !close.is_empty() {
            let _ = s.shutdown().await;
            return;
        }
    }
}

async fn read_request<S: AsyncRead + Unpin>(s: &mut S) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut byte = [0u8];
    while !buf.ends_with(b"\r\n\r\n") {
        match s.read(&mut byte).await {
            Ok(1) => buf.push(byte[0]),
            _ => return Vec::new(),
        }
    }
    buf
}
