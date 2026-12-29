use serde::{Deserialize, Serialize};

use super::certificate::{CertificateDetails, PemPair, Problem};
use crate::errors::AppError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum CertificateSource {
    SelfSigned,
    Uploaded,
    Files,
}

/// The part of the settings every client may see.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct Settings {
    pub public_url: String,
    pub proxy_streams: bool,
    pub https_enabled: bool,
    pub certificate_source: CertificateSource,
    pub certificate_path: String,
    pub private_key_path: String,
    pub redirect_to_https: bool,
}

/// Contains private keys, so it is neither printable nor serializable.
pub struct Stored {
    pub settings: Settings,
    pub self_signed: Option<PemPair>,
    pub uploaded: Option<PemPair>,
}

/// Absent fields stay as they are.
#[derive(Debug, Default, Deserialize)]
pub struct SettingsUpdate {
    pub public_url: Option<String>,
    pub proxy_streams: Option<bool>,
    pub https_enabled: Option<bool>,
    pub certificate_source: Option<CertificateSource>,
    pub certificate_path: Option<String>,
    pub private_key_path: Option<String>,
    pub redirect_to_https: Option<bool>,
}

impl SettingsUpdate {
    pub fn apply(self, current: &Settings) -> Result<Settings, AppError> {
        let current = current.clone();
        let path = |path: Option<String>, current| path.map_or(current, |path| path.trim().to_owned());
        Ok(Settings {
            public_url: match self.public_url {
                Some(url) => normalize_public_url(&url).ok_or_else(|| {
                    AppError::bad_request("The public address must look like https://radio.example.com".into())
                        .with_code("PUBLIC_URL_INVALID")
                })?,
                None => current.public_url,
            },
            proxy_streams: self.proxy_streams.unwrap_or(current.proxy_streams),
            https_enabled: self.https_enabled.unwrap_or(current.https_enabled),
            certificate_source: self.certificate_source.unwrap_or(current.certificate_source),
            certificate_path: path(self.certificate_path, current.certificate_path),
            private_key_path: path(self.private_key_path, current.private_key_path),
            redirect_to_https: self.redirect_to_https.unwrap_or(current.redirect_to_https),
        })
    }
}

/// Scheme, host and port, without a trailing slash. Empty stays empty: the
/// address is unknown.
pub(crate) fn normalize_public_url(url: &str) -> Option<String> {
    let url = url.trim();
    if url.is_empty() {
        return Some(String::new());
    }
    let url = reqwest::Url::parse(url).ok()?;
    let plain =
        url.username().is_empty() && url.password().is_none() && url.path() == "/" && url.query().is_none() && url.fragment().is_none();
    (matches!(url.scheme(), "http" | "https") && plain).then(|| url.origin().ascii_serialization())
}

#[derive(Debug, Serialize)]
pub struct WebSettings {
    #[serde(flatten)]
    pub settings: Settings,
    pub https_port: u16,
    pub certificate: Option<CertificateDetails>,
    pub error: Option<Problem>,
}

#[derive(Deserialize)]
pub struct CertificateUpload {
    pub certificate_pem: String,
    pub private_key_pem: String,
}

#[derive(Debug, Deserialize)]
pub struct SelfSignedRequest {
    pub names: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_public_address_is_an_origin() {
        for (entered, stored) in [
            ("", Some("")),
            (" https://Radio.example.com/ ", Some("https://radio.example.com")),
            ("https://radio.example.com:443", Some("https://radio.example.com")),
            ("https://radio.example.com:3443/", Some("https://radio.example.com:3443")),
            ("http://[::1]:3001", Some("http://[::1]:3001")),
            ("radio.example.com", None),
            ("ftp://radio.example.com", None),
            ("https://user:pass@radio.example.com", None),
            ("https://radio.example.com/panel", None),
            ("https://radio.example.com/?a=b", None),
            ("https://", None),
        ] {
            assert_eq!(normalize_public_url(entered).as_deref(), stored, "{entered}");
        }
    }
}
