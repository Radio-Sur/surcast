//! Reading, checking and creating certificates.

use std::net::IpAddr;
use std::sync::{Arc, LazyLock};

use chrono::{DateTime, Datelike, TimeDelta, Utc};
use rcgen::{CertificateParams, DnType, ExtendedKeyUsagePurpose, KeyPair, KeyUsagePurpose};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio_rustls::rustls::crypto::{ring, CryptoProvider};
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::sign::{CertifiedKey, SingleCertAndKey};
use tokio_rustls::rustls::{Error as TlsError, InconsistentKeys, ServerConfig};
use x509_parser::prelude::{FromDer, GeneralName, X509Certificate};

/// How long a certificate made here lasts.
const SELF_SIGNED_DAYS: i64 = 3650;

static PROVIDER: LazyLock<Arc<CryptoProvider>> = LazyLock::new(|| Arc::new(ring::default_provider()));

/// What is wrong with the certificate or the HTTPS port. Clients translate
/// it; it never contains what was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    /// The file with the certificate cannot be read.
    CertificateUnreadable,
    KeyUnreadable,
    /// Not a certificate in PEM format.
    CertificateInvalid,
    /// No private key in PEM format without a password.
    KeyInvalid,
    KeyMismatch,
    /// Browsers refuse certificates without names or addresses.
    NamesMissing,
    Expired,
    NotYetValid,
    /// The HTTPS port is taken or not allowed.
    PortUnavailable,
}

impl Problem {
    pub fn describe(self) -> &'static str {
        match self {
            Self::CertificateUnreadable => "The certificate file cannot be read",
            Self::KeyUnreadable => "The private key file cannot be read",
            Self::CertificateInvalid => "This is not a certificate in PEM format",
            Self::KeyInvalid => "This is not a supported private key in PEM format without a password",
            Self::KeyMismatch => "The private key does not belong to the first certificate",
            Self::NamesMissing => "The certificate names no address",
            Self::Expired => "The certificate has expired",
            Self::NotYetValid => "The certificate is not valid yet",
            Self::PortUnavailable => "The HTTPS port is not available",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CertificateDetails {
    pub subject: String,
    pub issuer: String,
    /// Host names and IP addresses it is valid for.
    pub names: Vec<String>,
    pub not_before: DateTime<Utc>,
    pub not_after: DateTime<Utc>,
    pub self_signed: bool,
    pub fingerprint_sha256: String,
}

/// A certificate with its key, ready to serve.
pub struct Certificate {
    pub details: CertificateDetails,
    /// For browsers. A new certificate comes with a new configuration, and so
    /// without the sessions of the old one: resuming one of those would skip
    /// the new certificate.
    pub https: Arc<ServerConfig>,
    /// For DJ software.
    pub live: Arc<ServerConfig>,
}

impl Certificate {
    /// The certificate of this server has to come first, then the chain.
    pub fn parse(certificate_pem: &[u8], key_pem: &[u8]) -> Result<Self, Problem> {
        let chain = CertificateDer::pem_slice_iter(certificate_pem)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| Problem::CertificateInvalid)?;
        let own = chain.first().ok_or(Problem::CertificateInvalid)?;
        let details = CertificateDetails::read(own).ok_or(Problem::CertificateInvalid)?;
        if chain.iter().any(|certificate| X509Certificate::from_der(certificate).is_err()) {
            return Err(Problem::CertificateInvalid);
        }
        let key = PrivateKeyDer::from_pem_slice(key_pem).map_err(|_| Problem::KeyInvalid)?;
        let key = ring::sign::any_supported_type(&key).map_err(|_| Problem::KeyInvalid)?;
        let certified = CertifiedKey::new(chain, key);
        certified.keys_match().map_err(|error| match error {
            TlsError::InconsistentKeys(InconsistentKeys::KeyMismatch) => Problem::KeyMismatch,
            _ => Problem::CertificateInvalid,
        })?;
        if details.names.is_empty() {
            return Err(Problem::NamesMissing);
        }

        let resolver = Arc::new(SingleCertAndKey::from(certified));
        let config = |protocols: &[&[u8]]| {
            let mut config = ServerConfig::builder_with_provider(PROVIDER.clone())
                .with_safe_default_protocol_versions()
                .expect("ring supports the default versions")
                .with_no_client_auth()
                .with_cert_resolver(resolver.clone());
            config.alpn_protocols = protocols.iter().map(|name| name.to_vec()).collect();
            Arc::new(config)
        };
        Ok(Self {
            details,
            https: config(&[b"h2", b"http/1.1"]),
            live: config(&[]),
        })
    }

    pub fn check_validity(&self, now: DateTime<Utc>) -> Result<(), Problem> {
        if now > self.details.not_after {
            Err(Problem::Expired)
        } else if now < self.details.not_before {
            Err(Problem::NotYetValid)
        } else {
            Ok(())
        }
    }
}

impl CertificateDetails {
    fn read(der: &CertificateDer<'_>) -> Option<Self> {
        let (_, certificate) = X509Certificate::from_der(der).ok()?;
        let name = |name: &x509_parser::x509::X509Name<'_>| {
            let common = name.iter_common_name().next().and_then(|name| name.as_str().ok());
            common.map_or_else(|| name.to_string(), str::to_owned)
        };
        let names = certificate.subject_alternative_name().ok()?;
        let names = names.map_or(&[][..], |extension| &extension.value.general_names);
        let validity = certificate.validity();
        Some(Self {
            subject: name(certificate.subject()),
            issuer: name(certificate.issuer()),
            names: names.iter().filter_map(readable_name).collect(),
            not_before: DateTime::from_timestamp(validity.not_before.timestamp(), 0)?,
            not_after: DateTime::from_timestamp(validity.not_after.timestamp(), 0)?,
            self_signed: certificate.subject().as_raw() == certificate.issuer().as_raw(),
            fingerprint_sha256: hex::encode(Sha256::digest(der)),
        })
    }
}

fn readable_name(name: &GeneralName<'_>) -> Option<String> {
    match name {
        GeneralName::DNSName(name) => Some((*name).to_owned()),
        GeneralName::IPAddress(bytes) => <[u8; 4]>::try_from(*bytes)
            .map(IpAddr::from)
            .or_else(|_| <[u8; 16]>::try_from(*bytes).map(IpAddr::from))
            .ok()
            .map(|address| address.to_string()),
        _ => None,
    }
}

/// A certificate and its key in PEM format. Not printable on purpose.
#[derive(Clone)]
pub struct PemPair {
    pub certificate: String,
    pub key: String,
}

/// Creates a certificate for `names`, as returned by [`normalize_name`].
pub fn self_signed(names: Vec<String>, now: DateTime<Utc>) -> Result<PemPair, rcgen::Error> {
    let day = |date: DateTime<Utc>| rcgen::date_time_ymd(date.year(), date.month() as u8, date.day() as u8);
    let mut params = CertificateParams::new(names.clone())?;
    params.distinguished_name.push(DnType::CommonName, names[0].as_str());
    // Clocks of other devices may be behind.
    params.not_before = day(now - TimeDelta::days(1));
    params.not_after = day(now + TimeDelta::days(SELF_SIGNED_DAYS));
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let key = KeyPair::generate()?;
    Ok(PemPair {
        certificate: params.self_signed(&key)?.pem(),
        key: key.serialize_pem(),
    })
}

/// A host name the way certificates contain it, or an IP address. `None` for
/// anything else, such as a whole URL.
pub fn normalize_name(name: &str) -> Option<String> {
    let name = name.trim();
    if let Ok(address) = name.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
        return Some(address.to_string());
    }
    if name.is_empty() || name.contains(['/', ':', '@', '?', '#', '\\', '%']) {
        return None;
    }
    let url = reqwest::Url::parse(&format!("https://{name}/")).ok()?;
    let host = url.host_str()?;
    let labels = host.strip_prefix("*.").unwrap_or(host);
    let valid = labels.len() <= 253
        && labels.split('.').all(|label| {
            (1..=63).contains(&label.len()) && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
        });
    valid.then(|| host.to_owned())
}

#[cfg(test)]
mod tests {
    use rcgen::{PKCS_ECDSA_P384_SHA384, PKCS_ED25519};

    use super::*;

    fn pair(names: &[&str]) -> PemPair {
        self_signed(names.iter().map(|name| name.to_string()).collect(), Utc::now()).unwrap()
    }

    fn parse(certificate: &str, key: &str) -> Result<Certificate, Problem> {
        Certificate::parse(certificate.as_bytes(), key.as_bytes())
    }

    #[test]
    fn a_created_certificate_describes_itself() {
        let now = Utc::now();
        let pair = pair(&["radio.example.com", "192.168.1.5", "2001:db8::1"]);
        let certificate = parse(&pair.certificate, &pair.key).ok().unwrap();
        let details = &certificate.details;
        assert_eq!(details.names, ["radio.example.com", "192.168.1.5", "2001:db8::1"]);
        assert_eq!(
            (details.subject.as_str(), details.issuer.as_str()),
            ("radio.example.com", "radio.example.com")
        );
        assert!(details.self_signed);
        assert_eq!(certificate.check_validity(now), Ok(()));
        assert_eq!(certificate.check_validity(now - TimeDelta::days(3)), Err(Problem::NotYetValid));
        assert_eq!(certificate.check_validity(now + TimeDelta::days(9 * 365)), Ok(()));
        assert_eq!(certificate.check_validity(now + TimeDelta::days(11 * 365)), Err(Problem::Expired));
    }

    /// Made with `openssl genrsa -traditional`, `openssl ecparam -genkey` and
    /// `openssl req -x509`.
    #[test]
    fn keys_in_every_usual_format_are_read() {
        for (certificate, key, header) in [
            (
                include_str!("testdata/rsa.crt"),
                include_str!("testdata/rsa-pkcs1.key"),
                "BEGIN RSA PRIVATE KEY",
            ),
            (
                include_str!("testdata/ec.crt"),
                include_str!("testdata/ec-sec1.key"),
                "BEGIN EC PRIVATE KEY",
            ),
        ] {
            assert!(key.contains(header));
            let names = parse(certificate, key).ok().unwrap().details.names;
            assert_eq!(names, ["radio.test"]);
        }
        for algorithm in [&PKCS_ECDSA_P384_SHA384, &PKCS_ED25519] {
            let key = KeyPair::generate_for(algorithm).unwrap();
            let certificate = CertificateParams::new(vec!["radio.test".into()])
                .unwrap()
                .self_signed(&key)
                .unwrap();
            assert!(parse(&certificate.pem(), &key.serialize_pem()).is_ok());
        }
    }

    #[test]
    fn problems_are_told_apart() {
        let one = pair(&["one.test"]);
        let other = pair(&["other.test"]);
        let key = KeyPair::generate().unwrap();
        let nameless = CertificateParams::new(vec![]).unwrap().self_signed(&key).unwrap().pem();
        let half = &one.certificate[..one.certificate.len() / 2];
        let garbage = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
        for (certificate, key, problem) in [
            (one.certificate.as_str(), other.key.as_str(), Problem::KeyMismatch),
            // The chain in the wrong order.
            (&format!("{}{}", other.certificate, one.certificate), &one.key, Problem::KeyMismatch),
            (&one.key, &one.key, Problem::CertificateInvalid),
            ("", &one.key, Problem::CertificateInvalid),
            (half, &one.key, Problem::CertificateInvalid),
            (garbage, &one.key, Problem::CertificateInvalid),
            (&format!("{}{garbage}", one.certificate), &one.key, Problem::CertificateInvalid),
            (&one.certificate, &one.certificate, Problem::KeyInvalid),
            (
                &one.certificate,
                "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n",
                Problem::KeyInvalid,
            ),
            (&nameless, &key.serialize_pem(), Problem::NamesMissing),
        ] {
            assert_eq!(parse(certificate, key).err(), Some(problem), "{certificate}");
        }
    }

    #[test]
    fn names_are_hosts_and_addresses_only() {
        for (name, normalized) in [
            (" Radio.Example.COM ", "radio.example.com"),
            ("żółw.pl", "xn--w-uga1v8h.pl"),
            ("*.example.com", "*.example.com"),
            ("[::1]", "::1"),
            ("10.0.0.7", "10.0.0.7"),
            ("nas_1", "nas_1"),
        ] {
            assert_eq!(normalize_name(name).as_deref(), Some(normalized));
        }
        for name in [
            "",
            "https://radio.example.com",
            "radio.example.com:3443",
            "a b",
            "a..b",
            "*.*.com",
            "x@y",
            "a/b",
        ] {
            assert_eq!(normalize_name(name), None, "{name}");
        }
    }
}
