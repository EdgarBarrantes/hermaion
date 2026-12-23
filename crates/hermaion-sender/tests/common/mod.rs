#![allow(dead_code)]

use hermaion_sender::{Scheme, SendOptions, Target, TrustStore};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio_rustls::TlsAcceptor;

pub async fn listen() -> (TcpListener, u16) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    (l, port)
}

pub fn http(port: u16) -> Target {
    Target::new(Scheme::Http, "127.0.0.1", port)
}

pub fn https(port: u16) -> Target {
    Target::new(Scheme::Https, "localhost", port)
}

/// Tests never depend on the machine's certificate store.
pub fn options() -> SendOptions {
    SendOptions {
        total_timeout: Duration::from_secs(5),
        trust: TrustStore::only(Vec::new()),
        ..Default::default()
    }
}

pub async fn read_exact_len<S: AsyncRead + Unpin>(s: &mut S, len: usize) -> Vec<u8> {
    let mut buf = vec![0; len];
    s.read_exact(&mut buf).await.unwrap();
    buf
}

pub async fn read_head<S: AsyncRead + Unpin>(s: &mut S) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut byte = [0u8];
    while !buf.ends_with(b"\r\n\r\n") {
        if s.read(&mut byte).await.unwrap() == 0 {
            break;
        }
        buf.push(byte[0]);
    }
    buf
}

#[derive(Clone, Copy)]
pub enum After {
    Close,
    Hold,
}

/// One connection: reads `expect` request bytes, writes the chunks with short gaps, then closes
/// or keeps the socket open. The receiver yields what was read.
pub async fn scripted(
    expect: usize,
    chunks: Vec<Vec<u8>>,
    after: After,
) -> (u16, oneshot::Receiver<Vec<u8>>) {
    let (l, port) = listen().await;
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        let got = read_exact_len(&mut s, expect).await;
        let _ = tx.send(got);
        play(&mut s, &chunks).await;
        if let After::Hold = after {
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    });
    (port, rx)
}

pub async fn play<S: AsyncWrite + Unpin>(s: &mut S, chunks: &[Vec<u8>]) {
    for (i, chunk) in chunks.iter().enumerate() {
        if i > 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        if s.write_all(chunk).await.is_err() {
            return;
        }
        let _ = s.flush().await;
    }
}

pub fn acceptor(alpn: &[u8]) -> (TlsAcceptor, Vec<u8>) {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let der = cert.cert.der().to_vec();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()));
    let provider = Arc::new(provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(der.clone())], key)
        .unwrap();
    config.alpn_protocols = vec![alpn.to_vec()];
    (TlsAcceptor::from(Arc::new(config)), der)
}

#[allow(deprecated)]
fn provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

pub async fn accept(l: &TcpListener) -> TcpStream {
    l.accept().await.unwrap().0
}
