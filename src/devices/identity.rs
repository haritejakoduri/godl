//! What a godl proves itself to another by: a key made once, and TLS that
//! takes no one's word for whose it is but its own fingerprint. There's no
//! authority to ask on a home network, so names and dates in a certificate
//! mean nothing here.

use std::{fmt, fs, path::Path, sync::Arc};

use anyhow::{Context, Result};
use rcgen::{CertificateParams, DnType, KeyPair};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName, Error, ServerConfig, SignatureScheme,
    client::{
        Resumption,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::{CryptoProvider, aws_lc_rs, verify_tls13_signature},
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime, pem::PemObject},
    server::danger::{ClientCertVerified, ClientCertVerifier},
    version::TLS13,
};
use sha2::{Digest, Sha256};

use crate::paths;

const FILE: &str = "device.pem";

/// A godl's fingerprint: the SHA-256 of its certificate.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Print(pub [u8; 32]);

impl Print {
    pub fn of(cert: &CertificateDer) -> Self {
        Self(Sha256::digest(cert).into())
    }

    pub fn parse(s: &str) -> Option<Self> {
        hex::decode(s).ok()?.try_into().ok().map(Self)
    }
}

impl fmt::Display for Print {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex::encode(self.0))
    }
}
impl fmt::Debug for Print {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self}")
    }
}

pub struct Identity {
    pub print: Print,
    cert: CertificateDer<'static>,
    key: PrivatePkcs8KeyDer<'static>,
}

impl Identity {
    /// This godl's own, made on first use.
    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(FILE);
        if let Ok(pem) = fs::read(&path)
            && let (Ok(cert), Ok(key)) = (CertificateDer::from_pem_slice(&pem), PrivatePkcs8KeyDer::from_pem_slice(&pem))
        {
            return Ok(Self { print: Print::of(&cert), cert, key });
        }
        let key = KeyPair::generate()?;
        let mut p = CertificateParams::default();
        p.distinguished_name = rcgen::DistinguishedName::new();
        p.distinguished_name.push(DnType::CommonName, "godl");
        let cert = p.self_signed(&key)?;
        paths::write_private(&path, format!("{}{}", cert.pem(), key.serialize_pem()).as_bytes())
            .with_context(|| format!("writing {}", path.display()))?;
        let cert = cert.der().clone();
        Ok(Self { print: Print::of(&cert), cert, key: key.serialize_der().into() })
    }

    fn key(&self) -> PrivateKeyDer<'static> {
        self.key.clone_key().into()
    }

    /// For answering. Whoever calls has to have a key; whether it's one we
    /// know is looked at after that.
    pub fn server(&self) -> Result<Arc<ServerConfig>> {
        let mut c = ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&TLS13])?
            .with_client_cert_verifier(Arc::new(Pinned(None)))
            .with_single_cert(vec![self.cert.clone()], self.key())?;
        c.send_tls13_tickets = 0;
        Ok(Arc::new(c))
    }

    /// For calling the one with this fingerprint, or whoever answers.
    pub fn client(&self, who: Option<Print>) -> Result<Arc<ClientConfig>> {
        let mut c = ClientConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned(who)))
            .with_client_auth_cert(vec![self.cert.clone()], self.key())?;
        c.resumption = Resumption::disabled();
        c.enable_sni = false;
        Ok(Arc::new(c))
    }
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(aws_lc_rs::default_provider())
}

/// Takes only the certificate with this fingerprint. With none given, any:
/// the other end still proves that the key is its own, and what it's worth
/// is for the pairing, or the list of devices, to say.
#[derive(Debug)]
struct Pinned(Option<Print>);

impl Pinned {
    fn check(&self, cert: &CertificateDer) -> Result<(), Error> {
        match self.0 {
            Some(want) if want != Print::of(cert) => Err(CertificateError::ApplicationVerificationFailure.into()),
            _ => Ok(()),
        }
    }

    fn signed(&self, message: &[u8], cert: &CertificateDer, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, dss, &aws_lc_rs::default_provider().signature_verification_algorithms)
    }

    fn schemes(&self) -> Vec<SignatureScheme> {
        aws_lc_rs::default_provider().signature_verification_algorithms.supported_schemes()
    }
}

fn no_tls12() -> Result<HandshakeSignatureValid, Error> {
    Err(Error::General("only TLS 1.3 is spoken here".into()))
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.check(cert).map(|()| ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        no_tls12()
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        cert: &CertificateDer,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.signed(m, cert, dss)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes()
    }
}

impl ClientCertVerifier for Pinned {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(&self, cert: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: UnixTime) -> Result<ClientCertVerified, Error> {
        self.check(cert).map(|()| ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        no_tls12()
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        cert: &CertificateDer,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.signed(m, cert, dss)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn made_once_and_kept_private() {
        let d = tempfile::tempdir().unwrap();
        let first = Identity::load(d.path()).unwrap();
        assert_eq!(Identity::load(d.path()).unwrap().print, first.print);
        assert_eq!(Print::parse(&first.print.to_string()), Some(first.print));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(d.path().join(FILE)).unwrap().permissions().mode() & 0o077, 0);
        }
    }
}
