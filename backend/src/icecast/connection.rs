//! Connections to an Icecast server, plain or over TLS.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpSocket, TcpStream};
use tokio_rustls::rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use tokio_rustls::rustls::crypto::{ring, verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{ClientConfig, DigitallySignedStruct, Error as TlsError, RootCertStore, SignatureScheme};
use tokio_rustls::TlsConnector;

/// Left to itself the kernel grows its buffers to megabytes. Minutes of audio
/// would vanish into them before a frozen server is noticed, and a listener
/// who cannot keep up would fall behind that far.
const SOCKET_BUFFER_BYTES: u32 = 64 * 1024;
/// The same for what TLS holds back while the socket is full.
const TLS_BUFFER_BYTES: usize = 16 * 1024;

/// Where an Icecast server is and whom to take for it.
pub(crate) struct Server {
    https: bool,
    /// IPv6 in brackets.
    host: String,
    port: u16,
    accept_any_certificate: bool,
}

impl Server {
    /// `endpoint` is `host:port` or an http(s) URL without anything behind the
    /// port.
    pub fn new(endpoint: &str, accept_any_certificate: bool) -> Option<Self> {
        let url = if endpoint.contains("://") {
            reqwest::Url::parse(endpoint)
        } else {
            reqwest::Url::parse(&format!("http://{endpoint}"))
        }
        .ok()?;
        let bare =
            url.username().is_empty() && url.password().is_none() && url.query().is_none() && url.fragment().is_none() && url.path() == "/";
        if !bare || !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        Some(Self {
            https: url.scheme() == "https",
            host: url.host_str()?.to_owned(),
            port: url.port_or_known_default()?,
            accept_any_certificate,
        })
    }

    pub fn authority(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    /// Without a trailing slash.
    pub fn url(&self) -> String {
        format!("{}://{}", if self.https { "https" } else { "http" }, self.authority())
    }

    /// Resolves the host, connects and, for https, shakes hands.
    pub async fn connect(&self, limit: Duration) -> Result<Box<dyn IcecastStream>, ConnectError> {
        tokio::time::timeout(limit, self.open())
            .await
            .map_err(|_| ConnectError::Unreachable("connection timed out".to_owned()))?
    }

    async fn open(&self) -> Result<Box<dyn IcecastStream>, ConnectError> {
        let tcp = connect_tcp(&self.authority())
            .await
            .map_err(|error| ConnectError::Unreachable(error.to_string()))?;
        if !self.https {
            return Ok(Box::new(tcp));
        }
        let name = self.host.trim_start_matches('[').trim_end_matches(']').to_owned();
        let name = ServerName::try_from(name).map_err(|error| ConnectError::Unreachable(error.to_string()))?;
        let mut tls = TlsConnector::from(tls_config(self.accept_any_certificate))
            .connect(name, tcp)
            .await
            .map_err(|error| match error.get_ref().and_then(|cause| cause.downcast_ref()) {
                Some(TlsError::InvalidCertificate(reason)) => ConnectError::Certificate(reason.to_string()),
                _ => ConnectError::Unreachable(error.to_string()),
            })?;
        tls.get_mut().1.set_buffer_limit(Some(TLS_BUFFER_BYTES));
        Ok(Box::new(tls))
    }
}

pub(crate) trait IcecastStream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> IcecastStream for T {}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ConnectError {
    Unreachable(String),
    /// Nobody known vouches for the certificate, or it belongs to another
    /// host or has expired.
    Certificate(String),
}

async fn connect_tcp(authority: &str) -> std::io::Result<TcpStream> {
    let mut last_error = None;
    for address in tokio::net::lookup_host(authority).await? {
        let socket = if address.is_ipv4() {
            TcpSocket::new_v4()
        } else {
            TcpSocket::new_v6()
        };
        let attempt = async {
            let socket = socket?;
            socket.set_send_buffer_size(SOCKET_BUFFER_BYTES)?;
            socket.set_recv_buffer_size(SOCKET_BUFFER_BYTES)?;
            socket.connect(address).await
        };
        match attempt.await {
            Ok(stream) => return Ok(stream),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| std::io::Error::other("the host has no address")))
}

/// For the requests to the admin interface, with the same idea of trust.
pub(crate) fn http_client(accept_any_certificate: bool) -> reqwest::ClientBuilder {
    reqwest::Client::builder().use_preconfigured_tls(ClientConfig::clone(&tls_config(accept_any_certificate)))
}

fn tls_config(accept_any_certificate: bool) -> Arc<ClientConfig> {
    static TRUSTED: LazyLock<Arc<ClientConfig>> = LazyLock::new(|| {
        let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Arc::new(config_builder().with_root_certificates(roots).with_no_client_auth())
    });
    static ANY: LazyLock<Arc<ClientConfig>> = LazyLock::new(|| {
        let verifier = Arc::new(AnyCertificate(ring::default_provider()));
        Arc::new(
            config_builder()
                .dangerous()
                .with_custom_certificate_verifier(verifier)
                .with_no_client_auth(),
        )
    });
    if accept_any_certificate { &*ANY } else { &*TRUSTED }.clone()
}

fn config_builder() -> tokio_rustls::rustls::ConfigBuilder<ClientConfig, tokio_rustls::rustls::WantsVerifier> {
    ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("ring supports the default TLS versions")
}

/// Encrypts, but takes the server for whoever it claims to be.
#[derive(Debug)]
struct AnyCertificate(CryptoProvider);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, certificate, signature, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, certificate, signature, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use tokio_rustls::rustls::{pki_types::PrivateKeyDer, ServerConfig};
    use tokio_rustls::TlsAcceptor;

    /// The server side, with a certificate for `localhost` nobody vouches for.
    pub fn self_signed() -> TlsAcceptor {
        let signed = rcgen::generate_simple_self_signed(["localhost".to_owned()]).unwrap();
        let key = PrivateKeyDer::Pkcs8(signed.signing_key.serialize_der().into());
        let config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![signed.cert.der().clone()], key)
            .unwrap();
        Arc::new(config).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_parsed() {
        for (endpoint, url) in [
            ("radio.example:8000", "http://radio.example:8000"),
            ("http://radio.example", "http://radio.example:80"),
            ("https://radio.example/", "https://radio.example:443"),
            ("https://radio.example:8443", "https://radio.example:8443"),
            ("[::1]:8000", "http://[::1]:8000"),
        ] {
            assert_eq!(Server::new(endpoint, false).unwrap().url(), url);
        }
        for endpoint in [
            "",
            "ftp://radio.example",
            "user:pw@host:8000",
            "https://user:pw@host",
            "host:8000/path",
            "host:99999",
        ] {
            assert!(Server::new(endpoint, false).is_none(), "{endpoint}");
        }
    }
}
