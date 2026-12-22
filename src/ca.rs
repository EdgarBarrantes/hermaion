//! The Hermes root CA and the leaf certificates made with it.

use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, SerialNumber,
};
use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use time::{Duration, OffsetDateTime};

/// Cached hosts before the cache is emptied (only reached by scans of many names).
const CACHE_MAX: usize = 4096;

pub struct Ca {
    pub cert_pem: String,
    pub cert_der: CertificateDer<'static>,
    pub sha256: String,
    issuer: Issuer<'static, KeyPair>,
    /// One key shared by every leaf: making keys per host would only cost time.
    leaf_key: KeyPair,
    leaf_signer: Arc<dyn rustls::sign::SigningKey>,
    cache: RwLock<HashMap<(String, bool), Arc<ServerConfig>>>,
}

#[derive(Debug)]
struct Fixed(Arc<CertifiedKey>);

impl ResolvesServerCert for Fixed {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.0.clone())
    }
}

fn ca_params() -> CertificateParams {
    let mut p = CertificateParams::default();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, "Hermes Root CA");
    dn.push(DnType::OrganizationName, "Hermes (local testing proxy)");
    p.distinguished_name = dn;
    p.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    p.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    p.not_before = OffsetDateTime::now_utc() - Duration::days(2);
    p.not_after = OffsetDateTime::now_utc() + Duration::days(3650);
    p.serial_number = Some(random_serial());
    p
}

fn random_serial() -> SerialNumber {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 16];
    // The system random source failing is not something to limp past.
    ring::rand::SystemRandom::new()
        .fill(&mut b)
        .expect("system random source");
    b[0] &= 0x7f;
    SerialNumber::from_slice(&b)
}

fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("creating {}", path.display()))?;
    f.write_all(data)?;
    Ok(())
}

impl Ca {
    pub fn load_or_create(dir: &Path) -> Result<Ca> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let cert_path = dir.join("ca.pem");
        let key_path = dir.join("ca.key");
        if !cert_path.exists() || !key_path.exists() {
            let key = KeyPair::generate()?;
            let cert = ca_params().self_signed(&key)?;
            let _ = std::fs::remove_file(&key_path);
            write_private(&key_path, key.serialize_pem().as_bytes())?;
            std::fs::write(&cert_path, cert.pem())?;
        }
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600))?;
        let cert_pem = std::fs::read_to_string(&cert_path)?;
        let cert_der = CertificateDer::from_pem_slice(cert_pem.as_bytes())
            .context("reading the CA certificate")?;
        let key = KeyPair::from_pem(&std::fs::read_to_string(&key_path)?)
            .context("reading the CA key")?;
        let issuer = Issuer::from_ca_cert_der(&cert_der, key)?;
        let leaf_key = KeyPair::generate()?;
        let leaf_signer = rustls::crypto::ring::sign::any_supported_type(&PrivateKeyDer::Pkcs8(
            PrivatePkcs8KeyDer::from(leaf_key.serialize_der()),
        ))?;
        let sha256 = ring::digest::digest(&ring::digest::SHA256, &cert_der)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":");
        Ok(Ca {
            cert_pem,
            cert_der,
            sha256,
            issuer,
            leaf_key,
            leaf_signer,
            cache: RwLock::default(),
        })
    }

    /// TLS server settings presenting a certificate for `host`, offering h2 if asked.
    pub fn server_config(&self, host: &str, h2: bool) -> Result<Arc<ServerConfig>> {
        let host = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        let key = (host, h2);
        if let Some(c) = self.cache.read().unwrap().get(&key) {
            return Ok(c.clone());
        }
        let certified = Arc::new(CertifiedKey::new(
            vec![self.leaf(&key.0)?, self.cert_der.clone()],
            self.leaf_signer.clone(),
        ));
        let mut config = ServerConfig::builder_with_provider(crate::proxy::upstream::crypto())
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(Fixed(certified)));
        if h2 {
            config.alpn_protocols.push(b"h2".to_vec());
        }
        config.alpn_protocols.push(b"http/1.1".to_vec());
        let config = Arc::new(config);
        let mut cache = self.cache.write().unwrap();
        if cache.len() >= CACHE_MAX {
            cache.clear();
        }
        cache.insert(key, config.clone());
        Ok(config)
    }

    fn leaf(&self, host: &str) -> Result<CertificateDer<'static>> {
        // `new` turns IP addresses into IP SANs and anything else into DNS SANs.
        let mut p = CertificateParams::new(vec![host.to_string()])?;
        let mut dn = DistinguishedName::new();
        dn.push(
            DnType::CommonName,
            host.chars().take(64).collect::<String>(),
        );
        p.distinguished_name = dn;
        p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        p.use_authority_key_identifier_extension = true;
        p.not_before = OffsetDateTime::now_utc() - Duration::days(2);
        p.not_after = OffsetDateTime::now_utc() + Duration::days(365);
        p.serial_number = Some(random_serial());
        Ok(p.signed_by(&self.leaf_key, &self.issuer)?.der().clone())
    }
}
