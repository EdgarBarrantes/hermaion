//! Connecting to an address the caller resolved, and start times.
mod common;

use common::*;
use hermaion_sender::{
    run_attack, send, AttackControl, AttackMode, ErrorKind, Scheme, SendOptions, Target, TrustStore,
};
use std::net::SocketAddr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncWriteExt;

const OK: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n";
/// A name that never resolves.
const NAME: &str = "pinned.invalid";

fn local(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

#[tokio::test]
async fn the_pinned_address_is_used_and_the_host_line_left_alone() {
    let request = b"GET / HTTP/1.1\r\nHost: as.written\r\n\r\n";
    let (port, got) = scripted(request.len(), vec![OK.to_vec()], After::Close).await;
    let target = Target::new(Scheme::Http, NAME, port);
    let opts = SendOptions {
        connect_to: vec![local(port)],
        ..options()
    };
    let ex = send(&target, request, &opts).await.unwrap();
    assert_eq!(ex.remote_addr, Some(local(port).to_string()));
    assert_eq!(got.await.unwrap(), request);
}

#[tokio::test]
async fn the_name_is_still_used_for_sni() {
    let (l, port) = listen().await;
    let (acceptor, der) = acceptor(b"http/1.1");
    let server = tokio::spawn(async move {
        let mut s = acceptor.accept(accept(&l).await).await.unwrap();
        read_head(&mut s).await;
        s.write_all(OK).await.unwrap();
        s.flush().await.unwrap();
        s.get_ref().1.server_name().map(str::to_string)
    });
    // The certificate is for "localhost"; the address says nothing about the name.
    let opts = SendOptions {
        connect_to: vec![local(port)],
        verify_tls: true,
        trust: TrustStore::only(vec![der]),
        ..options()
    };
    let ex = send(&https(port), b"GET / HTTP/1.1\r\n\r\n", &opts)
        .await
        .unwrap();
    assert!(ex.tls.unwrap().verified);
    assert_eq!(server.await.unwrap().as_deref(), Some("localhost"));
}

#[tokio::test]
async fn pinned_addresses_are_tried_in_order_and_must_have_the_port() {
    let (closed, dead) = listen().await;
    drop(closed);
    let (port, _got) = scripted(1, vec![OK.to_vec()], After::Hold).await;
    let target = Target::new(Scheme::Http, NAME, port);
    let opts = |connect_to| SendOptions {
        connect_to,
        ..options()
    };
    let wrong = send(&target, b"GET / HTTP/1.1\r\n\r\n", &opts(vec![local(dead)])).await;
    let error = wrong.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid, "{error}");

    let v6: SocketAddr = format!("[::1]:{port}").parse().unwrap();
    let ex = send(
        &target,
        b"GET / HTTP/1.1\r\n\r\n",
        &opts(vec![v6, local(port)]),
    )
    .await
    .unwrap();
    assert_eq!(ex.remote_addr, Some(local(port).to_string()));
}

#[tokio::test]
async fn through_a_proxy_the_name_goes_in_connect() {
    let connect = format!("CONNECT {NAME}:81 HTTP/1.1\r\nHost: {NAME}:81\r\n\r\n");
    let (l, proxy_port) = listen().await;
    let proxy = tokio::spawn(async move {
        let mut s = accept(&l).await;
        let head = read_head(&mut s).await;
        s.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
        read_head(&mut s).await;
        s.write_all(OK).await.unwrap();
        head
    });
    let opts = SendOptions {
        upstream_proxy: Some(format!("proxy.invalid:{proxy_port}")),
        proxy_connect_to: vec![local(proxy_port)],
        // The target's pin does not apply: the proxy resolves the target.
        connect_to: vec![local(81)],
        ..options()
    };
    let target = Target::new(Scheme::Http, NAME, 81);
    send(&target, b"GET / HTTP/1.1\r\n\r\n", &opts)
        .await
        .unwrap();
    assert_eq!(proxy.await.unwrap(), connect.as_bytes());
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

#[tokio::test]
async fn results_carry_their_start_time_and_the_delay_holds() {
    for reuse_connections in [false, true] {
        let (l, port) = listen().await;
        tokio::spawn(async move {
            loop {
                let mut s = accept(&l).await;
                tokio::spawn(async move {
                    while !read_head(&mut s).await.is_empty() {
                        if s.write_all(OK).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        // The best of three: a task that is scheduled late shortens the gap after it.
        let mut spaced = false;
        for _ in 0..3 {
            let before = now_ms();
            let mut stream = run_attack(
                http(port),
                "GET /§§ HTTP/1.1\r\n\r\n".as_bytes(),
                AttackMode::Sniper,
                vec![(0..6).map(|i| i.to_string()).collect()],
                5,
                30,
                SendOptions {
                    reuse_connections,
                    ..options()
                },
                AttackControl::new(),
            )
            .unwrap();
            let mut starts = Vec::new();
            while let Some(r) = stream.next().await {
                assert_eq!(r.started_ms, r.outcome.unwrap().timings.started_ms);
                starts.push(r.started_ms);
            }
            let after = now_ms();
            assert!(before <= starts[0] && starts[5] <= after, "{starts:?}");
            // Whole milliseconds, so a gap of 30 may read as 29, and less if a task is late.
            spaced |= starts.windows(2).all(|w| w[1] - w[0] >= 20);
            if spaced {
                break;
            }
        }
        assert!(spaced, "reuse {reuse_connections}");
    }
}

#[tokio::test]
async fn a_failed_send_has_a_start_time_too() {
    let (l, port) = listen().await;
    drop(l);
    let before = now_ms();
    let error = send(&http(port), b"GET / HTTP/1.1\r\n\r\n", &options())
        .await
        .unwrap_err();
    let started = error.partial.timings.started_ms;
    assert!(before <= started && started <= now_ms());
    tokio::time::sleep(Duration::from_millis(1)).await;
}
