//! The contract's transports, with their URI schemes, and the certificates for
//! the secure ones.

use std::fs;
use std::io::BufReader;
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use rustls::client::{ServerCertVerifier, WebPkiVerifier};
use rustls::{Certificate, RootCertStore, ServerName};
use webrtc_dtls::config::{ClientAuthType, Config, ExtendedMasterSecretType};
use webrtc_dtls::crypto::{Certificate as DtlsCertificate, CryptoPrivateKey};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Udp,
    Dtls,
    None,
}

#[derive(Debug, Clone, Copy)]
pub struct Transport {
    pub id: &'static str,
    pub scheme: &'static str,
    pub secure: bool,
    pub port_offset: u16,
    pub kind: Kind,
    /// Why this app can't do it, or None.
    pub unsupported: Option<&'static str>,
}

const NO_TCP: &str = "coap-rs has no CoAP over TCP (RFC 8323)";

pub const TRANSPORTS: &[Transport] = &[
    Transport {
        id: "udp",
        scheme: "coap",
        secure: false,
        port_offset: 0,
        kind: Kind::Udp,
        unsupported: None,
    },
    Transport {
        id: "tcp",
        scheme: "coap+tcp",
        secure: false,
        port_offset: 0,
        kind: Kind::None,
        unsupported: Some(NO_TCP),
    },
    Transport {
        id: "sctp",
        scheme: "coap+sctp",
        secure: false,
        port_offset: 0,
        kind: Kind::None,
        unsupported: Some("coap-rs has no SCTP transport"),
    },
    Transport {
        id: "dtls",
        scheme: "coaps",
        secure: true,
        port_offset: 1,
        kind: Kind::Dtls,
        unsupported: None,
    },
    Transport {
        id: "tls",
        scheme: "coaps+tcp",
        secure: true,
        port_offset: 1,
        kind: Kind::None,
        unsupported: Some("coap-rs has no CoAP over TCP, so no TLS"),
    },
    Transport {
        id: "dtls-sctp",
        scheme: "coaps+sctp",
        secure: true,
        port_offset: 1,
        kind: Kind::None,
        unsupported: Some("coap-rs has no SCTP transport, so no DTLS over SCTP (RFC 6083)"),
    },
    Transport {
        id: "dtls-group-sctp",
        scheme: "coaps+sctp-group",
        secure: true,
        port_offset: 1,
        kind: Kind::None,
        unsupported: Some(
            "coap-rs has no SCTP transport, no SCTP multicast and no DTLS group keys",
        ),
    },
];

pub fn by_id(id: &str) -> Result<Transport, String> {
    TRANSPORTS
        .iter()
        .find(|t| t.id == id.to_ascii_lowercase())
        .copied()
        .ok_or_else(|| {
            format!(
                "unknown transport '{id}' (udp, tcp, sctp, dtls, tls, dtls-sctp, dtls-group-sctp)"
            )
        })
}

pub fn by_scheme(uri: &str) -> Result<Transport, String> {
    let scheme = uri.split("://").next().unwrap_or("");
    TRANSPORTS
        .iter()
        .find(|t| t.scheme == scheme)
        .copied()
        .ok_or_else(|| format!("unknown URI scheme in {uri}"))
}

/// This node's key and certificate, and the CA it trusts: DIR/NAME.key,
/// DIR/NAME.crt and DIR/ca.crt, as ../pki/make-pki.sh writes them.
#[derive(Clone)]
pub struct Pki {
    certs: Vec<Certificate>,
    key_der: Vec<u8>,
    roots: RootCertStore,
}

fn pem_certs(path: &Path) -> Result<Vec<Certificate>, String> {
    let f = fs::File::open(path)
        .map_err(|e| format!("{}: {e} (make it with pki/make-pki.sh)", path.display()))?;
    rustls_pemfile::certs(&mut BufReader::new(f))
        .map(|c| {
            c.map(|c| Certificate(c.to_vec()))
                .map_err(|e| e.to_string())
        })
        .collect()
}

impl Pki {
    pub fn load(dir: Option<&str>, name: &str) -> Result<Option<Pki>, String> {
        let Some(dir) = dir else { return Ok(None) };
        let dir = Path::new(dir);
        let certs = pem_certs(&dir.join(format!("{name}.crt")))?;
        let key_path = dir.join(format!("{name}.key"));
        let f = fs::File::open(&key_path).map_err(|e| format!("{}: {e}", key_path.display()))?;
        let key_der = rustls_pemfile::pkcs8_private_keys(&mut BufReader::new(f))
            .next()
            .ok_or_else(|| format!("{}: no PKCS #8 key", key_path.display()))?
            .map_err(|e| e.to_string())?
            .secret_pkcs8_der()
            .to_vec();
        let mut roots = RootCertStore::empty();
        for c in pem_certs(&dir.join("ca.crt"))? {
            roots.add(&c).map_err(|e| e.to_string())?;
        }
        Ok(Some(Pki {
            certs,
            key_der,
            roots,
        }))
    }

    fn identity(&self) -> Result<DtlsCertificate, String> {
        let pair = rcgen::KeyPair::from_der(&self.key_der).map_err(|e| e.to_string())?;
        Ok(DtlsCertificate {
            certificate: self.certs.clone(),
            private_key: CryptoPrivateKey::from_key_pair(&pair).map_err(|e| e.to_string())?,
        })
    }

    /// DTLS for a server that requires the client's certificate.
    pub fn dtls_server(&self) -> Result<Config, String> {
        Ok(Config {
            certificates: vec![self.identity()?],
            client_cas: self.roots.clone(),
            client_auth: ClientAuthType::RequireAndVerifyClientCert,
            extended_master_secret: ExtendedMasterSecretType::Request,
            ..Default::default()
        })
    }

    /// DTLS for a client that presents its certificate and checks the
    /// server's against `host`.
    ///
    /// webrtc-dtls checks a server certificate only against a DNS name, and
    /// an IP address isn't one, so `coaps://127.0.0.1` would always fail. Its
    /// own check is off, and rustls's WebPkiVerifier does it instead, from
    /// verify_peer_certificate: the chain against the CA, and the name or the
    /// IP address in subjectAltName.
    pub fn dtls_client(&self, host: &str) -> Result<Config, String> {
        let name = ServerName::try_from(host).map_err(|e| format!("{host}: {e}"))?;
        let verifier = WebPkiVerifier::new(self.roots.clone(), None);
        Ok(Config {
            certificates: vec![self.identity()?],
            roots_cas: self.roots.clone(),
            server_name: host.to_string(),
            insecure_skip_verify: true,
            verify_peer_certificate: Some(Arc::new(move |raw: &[Vec<u8>], _| {
                let certs: Vec<Certificate> = raw.iter().map(|c| Certificate(c.clone())).collect();
                let (end, intermediates) = certs
                    .split_first()
                    .ok_or(webrtc_dtls::Error::ErrServerMustHaveCertificate)?;
                verifier
                    .verify_server_cert(
                        end,
                        intermediates,
                        &name,
                        &mut std::iter::empty(),
                        &[],
                        SystemTime::now(),
                    )
                    .map(|_| ())
                    .map_err(|e| webrtc_dtls::Error::Other(e.to_string()))
            })),
            extended_master_secret: ExtendedMasterSecretType::Request,
            ..Default::default()
        })
    }
}
