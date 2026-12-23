//! Requests per second against a trivial loopback server. Ignored by default:
//! `cargo test --release --test throughput -- --ignored --nocapture`
mod common;

use common::*;
use hermaion_sender::{run_attack, AttackControl, AttackMode, Scheme, SendOptions, TrustStore};
use std::time::Instant;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Answers every request on the connection until the client closes it.
async fn answer<S: AsyncRead + AsyncWrite + Unpin>(mut s: S) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        while let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            buf.drain(..end + 4);
            let reply = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
            if s.write_all(reply).await.is_err() || s.flush().await.is_err() {
                return;
            }
        }
        match s.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

async fn server(tls: bool) -> (u16, Vec<u8>) {
    let (l, port) = listen().await;
    let (acceptor, der) = acceptor(b"http/1.1");
    tokio::spawn(async move {
        loop {
            let s = accept(&l).await;
            let _ = s.set_nodelay(true);
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                if tls {
                    if let Ok(s) = acceptor.accept(s).await {
                        answer(s).await;
                    }
                } else {
                    answer(s).await;
                }
            });
        }
    });
    (port, der)
}

async fn measure(tls: bool, concurrency: usize, count: usize, options: SendOptions) -> f64 {
    let (port, der) = server(tls).await;
    let target = if tls { https(port) } else { http(port) };
    assert_eq!(target.scheme == Scheme::Https, tls);
    let options = SendOptions {
        trust: TrustStore::system_and(vec![der]),
        ..options
    };
    let began = Instant::now();
    let mut stream = run_attack(
        target,
        "GET /§x§ HTTP/1.1\r\nHost: localhost\r\n\r\n".as_bytes(),
        AttackMode::Sniper,
        vec![(0..count).map(|i| i.to_string()).collect()],
        concurrency,
        0,
        options,
        AttackControl::new(),
    )
    .unwrap();
    while let Some(r) = stream.next().await {
        assert_eq!(r.outcome.unwrap().status, Some(200));
    }
    count as f64 / began.elapsed().as_secs_f64()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement, not a check"]
async fn requests_per_second() {
    let reusing = SendOptions {
        reuse_connections: true,
        ..options()
    };
    let variants = [("new connection", options()), ("reuse", reusing)];
    for tls in [false, true] {
        for (name, opts) in &variants {
            for concurrency in [1, 5, 50] {
                let count = if concurrency == 1 { 2000 } else { 5000 };
                // The best of three: other work on the machine only ever slows a run.
                let mut rate = 0f64;
                for _ in 0..3 {
                    rate = rate.max(measure(tls, concurrency, count, opts.clone()).await);
                }
                let scheme = if tls { "https" } else { "http" };
                println!("{scheme:5} {name:15} concurrency {concurrency:2}: {rate:8.0} req/s");
            }
        }
    }
}
