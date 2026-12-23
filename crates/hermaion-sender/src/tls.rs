use crate::types::TlsInfo;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::{ring, CryptoProvider};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, RootCertStore, SignatureScheme,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

/// Trust anchors: the system store plus optional extra DER certificates. Loaded on first use;
/// clones share the loaded store.
#[derive(Clone)]
pub struct TrustStore {
    system: bool,
    extra: Vec<Vec<u8>>,
    loaded: Arc<OnceLock<Arc<RootCertStore>>>,
}

impl Default for TrustStore {
    fn default() -> Self {
        TrustStore {
            system: true,
            extra: Vec::new(),
            loaded: Arc::default(),
        }
    }
}

impl std::fmt::Debug for TrustStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrustStore")
            .field("system", &self.system)
            .field("extra", &self.extra.len())
            .finish()
    }
}

impl TrustStore {
    /// Only the given DER certificates, without the system store.
    pub fn only(ders: Vec<Vec<u8>>) -> Self {
        TrustStore {
            system: false,
            extra: ders,
            loaded: Arc::default(),
        }
    }

    /// The system store plus the given DER certificates.
    pub fn system_and(ders: Vec<Vec<u8>>) -> Self {
        TrustStore {
            extra: ders,
            ..Default::default()
        }
    }

    fn roots(&self) -> Arc<RootCertStore> {
        self.loaded
            .get_or_init(|| {
                let mut store = RootCertStore::empty();
                if self.system {
                    store.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
                }
                store.add_parsable_certificates(
                    self.extra.iter().cloned().map(CertificateDer::from),
                );
                Arc::new(store)
            })
            .clone()
    }
}

/// Records whether verification passes, and only enforces it when asked to.
#[derive(Debug)]
struct Recorder {
    inner: Option<Arc<WebPkiServerVerifier>>,
    provider: Arc<CryptoProvider>,
    enforce: bool,
    failed: Arc<AtomicBool>,
}

impl Recorder {
    fn judge<T>(
        &self,
        result: Result<T, rustls::Error>,
        accept: impl FnOnce() -> T,
    ) -> Result<T, rustls::Error> {
        match result {
            Err(e) => {
                self.failed.store(true, Ordering::Relaxed);
                if self.enforce {
                    Err(e)
                } else {
                    Ok(accept())
                }
            }
            ok => ok,
        }
    }
}

impl ServerCertVerifier for Recorder {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let result = match &self.inner {
            Some(v) => v.verify_server_cert(end_entity, intermediates, server_name, ocsp, now),
            None => Err(rustls::Error::General("no trust anchors".into())),
        };
        self.judge(result, ServerCertVerified::assertion)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let result = rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        );
        self.judge(result, HandshakeSignatureValid::assertion)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let result = rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        );
        self.judge(result, HandshakeSignatureValid::assertion)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// A client config for one connection (so no session resumption skips verification).
pub(crate) fn client_config(
    trust: &TrustStore,
    enforce: bool,
    alpn: &[u8],
) -> Result<(Arc<ClientConfig>, Arc<AtomicBool>), rustls::Error> {
    // Deprecated only for lacking post-quantum key exchange; aws-lc needs a toolchain we lack.
    #[allow(deprecated)]
    let provider = Arc::new(ring::default_provider());
    let failed = Arc::new(AtomicBool::new(false));
    let inner = WebPkiServerVerifier::builder_with_provider(trust.roots(), provider.clone())
        .build()
        .ok();
    let recorder = Recorder {
        inner,
        provider: provider.clone(),
        enforce,
        failed: failed.clone(),
    };
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(recorder))
        .with_no_client_auth();
    config.alpn_protocols = vec![alpn.to_vec()];
    Ok((Arc::new(config), failed))
}

pub(crate) fn info(conn: &ClientConnection, verified: bool) -> TlsInfo {
    let version = match conn.protocol_version() {
        Some(rustls::ProtocolVersion::TLSv1_3) => "TLSv1.3".to_string(),
        Some(rustls::ProtocolVersion::TLSv1_2) => "TLSv1.2".to_string(),
        other => format!("{other:?}"),
    };
    let cipher = conn
        .negotiated_cipher_suite()
        .map(|s| format!("{:?}", s.suite()))
        .unwrap_or_default();
    TlsInfo {
        version,
        cipher,
        verified,
    }
}
