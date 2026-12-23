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
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use tokio_rustls::LazyConfigAcceptor;

use crate::app::App;
use crate::exchange::Exchange;
use crate::listen::{self, Throttle};
use h1::{ClientReader, ClientWriter, Next, Tunnel, Upstream};
use upstream::{Alpn, Io};

/// How long exchanges under way may take to finish when Hermaion stops.
const GRACE: Duration = Duration::from_secs(2);

/// Accept until `stop` is signalled, within the connection budget; then give exchanges under
/// way a moment and end every connection.
pub async fn run(app: Arc<App>, listener: TcpListener, mut stop: watch::Receiver<bool>) {
    let ceiling = listen::proxy_ceiling(listen::raise_descriptor_limit());
    let configured = app.settings().max_proxy_connections as usize;
    if ceiling < configured {
        tracing::warn!(
            "the limit on open files allows {ceiling} proxy connections, not {configured}"
        );
    }
    let open = Arc::new(AtomicUsize::new(0));
    let refusals = Arc::new(Semaphore::new(listen::REFUSALS));
    let (accept_log, full_log) = (Throttle::default(), Throttle::default());
    let mut tasks = JoinSet::new();
    loop {
        let (tcp, peer) = tokio::select! {
            Ok(()) = stop.changed() => break,
            Some(_) = tasks.join_next() => continue,
            accepted = listen::accept(&listener, &accept_log) => accepted,
        };
        let limit = ceiling.min(app.settings().max_proxy_connections as usize);
        if open.load(Ordering::Relaxed) >= limit {
            if full_log.ready() {
                tracing::warn!("proxy connection limit ({limit}) reached: refusing more");
            }
            if let Ok(permit) = refusals.clone().try_acquire_owned() {
                tasks.spawn(async move {
                    let message = format!("too many connections (the limit is {limit})");
                    listen::refuse(tcp, message).await;
                    drop(permit);
                });
            }
            continue;
        }
        let app = app.clone();
        let counted = Open::new(&open);
        // A client from the network gets less: it may not reach this machine through us.
        let remote = !peer.ip().to_canonical().is_loopback();
        // A task per connection: a panic ends that connection only.
        tasks.spawn(upstream::for_client(remote, async move {
            let _counted = counted;
            if let Err(e) = handle(app, tcp).await {
                tracing::debug!("proxy connection: {e}");
            }
        }));
    }
    drop(listener);
    let deadline = Instant::now() + GRACE;
    while app.in_flight.load(Ordering::Relaxed) > 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Ending the tasks records what their exchanges had got to.
    tasks.shutdown().await;
}

/// Counts one open connection for as long as it lives.
struct Open(Arc<AtomicUsize>);

impl Open {
    fn new(count: &Arc<AtomicUsize>) -> Open {
        count.fetch_add(1, Ordering::Relaxed);
        Open(count.clone())
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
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
    let limits = h1::Limits::of(&app);
    let dial = upstream::dial(&app, &host, port, true);
    let dialed = match h1::within(limits.connect, "connecting to the server", dial).await {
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
    // A tunnel nobody speaks in is closed like any other silent connection.
    let deadline = limits.head.map(|d| tokio::time::Instant::now() + d);
    while kind == Payload::Unknown && !server_first {
        let silent = async {
            match deadline {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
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
            () = silent => return Ok(()),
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

/// How a client ended a TLS handshake that did not complete.
#[derive(PartialEq)]
enum ClientEnd {
    /// It said that it does not accept the certificate.
    Distrusts,
    /// It went away without a complaint.
    Left,
    Other,
}

fn client_end(e: &io::Error) -> ClientEnd {
    use rustls::AlertDescription as Alert;
    let tls = e.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>());
    match (tls, e.kind()) {
        (Some(rustls::Error::AlertReceived(alert)), _) => match alert {
            Alert::UnknownCA | Alert::BadCertificate | Alert::CertificateUnknown => {
                ClientEnd::Distrusts
            }
            Alert::CloseNotify | Alert::UserCanceled => ClientEnd::Left,
            _ => ClientEnd::Other,
        },
        (
            None,
            io::ErrorKind::UnexpectedEof
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::NotConnected,
        ) => ClientEnd::Left,
        _ => ClientEnd::Other,
    }
}

async fn intercept_tls(
    app: Arc<App>,
    client: Rewind,
    host: String,
    port: u16,
    dialed: Option<upstream::Dialed>,
) -> io::Result<()> {
    let limit = h1::Limits::of(&app).head;
    const HANDSHAKE: &str = "in the TLS handshake with the client";
    let hello = LazyConfigAcceptor::new(rustls::server::Acceptor::default(), client);
    let start = h1::within(limit, HANDSHAKE, hello).await?;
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

    // A name no certificate is made for gets an alert, and the flow says why.
    let (config, refusal) = match app.ca.server_config(&name, offer_h2) {
        Ok(config) => (config, None),
        Err(e) => (app.ca.refusing_config(), Some(e.to_string())),
    };
    let tls = match h1::within(limit, HANDSHAKE, start.into_stream(config)).await {
        Ok(tls) => tls,
        Err(e) => {
            let ended = client_end(&e);
            // Browsers open connections to spare and close them unused: nothing went wrong.
            if refusal.is_none() && ended == ClientEnd::Left {
                return Ok(());
            }
            let head = format!(
                "CONNECT {} HTTP/1.1\r\n\r\n",
                upstream::authority(&host, port, 0)
            );
            let mut ex = Exchange::new(app, "proxy", "https", &host, port, head.as_bytes());
            ex.fail(refusal.unwrap_or_else(|| {
                let hint = match ended {
                    ClientEnd::Distrusts => " (is the Hermaion CA trusted?)",
                    _ => "",
                };
                format!("TLS handshake with the client failed{hint}: {e}")
            }));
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
