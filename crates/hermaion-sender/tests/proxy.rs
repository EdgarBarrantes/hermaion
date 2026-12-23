//! Sends through an upstream proxy, and the target host check.
mod common;

use common::*;
use hermaion_sender::{send, ErrorKind, Scheme, SendOptions, Target};
use std::time::Duration;
use tokio::io::AsyncWriteExt;

const GET: &[u8] = b"GET / HTTP/1.1\r\nHost: x\r\n\r\n";

fn through(port: u16) -> SendOptions {
    SendOptions {
        upstream_proxy: Some(format!("http://127.0.0.1:{port}")),
        ..options()
    }
}

/// Review finding 2, cases a to c: whatever the request bytes say, the proxy is only ever asked
/// for the target, and the bytes arrive inside the tunnel unedited.
#[tokio::test]
async fn finding_2_http_through_a_proxy_reaches_only_the_target() {
    let requests: [&[u8]; 4] = [
        b"GET /p?q=1 HTTP/1.1\r\nHost: in.scope.test\r\n\r\n",
        b"GET http://evil.test/ HTTP/1.1\r\nHost: evil.test\r\n\r\n",
        b"GET  /x HTTP/1.1\r\nHost: evil.test\r\n\r\n",
        b"GET /a HTTP/1.1\r\nHost: in.scope.test\r\n\r\nGET http://evil.test/ HTTP/1.1\r\nHost: evil.test\r\n\r\n",
    ];
    for request in requests {
        let (l, port) = listen().await;
        let server = tokio::spawn(async move {
            let mut s = accept(&l).await;
            let connect = read_head(&mut s).await;
            s.write_all(b"HTTP/1.1 200 ok\r\n\r\n").await.unwrap();
            let got = read_exact_len(&mut s, request.len()).await;
            s.write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                .await
                .unwrap();
            (connect, got)
        });
        let target = Target::new(Scheme::Http, "in.scope.test", 80);
        let ex = tokio::time::timeout(
            Duration::from_secs(3),
            send(&target, request, &through(port)),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(ex.status, Some(204));
        assert_eq!(&ex.request[..], request);
        let (connect, got) = server.await.unwrap();
        assert_eq!(
            connect,
            b"CONNECT in.scope.test:80 HTTP/1.1\r\nHost: in.scope.test:80\r\n\r\n"
        );
        assert_eq!(got, request);
    }
}

/// Review finding 2, case d: a host that could be read as another host is refused before
/// anything is contacted, with and without a proxy.
#[tokio::test]
async fn finding_2_ambiguous_target_hosts_are_invalid() {
    let (l, port) = listen().await;
    for host in [
        "evil.test/.scope.test",
        "user@scope.test",
        "evil.test?.scope.test",
        "evil.test#.scope.test",
        "evil.test .scope.test",
        "evil.test\t.scope.test",
        "evil.test:443 HTTP/1.1\r\nX: .scope.test",
        "evil.test\n",
        "evil.test\0.scope.test",
        "evil.test\x7f",
        "evil.test\u{a0}.scope.test",
        "",
        "[]",
    ] {
        for scheme in [Scheme::Http, Scheme::Https] {
            for http2 in [false, true] {
                for proxied in [false, true] {
                    let opts = SendOptions {
                        http2,
                        upstream_proxy: proxied.then(|| format!("127.0.0.1:{port}")),
                        ..options()
                    };
                    let target = Target::new(scheme, host, port);
                    let err = send(&target, GET, &opts).await.unwrap_err();
                    assert_eq!(err.kind, ErrorKind::Invalid, "{host:?}: {err}");
                    assert!(err.partial.request.is_empty());
                }
            }
        }
    }
    let contacted = tokio::time::timeout(Duration::from_millis(50), l.accept()).await;
    assert!(contacted.is_err(), "nothing may be contacted");
}

#[tokio::test]
async fn finding_2_proxy_refusing_connect_to_the_port_is_a_clear_error() {
    let (port, _rx) = scripted(
        1,
        vec![b"HTTP/1.1 403 Forbidden\r\n\r\n".to_vec()],
        After::Hold,
    )
    .await;
    let target = Target::new(Scheme::Http, "lab.invalid", 8080);
    let err = send(&target, GET, &through(port)).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Connect);
    for part in [
        "refused CONNECT",
        "lab.invalid:8080",
        "403 Forbidden",
        "443",
    ] {
        assert!(err.message.contains(part), "{part}: {}", err.message);
    }
    assert!(err.partial.request.is_empty());
}

/// Review finding 13: a server that speaks first may have its bytes in the same packet as the
/// proxy's reply.
#[tokio::test]
async fn finding_13_bytes_right_after_the_connect_reply_belong_to_the_tunnel() {
    // h2 with prior knowledge: a SETTINGS frame, its ACK, and a 204 on stream 1.
    let (l, port) = listen().await;
    tokio::spawn(async move {
        let mut s = accept(&l).await;
        read_head(&mut s).await;
        let mut first = b"HTTP/1.1 200 ok\r\n\r\n".to_vec();
        first.extend_from_slice(&[0, 0, 0, 4, 0, 0, 0, 0, 0]);
        s.write_all(&first).await.unwrap();
        read_exact_len(&mut s, b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".len()).await;
        s.write_all(&[0, 0, 0, 4, 1, 0, 0, 0, 0]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        s.write_all(&[0, 0, 1, 1, 5, 0, 0, 0, 1, 0x89])
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    });
    let opts = SendOptions {
        http2: true,
        ..through(port)
    };
    let target = Target::new(Scheme::Http, "x.test", 80);
    let ex = send(&target, GET, &opts).await.unwrap();
    assert_eq!(ex.status, Some(204));

    // The same over HTTP/1.1.
    let (l, port) = listen().await;
    tokio::spawn(async move {
        let mut s = accept(&l).await;
        read_head(&mut s).await;
        s.write_all(b"HTTP/1.1 200 ok\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    });
    let ex = send(&target, GET, &through(port)).await.unwrap();
    assert_eq!(&ex.body[..], b"hi");
}
