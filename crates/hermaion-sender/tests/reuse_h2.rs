//! Connection reuse over HTTP/2: one connection per worker, a new stream per request.
mod common;

use bytes::Bytes;
use common::*;
use hermaion_sender::{run_attack, AttackControl, AttackMode, AttackResult, SendOptions, Target};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::Duration;

/// Echoes the path and the request body. After `per_connection` requests the connection says
/// goodbye.
async fn server(tls: bool, per_connection: usize) -> (Target, Arc<AtomicUsize>) {
    let (l, port) = listen().await;
    let (acceptor, _) = acceptor(b"h2");
    let connections = Arc::new(AtomicUsize::new(0));
    let counted = connections.clone();
    tokio::spawn(async move {
        loop {
            let s = accept(&l).await;
            counted.fetch_add(1, SeqCst);
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                if tls {
                    if let Ok(s) = acceptor.accept(s).await {
                        serve(s, per_connection).await;
                    }
                } else {
                    serve(s, per_connection).await;
                }
            });
        }
    });
    let target = if tls { https(port) } else { http(port) };
    (target, connections)
}

async fn serve<S>(s: S, per_connection: usize)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let Ok(mut h2) = h2::server::handshake(s).await else {
        return;
    };
    let mut count = 0;
    while let Some(Ok((request, mut respond))) = h2.accept().await {
        count += 1;
        if count == per_connection {
            h2.graceful_shutdown();
        }
        tokio::spawn(async move {
            let path = request.uri().path().to_string();
            let mut reply = path.into_bytes();
            let mut body = request.into_body();
            while let Some(Ok(chunk)) = body.data().await {
                let _ = body.flow_control().release_capacity(chunk.len());
                reply.extend_from_slice(&chunk);
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
            let mut out = respond
                .send_response(http::Response::new(()), false)
                .unwrap();
            let _ = out.send_data(Bytes::from(reply), true);
        });
    }
}

fn reusing() -> SendOptions {
    SendOptions {
        http2: true,
        reuse_connections: true,
        ..options()
    }
}

async fn attack(
    target: Target,
    template: &str,
    count: usize,
    concurrency: usize,
    options: SendOptions,
) -> Vec<AttackResult> {
    let mut stream = run_attack(
        target,
        template.as_bytes(),
        AttackMode::Sniper,
        vec![(0..count).map(|i| i.to_string()).collect()],
        concurrency,
        0,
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

const POST: &str = "POST /§§ HTTP/1.1\r\nHost: localhost\r\nContent-Length: 4\r\n\r\nbody";

#[tokio::test]
async fn streams_share_a_connection_and_keep_their_own_bodies() {
    for tls in [false, true] {
        let (target, connections) = server(tls, usize::MAX).await;
        let results = attack(target, POST, 40, 1, reusing()).await;
        assert_eq!(connections.load(SeqCst), 1, "tls {tls}");
        for (i, r) in results.iter().enumerate() {
            let ex = r.outcome.as_ref().unwrap();
            assert_eq!(&ex.body[..], format!("/{i}body").as_bytes());
            assert_eq!(ex.reused, i > 0);
            assert!(ex.request.ends_with(b"\r\n\r\nbody"), "{:?}", ex.request);
        }
    }
}

#[tokio::test]
async fn one_connection_per_worker_and_a_goodbye_is_survived() {
    let (target, connections) = server(false, usize::MAX).await;
    let results = attack(target, POST, 100, 5, reusing()).await;
    assert!(connections.load(SeqCst) <= 5);
    assert!(results.iter().all(|r| r.outcome.is_ok()));

    let (target, connections) = server(true, 7).await;
    let results = attack(target, POST, 100, 20, reusing()).await;
    for (i, r) in results.iter().enumerate() {
        let ex = r.outcome.as_ref().unwrap();
        assert_eq!(&ex.body[..], format!("/{i}body").as_bytes());
    }
    assert!(connections.load(SeqCst) >= 100 / 7);
}

#[tokio::test]
async fn ambiguous_truncated_and_unreused_requests_get_new_connections() {
    let cases = [
        (
            "POST /§§ HTTP/2\r\nHost: localhost\r\nContent-Length: 04\r\n\r\nbody",
            reusing(),
        ),
        (
            POST,
            SendOptions {
                max_body: 2,
                ..reusing()
            },
        ),
        (
            POST,
            SendOptions {
                reuse_connections: false,
                ..reusing()
            },
        ),
    ];
    for (template, opts) in cases {
        let (target, connections) = server(false, usize::MAX).await;
        let results = attack(target, template, 3, 1, opts).await;
        assert_eq!(connections.load(SeqCst), 3, "{template:?}");
        for r in results {
            assert!(!r.outcome.unwrap().reused);
        }
    }
}
