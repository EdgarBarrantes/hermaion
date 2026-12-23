//! Hermaion on random loopback ports, plus local servers to proxy to. Localhost only.
#![allow(dead_code)]

use std::convert::Infallible;
use std::io::Write;
use std::net::SocketAddr;
use std::sync::{Arc, Once};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::extract::ws::{WebSocket, WebSocketUpgrade};
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::{any, get};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use hermaion::{Config, Hermaion};
use reqwest::{Client, Method};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub fn init() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = hermaion::proxy::upstream::crypto()
            .as_ref()
            .clone()
            .install_default();
    });
}

pub struct Env {
    pub hermaion: Hermaion,
    pub proxy: SocketAddr,
    pub app: SocketAddr,
    pub dir: tempfile::TempDir,
    api: Client,
}

pub async fn start() -> Env {
    start_in(tempfile::tempdir().unwrap()).await
}

/// Start on an existing data directory, as after a restart.
pub async fn start_in(dir: tempfile::TempDir) -> Env {
    init();
    let any: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let hermaion = Hermaion::start(Config {
        project: "test".into(),
        data_dir: dir.path().into(),
        proxy_addr: any,
        app_addr: any,
        allow_remote: false,
    })
    .await
    .unwrap();
    Env {
        proxy: hermaion.app.proxy_addr,
        app: hermaion.app.app_addr,
        hermaion,
        dir,
        api: Client::builder().no_proxy().build().unwrap(),
    }
}

impl Env {
    pub fn url(&self, path: &str) -> String {
        format!("http://{}/api{path}", self.app)
    }

    /// An API call that must succeed.
    pub async fn api(&self, method: Method, path: &str, body: Option<Value>) -> Value {
        let mut req = self
            .api
            .request(method, self.url(path))
            .header("X-Hermaion", "1");
        if let Some(body) = body {
            req = req
                .header("content-type", "application/json")
                .body(body.to_string());
        }
        let res = req.send().await.unwrap();
        let status = res.status();
        let text = res.text().await.unwrap();
        assert!(status.is_success(), "{path}: {status} {text}");
        serde_json::from_str(&text).unwrap()
    }

    pub async fn get(&self, path: &str) -> Value {
        self.api(Method::GET, path, None).await
    }

    pub async fn put(&self, path: &str, body: Value) -> Value {
        self.api(Method::PUT, path, Some(body)).await
    }

    pub async fn post(&self, path: &str, body: Value) -> Value {
        self.api(Method::POST, path, Some(body)).await
    }

    /// A client that goes through the proxy and trusts the Hermaion CA.
    pub fn client(&self) -> reqwest::ClientBuilder {
        let ca = reqwest::Certificate::from_pem(self.hermaion.app.ca.cert_pem.as_bytes()).unwrap();
        Client::builder()
            .proxy(reqwest::Proxy::all(format!("http://{}", self.proxy)).unwrap())
            .add_root_certificate(ca)
            .timeout(Duration::from_secs(20))
    }

    /// Poll until exactly one flow with this path has finished; return its detail.
    pub async fn flow(&self, path: &str) -> Value {
        for _ in 0..200 {
            let list = self.get("/flows?limit=1000").await;
            let found = list["flows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["path"] == path && !f["duration_ms"].is_null());
            if let Some(f) = found {
                return self.get(&format!("/flows/{}", f["id"])).await;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("no finished flow for {path}: {}", self.get("/flows").await);
    }

    /// Wait until `n` messages are held and return the queue.
    pub async fn held(&self, n: usize) -> Vec<Value> {
        for _ in 0..200 {
            let queue = self.get("/intercept").await["queue"]
                .as_array()
                .unwrap()
                .clone();
            if queue.len() == n {
                return queue;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the intercept queue never held {n}");
    }

    /// Open a CONNECT tunnel through the proxy.
    pub async fn tunnel(&self, target: SocketAddr) -> TcpStream {
        let mut tcp = TcpStream::connect(self.proxy).await.unwrap();
        tcp.write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(tcp.read_u8().await.unwrap());
        }
        assert!(
            head.starts_with(b"HTTP/1.1 200"),
            "{}",
            String::from_utf8_lossy(&head)
        );
        tcp
    }

    pub async fn tls_tunnel(
        &self,
        target: SocketAddr,
    ) -> tokio_rustls::client::TlsStream<TcpStream> {
        let tcp = self.tunnel(target).await;
        let mut roots = rustls::RootCertStore::empty();
        roots.add(self.hermaion.app.ca.cert_der.clone()).unwrap();
        let config =
            rustls::ClientConfig::builder_with_provider(hermaion::proxy::upstream::crypto())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth();
        tokio_rustls::TlsConnector::from(Arc::new(config))
            .connect(ServerName::try_from("127.0.0.1").unwrap(), tcp)
            .await
            .unwrap()
    }
}

/// The raw bytes of a message object, as text.
pub fn raw(message: &Value) -> String {
    String::from_utf8_lossy(&B64.decode(message["raw_b64"].as_str().unwrap()).unwrap()).into_owned()
}

pub fn b64(s: &str) -> Value {
    json!(B64.encode(s))
}

pub const GZIP_TEXT: &str = "compressed and chunked: the quick brown fox jumps over the lazy dog";

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

async fn echo(req: Request) -> impl IntoResponse {
    let line = format!("{} {}", req.method(), req.uri().path_and_query().unwrap());
    let seen = req
        .headers()
        .get("x-test")
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default();
    let body = axum::body::to_bytes(req.into_body(), 1 << 26)
        .await
        .unwrap();
    (
        [
            (header::CONTENT_TYPE, "text/plain"),
            (header::SERVER, "lab"),
        ],
        format!(
            "{line} x-test={seen} body={}",
            String::from_utf8_lossy(&body)
        ),
    )
}

async fn gzipped() -> impl IntoResponse {
    let data = gzip(GZIP_TEXT.as_bytes());
    let parts: Vec<Result<Bytes, Infallible>> = data
        .chunks(10)
        .map(|c| Ok(Bytes::copy_from_slice(c)))
        .collect();
    (
        [
            (header::CONTENT_TYPE, "text/html"),
            (header::CONTENT_ENCODING, "gzip"),
        ],
        Body::from_stream(futures_util::stream::iter(parts)),
    )
}

/// Two events, the second only after a pause: a proxy that buffers would delay the first.
async fn sse() -> impl IntoResponse {
    let events = futures_util::stream::unfold(0, |n| async move {
        match n {
            0 => Some((Ok::<_, Infallible>(Bytes::from("data: one\n\n")), 1)),
            1 => {
                tokio::time::sleep(Duration::from_millis(3000)).await;
                Some((Ok(Bytes::from("data: two\n\n")), 2))
            }
            _ => None,
        }
    });
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from_stream(events),
    )
}

async fn socket(ws: WebSocketUpgrade) -> impl IntoResponse {
    ws.on_upgrade(|mut s: WebSocket| async move {
        while let Some(Ok(m)) = s.recv().await {
            use axum::extract::ws::Message;
            if matches!(m, Message::Text(_) | Message::Binary(_)) && s.send(m).await.is_err() {
                break;
            }
        }
    })
}

pub const BIG: usize = 3 << 20;

pub fn lab() -> Router {
    Router::new()
        .route("/gzip", get(gzipped))
        .route("/sse", get(sse))
        .route("/ws", get(socket))
        .route("/big", get(|| async { vec![b'x'; BIG] }))
        .route(
            "/image.png",
            get(|| async { ([(header::CONTENT_TYPE, "image/png")], "PNG") }),
        )
        .route(
            "/missing",
            get(|| async { axum::http::StatusCode::NOT_FOUND }),
        )
        .fallback(any(echo))
}

pub async fn http_upstream() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, lab()).await.unwrap() });
    addr
}

/// HTTPS with a self-signed certificate, serving HTTP/2 and HTTP/1.1 (or only the latter).
pub async fn https_upstream(h2: bool) -> SocketAddr {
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
    config.alpn_protocols = if h2 {
        vec![b"h2".to_vec(), b"http/1.1".to_vec()]
    } else {
        vec![b"http/1.1".to_vec()]
    };
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let service = hyper_util::service::TowerToHyperService::new(lab());
                let _ = hyper_util::server::conn::auto::Builder::new(
                    hyper_util::rt::TokioExecutor::new(),
                )
                .serve_connection_with_upgrades(hyper_util::rt::TokioIo::new(tls), service)
                .await;
            });
        }
    });
    addr
}

/// Records exactly what it receives and answers with exactly `reply`.
pub async fn raw_upstream(
    reply: &'static str,
) -> (SocketAddr, tokio::sync::mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    tokio::spawn(async move {
        loop {
            let (mut tcp, _) = listener.accept().await.unwrap();
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut got = Vec::new();
                let mut buf = [0; 4096];
                loop {
                    match tcp.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => got.extend_from_slice(&buf[..n]),
                    }
                    if got.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let _ = tx.send(String::from_utf8_lossy(&got).into_owned()).await;
                let _ = tcp.write_all(reply.as_bytes()).await;
            });
        }
    });
    (addr, rx)
}

/// Send bytes to the proxy and read until it closes.
pub async fn roundtrip(to: SocketAddr, request: &str) -> String {
    let mut tcp = TcpStream::connect(to).await.unwrap();
    tcp.write_all(request.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), tcp.read_to_end(&mut out))
        .await
        .expect("no end of response")
        .unwrap();
    String::from_utf8_lossy(&out).into_owned()
}

/// Keeps connections open, but the first one dies on its second request, after reading it.
pub async fn dies_once_upstream() -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        for limit in [1, usize::MAX] {
            let (mut c, _) = l.accept().await.unwrap();
            let (mut head, mut answered) = (Vec::new(), 0);
            while let Ok(b) = c.read_u8().await {
                head.push(b);
                if !head.ends_with(b"\r\n\r\n") {
                    continue;
                }
                head.clear();
                if answered == limit {
                    break;
                }
                answered += 1;
                let ok = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
                c.write_all(ok).await.unwrap();
            }
        }
    });
    addr
}
