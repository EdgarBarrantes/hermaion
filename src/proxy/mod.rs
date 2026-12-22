//! The proxy listener: plain HTTP, CONNECT, TLS interception and tunnels.

pub mod body;
pub mod h1;
mod h2;
pub mod head;
pub mod upstream;
mod ws;

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::LazyConfigAcceptor;

use crate::app::App;
use crate::exchange::Exchange;
use h1::{ClientReader, ClientWriter, Next, Tunnel, Upstream};
use upstream::{Alpn, Io};

pub async fn run(app: Arc<App>, listener: TcpListener) {
    loop {
        match listener.accept().await {
            Ok((tcp, _)) => {
                let app = app.clone();
                // A task per connection: a panic ends that connection only.
                tokio::spawn(async move {
                    if let Err(e) = handle(app, tcp).await {
                        tracing::debug!("proxy connection: {e}");
                    }
                });
            }
            Err(e) => {
                tracing::warn!("accept: {e}");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}

async fn handle(app: Arc<App>, tcp: TcpStream) -> io::Result<()> {
    let _ = tcp.set_nodelay(true);
    match h1::serve(app.clone(), Box::new(tcp), None, None).await? {
        Next::Close => Ok(()),
        Next::Connect(authority, r, w) => connect(app, authority, r, w).await,
    }
}

/// A stream that first replays bytes already read from it.
struct Rewind {
    prefix: Vec<u8>,
    at: usize,
    io: Io,
}

impl AsyncRead for Rewind {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.at < self.prefix.len() {
            let n = buf.remaining().min(self.prefix.len() - self.at);
            buf.put_slice(&self.prefix[self.at..self.at + n]);
            self.at += n;
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl AsyncWrite for Rewind {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.io).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

#[derive(PartialEq)]
enum Payload {
    Unknown,
    Tls,
    Http,
    Other,
}

fn classify(start: &[u8]) -> Payload {
    const METHODS: [&str; 8] = [
        "GET ", "POST ", "PUT ", "DELETE ", "HEAD ", "OPTIONS ", "PATCH ", "TRACE ",
    ];
    match start.first() {
        None => Payload::Unknown,
        Some(0x16) => Payload::Tls,
        _ if METHODS.iter().any(|m| start.starts_with(m.as_bytes())) => Payload::Http,
        _ if METHODS.iter().any(|m| m.as_bytes().starts_with(start)) => Payload::Unknown,
        _ => Payload::Other,
    }
}

async fn connect(
    app: Arc<App>,
    authority: String,
    r: ClientReader,
    mut w: ClientWriter,
) -> io::Result<()> {
    let Some((host, port)) = upstream::split_authority(&authority, Some(443)) else {
        return h1::reply(&mut w, "400 Bad Request", "bad CONNECT authority", true).await;
    };
    let dialed = match upstream::dial(&app, &host, port, true).await {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            return h1::reply(&mut w, "403 Forbidden", &e.to_string(), true).await;
        }
        // Other failures are reported on the requests inside the tunnel.
        other => other.ok(),
    };
    w.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await?;
    w.flush().await?;

    let mut prefix = r.buffer().to_vec();
    let mut client: Io = Box::new(r.into_inner().unsplit(w));
    let mut kind = classify(&prefix);
    let mut chunk = [0u8; 4096];
    let mut server_first = false;
    while kind == Payload::Unknown && !server_first {
        let watch = async {
            match &dialed {
                // A server that talks first (SSH, SMTP...) means a plain tunnel.
                Some(d) if prefix.is_empty() => {
                    let mut one = [0u8; 1];
                    if !matches!(d.tcp.peek(&mut one).await, Ok(n) if n > 0) {
                        std::future::pending::<()>().await;
                    }
                }
                _ => std::future::pending().await,
            }
        };
        tokio::select! {
            n = client.read(&mut chunk) => {
                let n = n?;
                if n == 0 {
                    return Ok(());
                }
                prefix.extend_from_slice(&chunk[..n]);
                kind = classify(&prefix);
            }
            () = watch => server_first = true,
        }
    }
    let mut client = Rewind {
        prefix,
        at: 0,
        io: client,
    };
    let remote = dialed.as_ref().and_then(|d| d.remote.clone());

    match kind {
        Payload::Tls => intercept_tls(app, client, host, port, dialed).await,
        Payload::Http => {
            let tunnel = Tunnel {
                scheme: "http",
                host: host.clone(),
                port,
                sni: None,
            };
            let slot = dialed.map(|d| {
                Upstream::new(Box::new(d.tcp), "http", &host, port, None, remote, false).idle()
            });
            h1::serve(app, Box::new(client), Some(tunnel), slot)
                .await
                .map(|_| ())
        }
        Payload::Other | Payload::Unknown => {
            if let Some(mut d) = dialed {
                tokio::io::copy_bidirectional(&mut client, &mut d.tcp).await?;
            }
            Ok(())
        }
    }
}

async fn intercept_tls(
    app: Arc<App>,
    client: Rewind,
    host: String,
    port: u16,
    dialed: Option<upstream::Dialed>,
) -> io::Result<()> {
    let start = LazyConfigAcceptor::new(rustls::server::Acceptor::default(), client).await?;
    let hello = start.client_hello();
    let sni = hello.server_name().map(str::to_string);
    let offered: Vec<Vec<u8>> = hello
        .alpn()
        .map(|a| a.map(<[u8]>::to_vec).collect())
        .unwrap_or_default();
    let name = sni.clone().unwrap_or_else(|| host.clone());

    // Ask the server first, so the client is only offered h2 when the server speaks it.
    let alpn = if offered.iter().any(|p| p == b"h2") {
        Alpn::H2H1
    } else if offered.is_empty() {
        Alpn::None
    } else {
        Alpn::H1
    };
    let mut server = None;
    if let Some(d) = dialed
        && let Ok((io, info, h2)) = upstream::tls(&app, d.tcp, &name, alpn).await
    {
        server = Some((io, info, h2, d.remote));
    }
    let offer_h2 = server.as_ref().is_some_and(|s| s.2);

    let config = app
        .ca
        .server_config(&name, offer_h2)
        .map_err(io::Error::other)?;
    let tls = match start.into_stream(config).await {
        Ok(tls) => tls,
        Err(e) => {
            let head = format!(
                "CONNECT {} HTTP/1.1\r\n\r\n",
                upstream::authority(&host, port, 0)
            );
            let mut ex = Exchange::new(app, "proxy", "https", &host, port, head.as_bytes());
            ex.fail(format!(
                "TLS handshake with the client failed (is the Hermes CA trusted?): {e}"
            ));
            return Ok(());
        }
    };
    let h2 = tls.get_ref().1.alpn_protocol() == Some(b"h2");
    let tunnel = Tunnel {
        scheme: "https",
        host,
        port,
        sni,
    };
    if h2 {
        h2::serve(
            app,
            Box::new(tls),
            tunnel,
            server.map(|(io, info, _, remote)| (io, info, remote)),
        )
        .await
    } else {
        let slot = server.filter(|s| !s.2).map(|(io, info, _, remote)| {
            Upstream::new(
                io,
                "https",
                &tunnel.host,
                tunnel.port,
                Some(info),
                remote,
                false,
            )
            .idle()
        });
        h1::serve(app, Box::new(tls), Some(tunnel), slot)
            .await
            .map(|_| ())
    }
}
