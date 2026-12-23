mod common;

use bytes::Bytes;
use common::*;
use hermaion_sender::{send, ErrorKind, Exchange, SendOptions};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::oneshot;

struct Seen {
    method: String,
    uri: String,
    headers: http::HeaderMap,
    body: Vec<u8>,
}

/// Serves one stream and reports what arrived.
async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    io: S,
    reply: Vec<u8>,
    tx: oneshot::Sender<Seen>,
) {
    let mut conn = h2::server::handshake(io).await.unwrap();
    let mut tx = Some(tx);
    while let Some(Ok((request, mut respond))) = conn.accept().await {
        let tx = tx.take().unwrap();
        let reply = reply.clone();
        tokio::spawn(async move {
            let (parts, mut stream) = request.into_parts();
            let mut body = Vec::new();
            while let Some(chunk) = stream.data().await {
                let chunk = chunk.unwrap();
                let _ = stream.flow_control().release_capacity(chunk.len());
                body.extend_from_slice(&chunk);
            }
            let _ = tx.send(Seen {
                method: parts.method.to_string(),
                uri: parts.uri.to_string(),
                headers: parts.headers,
                body,
            });
            let response = http::Response::builder()
                .status(418)
                .header("X-Lab", "one")
                .header("x-lab", "two")
                .body(())
                .unwrap();
            let mut out = respond.send_response(response, false).unwrap();
            out.send_data(Bytes::from(reply), true).unwrap();
        });
    }
}

const REQUEST: &[u8] = b"POST /p?a=1 HTTP/1.1\r\nHost: lab.test\r\nConnection: keep-alive, X-Hop\r\n\
X-Hop: 1\r\nKeep-Alive: 5\r\nTransfer-Encoding: chunked\r\nTE: gzip\r\nX-Two: a\r\nX-Two: b\r\n\r\nbody";

async fn tls_round(reply: Vec<u8>, opts: SendOptions) -> (Exchange, Seen) {
    let (tls, _) = acceptor(b"h2");
    let (l, port) = listen().await;
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let io = tls.accept(accept(&l).await).await.unwrap();
        serve(io, reply, tx).await;
    });
    let ex = send(&https(port), REQUEST, &opts).await.unwrap();
    (ex, rx.await.unwrap())
}

fn h2_options() -> SendOptions {
    SendOptions {
        http2: true,
        ..options()
    }
}

#[tokio::test]
async fn round_trip_over_tls() {
    let (ex, seen) = tls_round(b"teapot".to_vec(), h2_options()).await;
    assert_eq!(seen.method, "POST");
    assert_eq!(seen.uri, "https://lab.test/p?a=1");
    assert_eq!(seen.body, b"body");
    for gone in [
        "host",
        "connection",
        "x-hop",
        "keep-alive",
        "transfer-encoding",
        "te",
    ] {
        assert!(!seen.headers.contains_key(gone), "{gone}");
    }
    assert_eq!(seen.headers.get_all("x-two").iter().count(), 2);

    assert_eq!(ex.status, Some(418));
    assert!(ex.head.starts_with(b"HTTP/2 418\r\n"));
    let head = String::from_utf8(ex.head.to_vec()).unwrap();
    assert!(head.contains("x-lab: one\r\nx-lab: two\r\n") && head.ends_with("\r\n\r\n"));
    assert_eq!(&ex.body[..], b"teapot");
    assert_eq!(
        &ex.request[..],
        b"POST /p?a=1 HTTP/2\r\nHost: lab.test\r\nx-two: a\r\nx-two: b\r\n\r\nbody"
    );
    assert_eq!(ex.tls.unwrap().version, "TLSv1.3");
}

#[tokio::test]
async fn large_body_is_capped_and_drained() {
    let opts = SendOptions {
        max_body: 1000,
        ..h2_options()
    };
    let (ex, _) = tls_round(vec![7; 500_000], opts).await;
    assert_eq!(ex.body.len(), 1000);
    assert!(ex.truncated);
    assert_eq!(ex.body_bytes_seen, 500_000);
}

#[tokio::test]
async fn prior_knowledge_over_plain_http() {
    let (l, port) = listen().await;
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move { serve(accept(&l).await, b"ok".to_vec(), tx).await });
    let ex = send(&http(port), b"GET / HTTP/2\r\n\r\n", &h2_options())
        .await
        .unwrap();
    assert_eq!(&ex.body[..], b"ok");
    assert_eq!(rx.await.unwrap().uri, format!("http://127.0.0.1:{port}/"));
}

#[tokio::test]
async fn server_without_h2_and_unexpressible_requests() {
    let (tls, _) = acceptor(b"http/1.1");
    let (l, port) = listen().await;
    tokio::spawn(async move {
        let _ = tls.accept(accept(&l).await).await;
    });
    let err = send(&https(port), REQUEST, &h2_options())
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Tls);

    let err = send(&https(1), b"G(T / HTTP/1.1\r\n\r\n", &h2_options())
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Invalid);
    let err = send(
        &https(1),
        b"GET / HTTP/1.1\r\nA: \x01\r\n\r\n",
        &h2_options(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Invalid);
}
