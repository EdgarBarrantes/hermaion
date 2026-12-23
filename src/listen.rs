//! What both listeners share: the descriptor limit, a budget of connections for each, and
//! accept errors that neither spin nor kill. The app listener (UI, API, MCP) has its own
//! budget and keeps its descriptors whatever the proxy listener is doing.

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::app::App;

/// Connections the app listener serves at once. Further ones wait in the accept queue.
pub const APP_CONNECTIONS: usize = 128;
/// Refused proxy connections that are being told why, at most. The rest are just closed.
pub const REFUSALS: usize = 32;
/// Descriptors kept away from proxy connections: the app listener, refusals, and the
/// database, sends and name lookups.
const RESERVE: usize = APP_CONNECTIONS + REFUSALS + 160;

/// Raise the soft limit on open files to the hard one. Returns the limit now in force.
pub fn raise_descriptor_limit() -> usize {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: both calls get a pointer to a valid `rlimit` that outlives them.
    unsafe {
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) != 0 {
            return 1024;
        }
        if limit.rlim_cur < limit.rlim_max {
            let raised = libc::rlimit {
                rlim_cur: limit.rlim_max,
                rlim_max: limit.rlim_max,
            };
            if libc::setrlimit(libc::RLIMIT_NOFILE, &raised) == 0 {
                limit = raised;
            }
        }
    }
    usize::try_from(limit.rlim_cur).unwrap_or(usize::MAX)
}

/// How many proxy connections `descriptors` open files allow: each can need two (client and
/// server), and the reserve comes first.
pub fn proxy_ceiling(descriptors: usize) -> usize {
    (descriptors.saturating_sub(RESERVE) / 2).max(8)
}

/// Lets a repeated message through at most once a second.
#[derive(Default)]
pub struct Throttle(AtomicU64);

impl Throttle {
    pub fn ready(&self) -> bool {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        let now = START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1000;
        let last = self.0.load(Ordering::Relaxed);
        now >= last + 1000
            && self
                .0
                .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
    }
}

/// The next connection. Errors (`EMFILE` above all) are waited out: the connection stays in
/// the accept queue, so retrying at once would only spin.
pub async fn accept(listener: &TcpListener, log: &Throttle) -> (TcpStream, SocketAddr) {
    let mut wait = Duration::from_millis(20);
    loop {
        match listener.accept().await {
            Ok(accepted) => return accepted,
            Err(e) => {
                if log.ready() {
                    tracing::warn!("accept: {e}");
                }
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(Duration::from_millis(500));
            }
        }
    }
}

/// Answer a connection over the proxy's limit and close it.
pub async fn refuse(mut tcp: TcpStream, message: String) {
    let body = format!("Hermaion: {message}\n");
    let reply = format!(
        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\nConnection: close\r\nX-Hermaion-Error: 1\r\n\r\n{body}",
        body.len()
    );
    // Closing with unread input resets the connection and can lose the answer, so what the
    // client sends is read away for a moment.
    let _ = tokio::time::timeout(Duration::from_secs(1), async {
        tcp.write_all(reply.as_bytes()).await?;
        tcp.shutdown().await?;
        let mut sink = [0; 4096];
        let mut read = 0;
        while read < 65536 {
            match tcp.read(&mut sink).await? {
                0 => break,
                n => read += n,
            }
        }
        io::Result::Ok(())
    })
    .await;
}

/// Serve the UI, API and MCP. A connection holds one of the listener's places, so none may
/// be held in silence: the first bytes must come within `head_timeout_s`, and between
/// requests (or part way through a request head) a connection waits `client_idle_timeout_s`
/// at most. A request being answered is not timed, however long the answer takes, and
/// neither is a connection that became a WebSocket: those are in use.
pub async fn serve(mut listener: AppListener, router: axum::Router, app: Arc<App>) {
    use axum::serve::Listener;
    loop {
        let (mut io, _) = listener.accept().await;
        let settings = app.settings();
        let limit = |secs: u32| (secs > 0).then(|| Duration::from_secs(secs.into()));
        io.silent = limit(settings.head_timeout_s).map(|d| Box::pin(tokio::time::sleep(d)));
        let idle = limit(settings.client_idle_timeout_s);
        let service = hyper_util::service::TowerToHyperService::new(router.clone());
        tokio::spawn(async move {
            let mut http = hyper::server::conn::http1::Builder::new();
            http.timer(hyper_util::rt::TokioTimer::new())
                .header_read_timeout(idle);
            let served = http
                .serve_connection(hyper_util::rt::TokioIo::new(io), service)
                .with_upgrades();
            if let Err(e) = served.await {
                tracing::debug!("app connection: {e}");
            }
        });
    }
}

/// The app listener with its connection budget.
pub struct AppListener {
    listener: TcpListener,
    budget: Arc<Semaphore>,
    log: Throttle,
}

impl AppListener {
    pub fn new(listener: TcpListener) -> AppListener {
        AppListener {
            listener,
            budget: Arc::new(Semaphore::new(APP_CONNECTIONS)),
            log: Throttle::default(),
        }
    }
}

impl axum::serve::Listener for AppListener {
    type Io = Counted;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Counted, SocketAddr) {
        let permit = self.budget.clone().acquire_owned().await;
        // The semaphore is never closed.
        let permit = permit.expect("app connection budget");
        let (tcp, peer) = accept(&self.listener, &self.log).await;
        let counted = Counted {
            tcp,
            _permit: permit,
            silent: None,
        };
        (counted, peer)
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }
}

/// A connection that gives its place back when it is dropped.
pub struct Counted {
    tcp: TcpStream,
    _permit: OwnedSemaphorePermit,
    /// Until the first bytes arrive: when a connection that says nothing is given up.
    silent: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl AsyncRead for Counted {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let read = Pin::new(&mut self.tcp).poll_read(cx, buf);
        if read.is_ready() {
            self.silent = None;
        } else if let Some(silent) = &mut self.silent
            && silent.as_mut().poll(cx).is_ready()
        {
            let nothing = io::Error::new(io::ErrorKind::TimedOut, "nothing was sent");
            return Poll::Ready(Err(nothing));
        }
        read
    }
}

impl AsyncWrite for Counted {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.tcp).poll_write(cx, buf)
    }
    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.tcp).poll_write_vectored(cx, bufs)
    }
    fn is_write_vectored(&self) -> bool {
        self.tcp.is_write_vectored()
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.tcp).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.tcp).poll_shutdown(cx)
    }
}
