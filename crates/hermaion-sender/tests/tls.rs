mod common;

use common::*;
use hermaion_sender::{send, ErrorKind, SendOptions, Target, TrustStore};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const GET: &[u8] = b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n";

/// Serves any number of connections; `close_notify` false mimics servers that just drop.
async fn server(response: &'static [u8]) -> (u16, Vec<u8>) {
    let (tls, der) = acceptor(b"http/1.1");
    let (l, port) = listen().await;
    tokio::spawn(async move {
        loop {
            let s = accept(&l).await;
            let tls = tls.clone();
            tokio::spawn(async move {
                let Ok(mut s) = tls.accept(s).await else {
                    return;
                };
                read_head(&mut s).await;
                let _ = s.write_all(response).await;
                let _ = s.flush().await;
                let _ = tokio::time::timeout(
                    std::time::Duration::from_millis(100),
                    s.read(&mut [0; 1]),
                )
                .await;
            });
        }
    });
    (port, der)
}

#[tokio::test]
async fn verify_off_reports_unverified() {
    let (port, _) = server(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi").await;
    let ex = send(&https(port), GET, &options()).await.unwrap();
    assert_eq!(&ex.body[..], b"hi");
    let tls = ex.tls.unwrap();
    assert!(!tls.verified);
    assert_eq!(tls.version, "TLSv1.3");
    assert!(!tls.cipher.is_empty());
    assert!(ex.timings.tls_ms.is_some());
}

#[tokio::test]
async fn verify_on_fails_for_unknown_issuer() {
    let (port, _) = server(b"HTTP/1.1 200 OK\r\n\r\n").await;
    let opts = SendOptions {
        verify_tls: true,
        ..options()
    };
    let err = send(&https(port), GET, &opts).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Tls);
    assert!(err.partial.request.is_empty());
}

#[tokio::test]
async fn trusted_certificate_verifies_and_name_mismatch_does_not() {
    let (port, der) = server(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").await;
    let opts = SendOptions {
        verify_tls: true,
        trust: TrustStore::only(vec![der]),
        ..options()
    };
    let ex = send(&https(port), GET, &opts).await.unwrap();
    assert!(ex.tls.unwrap().verified);

    let by_ip = Target::new(hermaion_sender::Scheme::Https, "127.0.0.1", port);
    let err = send(&by_ip, GET, &opts).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Tls);
}

#[tokio::test]
async fn read_to_close_without_close_notify() {
    let (port, _) = server(b"HTTP/1.1 200 OK\r\n\r\nall of it").await;
    let ex = send(&https(port), GET, &options()).await.unwrap();
    assert_eq!(&ex.body[..], b"all of it");
}

#[tokio::test]
async fn plaintext_server_is_a_tls_error() {
    let (port, _rx) = scripted(1, vec![b"HTTP/1.1 400 Bad\r\n\r\n".to_vec()], After::Close).await;
    let err = send(&https(port), GET, &options()).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Tls);
}
