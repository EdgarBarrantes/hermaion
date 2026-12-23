//! Connections towards servers: direct or through an upstream proxy, plain or TLS.
//! `gate.rs` applies the same self-connection guard to what `hermaion-sender` sends.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::app::App;
use crate::model::TlsInfo;

/// How long one step of reaching a server may take (TCP connect, an upstream proxy's answer
/// to CONNECT, the TLS handshake): `connect_timeout_s` from the settings, 0 for no limit.
fn connect_limit(app: &App) -> Option<Duration> {
    let secs = app.settings().connect_timeout_s;
    (secs > 0).then(|| Duration::from_secs(secs.into()))
}

/// `fut` within `limit`, or a `TimedOut` error that says `what` did.
async fn step<T>(
    limit: Option<Duration>,
    what: &str,
    fut: impl Future<Output = io::Result<T>>,
) -> io::Result<T> {
    let Some(limit) = limit else {
        return fut.await;
    };
    match tokio::time::timeout(limit, fut).await {
        Ok(r) => r,
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("{what} timed out (limit {} s)", limit.as_secs()),
        )),
    }
}

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}
pub type Io = Box<dyn Stream>;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Alpn {
    None = 0,
    H1 = 1,
    H2H1 = 2,
}

/// The `ring` provider: building aws-lc needs a toolchain this project does not assume.
#[allow(deprecated)]
pub fn crypto() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Accepts any certificate. Whether it would have passed is checked separately.
#[derive(Debug)]
struct NoVerify(Arc<CryptoProvider>);

impl ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

pub struct UpstreamTls {
    lax: [Arc<ClientConfig>; 3],
    strict: [Arc<ClientConfig>; 3],
    verifier: Arc<WebPkiServerVerifier>,
}

impl UpstreamTls {
    pub fn new() -> anyhow::Result<UpstreamTls> {
        let provider = crypto();
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        if roots.is_empty() {
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        }
        let verifier =
            WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
                .build()?;
        let builder = || {
            ClientConfig::builder_with_provider(provider.clone())
                .with_safe_default_protocol_versions()
        };
        let with_alpn = |base: ClientConfig| {
            [Alpn::None, Alpn::H1, Alpn::H2H1].map(|alpn| {
                let mut c = base.clone();
                c.alpn_protocols = match alpn {
                    Alpn::None => vec![],
                    Alpn::H1 => vec![b"http/1.1".to_vec()],
                    Alpn::H2H1 => vec![b"h2".to_vec(), b"http/1.1".to_vec()],
                };
                Arc::new(c)
            })
        };
        let lax = builder()?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoVerify(provider.clone())))
            .with_no_client_auth();
        let strict = builder()?
            .with_webpki_verifier(verifier.clone())
            .with_no_client_auth();
        Ok(UpstreamTls {
            lax: with_alpn(lax),
            strict: with_alpn(strict),
            verifier,
        })
    }
}

/// `http://host:port` or `host:port`.
pub fn parse_proxy(s: &str) -> Result<(String, u16), String> {
    let rest = s.strip_prefix("http://").unwrap_or(s).trim_end_matches('/');
    if rest.contains("://") || rest.contains('@') {
        return Err("upstream_proxy must be http://host:port without credentials".into());
    }
    split_authority(rest, None).ok_or_else(|| "upstream_proxy must be http://host:port".into())
}

/// Split `host:port`, `[v6]:port` or (with a default) a bare host.
pub fn split_authority(authority: &str, default_port: Option<u16>) -> Option<(String, u16)> {
    let authority = authority.rsplit('@').next()?;
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        (host, after.strip_prefix(':'))
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') => (h, Some(p)),
            _ => (authority, None),
        }
    };
    if host.is_empty() {
        return None;
    }
    let port = match port {
        Some(p) if !p.is_empty() => p.parse().ok()?,
        _ => default_port?,
    };
    Some((host.to_ascii_lowercase(), port))
}

/// Rule 3: never talk to our own listeners, whatever name or address form is used.
fn is_self(app: &App, addr: SocketAddr) -> bool {
    let ip = addr.ip().to_canonical();
    [app.app_addr, app.proxy_addr].iter().any(|own| {
        addr.port() == own.port()
            && (ip.is_loopback()
                || ip.is_unspecified()
                || ip == own.ip().to_canonical()
                // Link-local addresses are only meaningful with a zone, so one of ours
                // cannot be told apart reliably: none is allowed on our ports.
                || is_link_local(ip)
                || is_local(ip))
    })
}

fn is_link_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => v6.segments()[0] & 0xffc0 == 0xfe80,
    }
}

/// Only an address of this machine can be bound.
fn is_local(ip: IpAddr) -> bool {
    // When the question cannot be asked (no descriptors left), the answer is yes.
    std::net::UdpSocket::bind((ip, 0))
        .map_or_else(|e| e.kind() != io::ErrorKind::AddrNotAvailable, |_| true)
}

tokio::task_local! {
    /// Set for connections from another machine.
    static REMOTE_CLIENT: bool;
}

/// Run a proxy connection's work, marked with where its client is.
pub fn for_client<F: Future>(remote: bool, work: F) -> impl Future<Output = F::Output> {
    REMOTE_CLIENT.scope(remote, work)
}

/// Whether the current task serves a client on another machine.
pub fn client_is_remote() -> bool {
    REMOTE_CLIENT.try_with(|r| *r).unwrap_or(false)
}

/// What a client on another machine may not reach: this machine and its links.
fn is_private_to_us(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    let this_network = matches!(ip, IpAddr::V4(v4) if v4.octets()[0] == 0);
    this_network || ip.is_loopback() || ip.is_unspecified() || is_link_local(ip) || is_local(ip)
}

fn refused_remote() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "a client on the network may not reach this machine through Hermaion \
         (loopback, link-local or its own addresses)",
    )
}

/// [`resolve`] for the target of a proxied request, with the limits of its client.
async fn resolve_target(app: &App, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    let addrs = resolve(app, host, port).await?;
    if client_is_remote() && addrs.iter().any(|a| is_private_to_us(a.ip())) {
        return Err(refused_remote());
    }
    Ok(addrs)
}

/// `PermissionDenied` when the current client may not have `host:port` at all. Called before
/// anything about a request is recorded.
pub async fn check_client_target(app: &App, host: &str, port: u16) -> io::Result<()> {
    if !client_is_remote() {
        return Ok(());
    }
    match resolve_target(app, host, port).await {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Err(e),
        // With an upstream proxy the name would be looked up there, unchecked.
        Err(_) if app.settings().upstream_proxy.is_some() => Err(refused_remote()),
        _ => Ok(()),
    }
}

fn refused() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Hermaion does not proxy to its own listeners",
    )
}

/// `PermissionDenied` when the name leads to one of our own listeners.
pub(crate) async fn resolve(app: &App, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let addrs: Vec<SocketAddr> = match tokio::net::lookup_host((host, port)).await {
        Ok(found) => found.collect(),
        // An upstream proxy may read this name as this machine, in a spelling or with a
        // resolver we do not have: on our own ports, what cannot be checked is refused.
        Err(_)
            if app.settings().upstream_proxy.is_some()
                && [app.app_addr.port(), app.proxy_addr.port()].contains(&port) =>
        {
            return Err(refused());
        }
        Err(e) => return Err(e),
    };
    if addrs.iter().any(|a| is_self(app, *a)) {
        return Err(refused());
    }
    Ok(addrs)
}

async fn connect_any(app: &App, addrs: Vec<SocketAddr>) -> io::Result<TcpStream> {
    let attempt = async {
        let mut last = io::Error::new(io::ErrorKind::NotFound, "host has no address");
        for addr in addrs {
            match TcpStream::connect(addr).await {
                Ok(s) => return Ok(s),
                Err(e) => last = e,
            }
        }
        Err(last)
    };
    let stream = step(connect_limit(app), "connect", attempt).await?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

pub struct Dialed {
    pub tcp: TcpStream,
    pub remote: Option<String>,
    /// Requests must use absolute-form because an upstream proxy reads them.
    pub absolute_form: bool,
}

/// Open TCP to `host:port`. With an upstream proxy, `tunnel` asks for a CONNECT tunnel;
/// without it the proxy connection is returned for absolute-form plain HTTP.
pub async fn dial(app: &App, host: &str, port: u16, tunnel: bool) -> io::Result<Dialed> {
    let settings = app.settings();
    let Some(proxy) = &settings.upstream_proxy else {
        let tcp = connect_any(app, resolve_target(app, host, port).await?).await?;
        let remote = tcp.peer_addr().ok().map(|a| a.to_string());
        return Ok(Dialed {
            tcp,
            remote,
            absolute_form: false,
        });
    };
    // The upstream proxy resolves the name itself; refuse what we can see points at us.
    check_client_target(app, host, port).await?;
    if let Err(e) = resolve(app, host, port).await
        && e.kind() == io::ErrorKind::PermissionDenied
    {
        return Err(e);
    }
    let (phost, pport) = parse_proxy(proxy).map_err(io::Error::other)?;
    let mut tcp = connect_any(app, resolve(app, &phost, pport).await?).await?;
    let remote = tcp.peer_addr().ok().map(|a| a.to_string());
    if !tunnel {
        return Ok(Dialed {
            tcp,
            remote,
            absolute_form: true,
        });
    }
    let authority = authority(host, port, 0);
    tcp.write_all(format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n").as_bytes())
        .await?;
    // Byte by byte so nothing past the reply head is consumed.
    let mut reply = Vec::new();
    let answer = async {
        while !reply.ends_with(b"\r\n\r\n") && reply.len() < 16384 {
            reply.push(tcp.read_u8().await?);
        }
        Ok(())
    };
    step(
        connect_limit(app),
        "the upstream proxy's answer to CONNECT",
        answer,
    )
    .await?;
    match super::head::status_code(&reply) {
        Some(200) => Ok(Dialed {
            tcp,
            remote,
            absolute_form: false,
        }),
        code => Err(io::Error::other(format!(
            "upstream proxy answered {code:?} to CONNECT"
        ))),
    }
}

/// `host[:port]`, leaving out `default_port` and bracketing IPv6.
pub fn authority(host: &str, port: u16, default_port: u16) -> String {
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    if port == default_port {
        host
    } else {
        format!("{host}:{port}")
    }
}

/// TLS handshake with a server. Returns the stream, what was negotiated, and whether it is h2.
pub async fn tls(
    app: &App,
    tcp: TcpStream,
    server_name: &str,
    alpn: Alpn,
) -> io::Result<(Io, TlsInfo, bool)> {
    let name = server_name
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.');
    let name = ServerName::try_from(name.to_string())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid server name"))?;
    let strict = app.settings().verify_upstream_tls;
    let configs = if strict {
        &app.tls.strict
    } else {
        &app.tls.lax
    };
    let connector = tokio_rustls::TlsConnector::from(configs[alpn as usize].clone());
    let handshake = connector.connect(name.clone(), tcp);
    let stream = step(
        connect_limit(app),
        "TLS handshake with the server",
        handshake,
    )
    .await?;
    let conn = stream.get_ref().1;
    let verified = strict
        || conn.peer_certificates().is_some_and(|certs| {
            certs.split_first().is_some_and(|(end, rest)| {
                app.tls
                    .verifier
                    .verify_server_cert(end, rest, &name, &[], UnixTime::now())
                    .is_ok()
            })
        });
    let info = TlsInfo {
        version: conn
            .protocol_version()
            .and_then(|v| v.as_str())
            .unwrap_or("?")
            .replace('_', "."),
        cipher: conn
            .negotiated_cipher_suite()
            .and_then(|c| c.suite().as_str())
            .unwrap_or("?")
            .to_string(),
        verified,
    };
    let h2 = conn.alpn_protocol() == Some(b"h2");
    Ok((Box::new(stream), info, h2))
}
