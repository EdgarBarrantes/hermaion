//! The Hermaion root CA and the leaf certificates made with it.

use std::collections::HashMap;
use std::io::Write;
use std::net::IpAddr;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, PublicKeyData, SerialNumber,
};
use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use time::{Duration, OffsetDateTime};

/// Host certificates kept; the one unused the longest makes room.
const CACHE_MAX: usize = 1024;

/// A host's certificate and when it was last asked for.
struct Leaf {
    key: Arc<CertifiedKey>,
    used: AtomicU64,
}

#[derive(Default)]
struct Cache {
    leaves: RwLock<HashMap<String, Leaf>>,
    clock: AtomicU64,
}

impl Cache {
    fn tick(&self) -> u64 {
        self.clock.fetch_add(1, Ordering::Relaxed)
    }

    fn get(&self, host: &str) -> Option<Arc<CertifiedKey>> {
        let leaves = self.leaves.read().unwrap();
        let leaf = leaves.get(host)?;
        leaf.used.store(self.tick(), Ordering::Relaxed);
        Some(leaf.key.clone())
    }

    fn put(&self, host: String, key: Arc<CertifiedKey>, max: usize) {
        let mut leaves = self.leaves.write().unwrap();
        if leaves.len() >= max && !leaves.contains_key(&host) {
            let oldest = leaves
                .iter()
                .min_by_key(|(_, l)| l.used.load(Ordering::Relaxed))
                .map(|(host, _)| host.clone());
            if let Some(oldest) = oldest {
                leaves.remove(&oldest);
            }
        }
        let used = AtomicU64::new(self.tick());
        leaves.insert(host, Leaf { key, used });
    }
}

/// The name a certificate can be made for: an IP address, or a DNS host name (never a
/// wildcard), in lower case and without brackets or the final dot.
fn leaf_name(host: &str) -> Option<String> {
    let host = host.strip_prefix('[').unwrap_or(host);
    let host = host.strip_suffix(']').unwrap_or(host);
    if host.len() > 254 {
        return None;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Some(ip.to_string());
    }
    let name = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    let label = |l: &str| {
        (1..=63).contains(&l.len())
            && l.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    (name.len() <= 253 && name.split('.').all(label)).then_some(name)
}

pub struct Ca {
    pub cert_pem: String,
    pub cert_der: CertificateDer<'static>,
    pub sha256: String,
    /// Base64 SHA-256 of the public key (SPKI), the form browsers take in their flags.
    pub spki_sha256: String,
    issuer: Issuer<'static, KeyPair>,
    /// One key shared by every leaf: making keys per host would only cost time.
    leaf_key: KeyPair,
    leaf_signer: Arc<dyn rustls::sign::SigningKey>,
    cache: Cache,
    /// Without and with h2. A connection gets a copy with its host's certificate, so the
    /// session store is shared.
    base: [ServerConfig; 2],
}

/// Presents one certificate, or none: the handshake then ends with an alert.
#[derive(Debug)]
struct Fixed(Option<Arc<CertifiedKey>>);

impl ResolvesServerCert for Fixed {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.0.clone()
    }
}

fn ca_params() -> CertificateParams {
    let mut p = CertificateParams::default();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, "Hermaion Root CA");
    dn.push(DnType::OrganizationName, "Hermaion (local testing proxy)");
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

/// The file must not exist; it has its mode from the first byte.
fn write_new(path: &Path, data: &[u8], mode: u32) -> Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .with_context(|| format!("creating {}", path.display()))?;
    f.write_all(data)?;
    Ok(())
}

/// Where both files are, make a new CA; where one is, refuse: replacing a CA that a browser
/// trusts must be the user's decision.
fn create_if_absent(cert_path: &Path, key_path: &Path) -> Result<()> {
    let present = |p: &Path| {
        p.try_exists()
            .with_context(|| format!("looking for {}", p.display()))
    };
    let (cert, key) = (cert_path.display(), key_path.display());
    match (present(cert_path)?, present(key_path)?) {
        (true, true) => Ok(()),
        (true, false) => bail!(
            "the CA key {key} is missing but the certificate {cert} is there. Hermaion does not \
             replace a CA your browser may trust. Either put the key file back, or delete \
             {cert} to have a new CA made (then remove the old one from the browser and trust \
             the new one)."
        ),
        (false, true) => bail!(
            "the CA certificate {cert} is missing but the key {key} is there. Either put the \
             certificate file back, or delete {key} to have a new CA made (then trust the new \
             one in the browser)."
        ),
        (false, false) => {
            let pair = KeyPair::generate()?;
            let certificate = ca_params().self_signed(&pair)?;
            write_new(key_path, pair.serialize_pem().as_bytes(), 0o600)?;
            // Renamed into place, so it is never found half written.
            let temp = cert_path.with_extension("pem.tmp");
            let _ = std::fs::remove_file(&temp);
            write_new(&temp, certificate.pem().as_bytes(), 0o644)?;
            std::fs::rename(&temp, cert_path).with_context(|| format!("creating {cert}"))?;
            tracing::info!("new CA created: {cert} (browsers have to be told to trust it)");
            Ok(())
        }
    }
}

impl Ca {
    pub fn load_or_create(dir: &Path) -> Result<Ca> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .with_context(|| format!("creating {}", dir.display()))?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("restricting {}", dir.display()))?;
        let cert_path = dir.join("ca.pem");
        let key_path = dir.join("ca.key");
        create_if_absent(&cert_path, &key_path)?;
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600))?;
        let cert_pem = std::fs::read_to_string(&cert_path)
            .with_context(|| format!("reading {}", cert_path.display()))?;
        let damaged = || {
            format!(
                "the CA certificate {} is damaged or cut short. Restore it, or delete both it \
                 and {} to have a new CA made",
                cert_path.display(),
                key_path.display()
            )
        };
        let cert_der = CertificateDer::from_pem_slice(cert_pem.as_bytes()).with_context(damaged)?;
        // No part of the file's text goes into an error.
        let key = std::fs::read_to_string(&key_path)
            .ok()
            .and_then(|pem| KeyPair::from_pem(&pem).ok())
            .with_context(|| {
                format!(
                    "the CA key {} cannot be read. Restore it, or delete it and {} to have a \
                     new CA made",
                    key_path.display(),
                    cert_path.display()
                )
            })?;
        let public = key.subject_public_key_info();
        if !cert_der.windows(public.len()).any(|w| w == public) {
            bail!(
                "the CA key {} does not belong to the certificate {}. Put the matching pair \
                 back, or delete both to have a new CA made",
                key_path.display(),
                cert_path.display()
            );
        }
        let spki = ring::digest::digest(&ring::digest::SHA256, &key.subject_public_key_info());
        let spki_sha256 = B64.encode(spki);
        let issuer = Issuer::from_ca_cert_der(&cert_der, key).with_context(damaged)?;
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
        let plain = ServerConfig::builder_with_provider(crate::proxy::upstream::crypto())
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(Fixed(None)));
        let base = [false, true].map(|h2| {
            let mut config = plain.clone();
            if h2 {
                config.alpn_protocols.push(b"h2".to_vec());
            }
            config.alpn_protocols.push(b"http/1.1".to_vec());
            config
        });
        Ok(Ca {
            base,
            cert_pem,
            cert_der,
            sha256,
            spki_sha256,
            issuer,
            leaf_key,
            leaf_signer,
            cache: Cache::default(),
        })
    }

    /// TLS server settings presenting a certificate for `host`, offering h2 if asked. An
    /// error when `host` is not something to sign a certificate for.
    pub fn server_config(&self, host: &str, h2: bool) -> Result<Arc<ServerConfig>> {
        let Some(name) = leaf_name(host) else {
            let shown: String = host.chars().take(64).collect();
            bail!("no certificate for {shown:?}: not a host name or IP address");
        };
        let certified = match self.cache.get(&name) {
            Some(c) => c,
            None => {
                let certified = Arc::new(CertifiedKey::new(
                    vec![self.leaf(&name)?, self.cert_der.clone()],
                    self.leaf_signer.clone(),
                ));
                self.cache.put(name, certified.clone(), CACHE_MAX);
                certified
            }
        };
        let mut config = self.base[usize::from(h2)].clone();
        config.cert_resolver = Arc::new(Fixed(Some(certified)));
        Ok(Arc::new(config))
    }

    /// Settings with no certificate: the client gets a TLS alert.
    pub fn refusing_config(&self) -> Arc<ServerConfig> {
        Arc::new(self.base[0].clone())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cache_drops_the_name_unused_the_longest() {
        let dir = tempfile::tempdir().unwrap();
        let ca = Ca::load_or_create(dir.path()).unwrap();
        let key = Arc::new(CertifiedKey::new(
            vec![ca.cert_der.clone()],
            ca.leaf_signer.clone(),
        ));
        let cache = Cache::default();
        cache.put("a".into(), key.clone(), 2);
        cache.put("b".into(), key.clone(), 2);
        assert!(cache.get("a").is_some());
        cache.put("c".into(), key, 2);
        assert!(cache.get("a").is_some() && cache.get("c").is_some());
        assert!(cache.get("b").is_none());
    }
}
