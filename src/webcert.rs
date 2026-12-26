//! The certificates godl serves https with. They're self-signed: a real
//! one needs a domain name, which a program on a home network doesn't
//! have. So a browser has to be told to trust it, once per device. In
//! return the password no longer crosses the Wi-Fi in the clear, and a
//! phone will install the page as an app, which takes a secure context.

use std::{
    fs,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result, bail};
use rcgen::{BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose, SanType};
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use x509_parser::{extensions::GeneralName, prelude::FromDer};

use crate::paths;

const CERT_FILE: &str = "webui-cert.pem";
const KEY_FILE: &str = "webui-key.pem";

const DAY: Duration = Duration::from_secs(24 * 3600);
/// Browsers refuse a certificate made for longer than 398 days.
const VALID_FOR: Duration = Duration::from_secs(365 * 24 * 3600);
/// Renewed this long before the end, so a daemon left running doesn't
/// come to serve an expired one.
const RENEW_BEFORE: Duration = Duration::from_secs(30 * 24 * 3600);

pub struct Identity {
    pub tls: Arc<ServerConfig>,
    /// What a device installs to trust it.
    pub pem: String,
}

/// The web interface's certificate, kept in `data_dir` so that a device
/// has to trust it only once. Replaced when it's about to expire or this
/// machine has an address it doesn't name.
pub fn load(data_dir: &Path) -> Result<Identity> {
    load_for(data_dir, &host_addrs(), VALID_FOR)
}

fn load_for(dir: &Path, addrs: &[IpAddr], valid_for: Duration) -> Result<Identity> {
    let (cert, key) = (dir.join(CERT_FILE), dir.join(KEY_FILE));
    // Anything wrong with a stored one means making another, which loses
    // nothing but a device's trust in a certificate that didn't work.
    if let (Ok(pem), Ok(key)) = (fs::read_to_string(&cert), fs::read_to_string(&key))
        && usable(&pem, addrs)
        && let Ok(id) = identity(pem, &key)
    {
        return Ok(id);
    }
    let names = std::iter::once(SanType::DnsName("localhost".try_into()?)).chain(addrs.iter().map(|a| SanType::IpAddress(*a)));
    let (pem, key_pem) = generate("godl", names.collect(), valid_for)?;
    fs::write(&cert, &pem).with_context(|| format!("writing {}", cert.display()))?;
    // Whoever can read this can pose as the page.
    paths::write_private(&key, key_pem.as_bytes()).with_context(|| format!("writing {}", key.display()))?;
    identity(pem, &key_pem)
}

/// A certificate for one run of a shared folder, never stored.
pub fn throwaway(host: &str) -> Result<Identity> {
    let name = match host.parse() {
        Ok(ip) => SanType::IpAddress(ip),
        Err(_) => SanType::DnsName(host.try_into()?),
    };
    let (pem, key) = generate("godl serve (self-signed)", vec![name], VALID_FOR)?;
    identity(pem, &key)
}

/// Someone's own certificate, with any that vouch for it after it.
pub fn from_files(cert: &Path, key: &Path) -> Result<Identity> {
    let read = |p: &Path| fs::read_to_string(p).with_context(|| format!("reading {}", p.display()));
    let pem = read(cert)?;
    if !pem.contains("-----BEGIN CERTIFICATE-----") {
        bail!("{} holds no PEM certificate", cert.display());
    }
    identity(pem, &read(key)?).with_context(|| format!("using {} with {}", cert.display(), key.display()))
}

fn identity(pem: String, key: &str) -> Result<Identity> {
    let chain = CertificateDer::pem_slice_iter(pem.as_bytes()).collect::<Result<_, _>>()?;
    let key = PrivateKeyDer::from_pem_slice(key.as_bytes())?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut tls = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(chain, key)?;
    tls.alpn_protocols = vec![b"http/1.1".into()];
    Ok(Identity { tls: Arc::new(tls), pem })
}

fn generate(name: &str, names: Vec<SanType>, valid_for: Duration) -> Result<(String, String)> {
    let mut p = CertificateParams::default();
    p.distinguished_name = rcgen::DistinguishedName::new();
    p.distinguished_name.push(DnType::CommonName, name);
    p.distinguished_name.push(DnType::OrganizationName, name);
    p.subject_alt_names = names;
    let now = SystemTime::now();
    // Backdated for a device whose clock runs slow.
    p.not_before = (now - DAY / 24).into();
    p.not_after = (now + valid_for).into();
    // Its own issuer, so trusting this one certificate is enough.
    p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    p.key_usages = vec![KeyUsagePurpose::DigitalSignature, KeyUsagePurpose::KeyEncipherment, KeyUsagePurpose::KeyCertSign];
    p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let mut serial = rand::random::<[u8; 16]>();
    serial[0] &= 0x7f; // positive
    p.serial_number = Some(serial.to_vec().into());
    let key = KeyPair::generate()?;
    Ok((p.self_signed(&key)?.pem(), key.serialize_pem()))
}

fn usable(pem: &str, addrs: &[IpAddr]) -> bool {
    let check = || {
        let der = CertificateDer::from_pem_slice(pem.as_bytes()).ok()?;
        let (_, cert) = x509_parser::certificate::X509Certificate::from_der(&der).ok()?;
        let renew = (SystemTime::now() + RENEW_BEFORE).duration_since(SystemTime::UNIX_EPOCH).ok()?;
        let lasts = cert.validity().not_after.timestamp() > renew.as_secs() as i64;
        let names = cert.subject_alternative_name().ok()??;
        let covered = |ip: &IpAddr| {
            let want = match ip {
                IpAddr::V4(a) => a.octets().to_vec(),
                IpAddr::V6(a) => a.octets().to_vec(),
            };
            names.value.general_names.iter().any(|n| matches!(n, GeneralName::IPAddress(have) if *have == want))
        };
        Some(lasts && addrs.iter().all(covered))
    };
    check().unwrap_or(false)
}

/// Every address a browser might reach this machine by.
fn host_addrs() -> Vec<IpAddr> {
    let mut addrs: Vec<IpAddr> = vec![Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()];
    for i in if_addrs::get_if_addrs().unwrap_or_default() {
        let ip = i.ip();
        if !ip.is_loopback() && !i.is_link_local() && !addrs.contains(&ip) {
            addrs.push(ip);
        }
    }
    addrs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ips(s: &[&str]) -> Vec<IpAddr> {
        s.iter().map(|a| a.parse().unwrap()).collect()
    }

    #[test]
    fn makes_what_a_browser_accepts() {
        let d = tempfile::tempdir().unwrap();
        let id = load(d.path()).unwrap();
        let der = CertificateDer::from_pem_slice(id.pem.as_bytes()).unwrap();
        let (_, c) = x509_parser::certificate::X509Certificate::from_der(&der).unwrap();
        assert!(c.validity().is_valid());
        let v = c.validity();
        assert!(v.not_after.timestamp() - v.not_before.timestamp() < 398 * 24 * 3600);
        assert!(c.extended_key_usage().unwrap().unwrap().value.server_auth);
        assert!(c.is_ca());
        assert!(usable(&id.pem, &ips(&["127.0.0.1", "::1"])));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(d.path().join(KEY_FILE)).unwrap().permissions().mode() & 0o077, 0);
        }
    }

    #[test]
    fn a_stored_one_is_kept_until_it_stops_being_good() {
        let d = tempfile::tempdir().unwrap();
        let home = ips(&["127.0.0.1", "192.168.1.10"]);
        let first = load_for(d.path(), &home, RENEW_BEFORE / 2).unwrap().pem;
        let second = load_for(d.path(), &home, VALID_FOR).unwrap().pem;
        assert_ne!(first, second, "about to expire");
        assert_eq!(load_for(d.path(), &home, VALID_FOR).unwrap().pem, second);
        let moved = ips(&["127.0.0.1", "10.0.0.5"]);
        let third = load_for(d.path(), &moved, VALID_FOR).unwrap().pem;
        assert_ne!(second, third, "another network");
        fs::write(d.path().join(KEY_FILE), "garbage").unwrap();
        assert_ne!(load_for(d.path(), &moved, VALID_FOR).unwrap().pem, third);
    }
}
