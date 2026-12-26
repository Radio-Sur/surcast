//! Sending visitors of the panel from HTTP to HTTPS.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::uri::Authority;
use axum::http::{header, HeaderMap, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::models::Settings;
use super::service::TlsService;

/// Marks requests that came in over this server's own HTTPS port.
#[derive(Clone, Copy)]
pub(super) struct OverHttps;

/// Where pages requested over HTTP are sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Target {
    /// The public address, an origin.
    Public(String),
    /// The same host, on this port.
    Port(u16),
}

impl Target {
    /// `port` is the one HTTPS is served on, if it is. Without it, only
    /// another server in front of this one can offer HTTPS. `None` when
    /// nothing is known to answer over HTTPS.
    pub fn new(settings: &Settings, port: Option<u16>) -> Option<Self> {
        if settings.https_enabled && port.is_none() {
            return None;
        }
        if settings.public_url.starts_with("https://") {
            return Some(Self::Public(settings.public_url.clone()));
        }
        port.map(Self::Port)
    }

    /// The origin for a visitor who used `host`, which may contain a port.
    fn origin(&self, host: &Authority) -> String {
        match self {
            Self::Public(origin) => origin.clone(),
            Self::Port(443) => format!("https://{}", host.host()),
            Self::Port(port) => format!("https://{}:{port}", host.host()),
        }
    }
}

/// Pages of the panel. Their scripts and images are left out, so that a page
/// already open over HTTP can still load the rest of itself.
fn is_page(method: &Method, uri: &Uri) -> bool {
    let path = uri.path();
    let below = |root: &str| path.strip_prefix(root).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    (method == Method::GET || method == Method::HEAD) && !["/api", "/listen", "/assets"].into_iter().any(below)
}

/// Whether a server in front of this one received the request over HTTPS.
fn forwarded_https(headers: &HeaderMap) -> bool {
    let first = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next());
    first.is_some_and(|scheme| scheme.trim().eq_ignore_ascii_case("https"))
}

/// The host the client asked for. HTTP/2 has it in the address.
pub(super) fn requested_host(headers: &HeaderMap, uri: &Uri) -> Option<Authority> {
    let header = headers.get(header::HOST).and_then(|host| host.to_str().ok()?.parse().ok());
    header.or_else(|| uri.authority().cloned())
}

fn see_https(origin: &str, uri: &Uri) -> Response {
    let path = uri.path_and_query().map_or("/", |path| path.as_str());
    let headers = [
        (header::LOCATION, format!("{origin}{path}")),
        // Browsers remember permanent redirects, also after it is turned off.
        (header::CACHE_CONTROL, "no-store".to_owned()),
    ];
    (StatusCode::PERMANENT_REDIRECT, headers).into_response()
}

/// Middleware for the plain HTTP port.
pub async fn redirect_to_https(State(tls): State<Arc<TlsService>>, request: Request, next: Next) -> Response {
    if is_page(request.method(), request.uri()) && !forwarded_https(request.headers()) {
        let host = requested_host(request.headers(), request.uri());
        if let Some(origin) = tls.redirect_target().zip(host).map(|(target, host)| target.origin(&host)) {
            return see_https(&origin, request.uri());
        }
    }
    next.run(request).await
}

/// The answer to plain HTTP on the HTTPS port: mostly somebody who left out
/// `https://` in front of the address.
pub(super) fn answer_plain(method: &Method, uri: &Uri, headers: &HeaderMap) -> Response {
    match requested_host(headers, uri) {
        Some(host) if is_page(method, uri) => see_https(&format!("https://{host}"), uri),
        _ => (StatusCode::BAD_REQUEST, "This port speaks HTTPS only\n").into_response(),
    }
}

/// Whether whoever sent this request would still reach the panel if pages
/// were redirected: they use HTTPS already, at the very address the redirect
/// leads to, and this server can tell. Otherwise a redirect could lead
/// nowhere, or in circles.
pub(super) fn is_safe(settings: &Settings, port: Option<u16>, over_https: bool, headers: &HeaderMap) -> bool {
    let Some(target) = Target::new(settings, port) else {
        return false;
    };
    if !(forwarded_https(headers) || over_https && settings.https_enabled) {
        return false;
    }
    // Only browsers send it, and only they are redirected.
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Some(origin) = origin.to_str().ok() else {
        return false;
    };
    let host = origin.split_once("://").and_then(|(_, host)| host.parse().ok());
    host.is_some_and(|host| target.origin(&host) == origin)
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::super::models::CertificateSource;
    use super::*;

    fn settings(https_enabled: bool, public_url: &str) -> Settings {
        Settings {
            public_url: public_url.into(),
            proxy_streams: true,
            https_enabled,
            certificate_source: CertificateSource::SelfSigned,
            certificate_path: String::new(),
            private_key_path: String::new(),
            redirect_to_https: true,
        }
    }

    #[test]
    fn only_pages_are_redirected() {
        for (method, path, page) in [
            (Method::GET, "/", true),
            (Method::HEAD, "/stations/my-radio?tab=queue", true),
            (Method::GET, "/apis", true),
            (Method::POST, "/", false),
            (Method::GET, "/api/health", false),
            (Method::GET, "/api", false),
            (Method::GET, "/listen/radio.mp3", false),
            (Method::GET, "/assets/index-abc.js", false),
        ] {
            assert_eq!(is_page(&method, &path.parse().unwrap()), page, "{method} {path}");
        }
    }

    #[test]
    fn the_target_is_an_address_that_answers() {
        let public = "https://radio.example.com";
        let host = |host: &str| host.parse::<Authority>().unwrap();
        for (settings, port, expected) in [
            (settings(true, ""), Some(3443), Some("https://10.0.0.2:3443")),
            (settings(true, ""), Some(443), Some("https://10.0.0.2")),
            (
                settings(true, "http://radio.example.com"),
                Some(3443),
                Some("https://10.0.0.2:3443"),
            ),
            (settings(true, public), Some(3443), Some(public)),
            // Its own HTTPS does not work at the moment.
            (settings(true, public), None, None),
            (settings(true, ""), None, None),
            // Another server offers HTTPS.
            (settings(false, public), None, Some(public)),
            (settings(false, ""), None, None),
        ] {
            let target = Target::new(&settings, port).map(|target| target.origin(&host("10.0.0.2:3001")));
            assert_eq!(target.as_deref(), expected, "{settings:?} {port:?}");
        }
        assert_eq!(Target::Port(3443).origin(&host("[::1]:3001")), "https://[::1]:3443");
    }

    #[test]
    fn a_redirect_is_safe_only_for_someone_already_there() {
        let public = "https://radio.example.com";
        let (direct, proxied) = (true, false);
        for (settings, port, over_https, origin, safe) in [
            (settings(true, ""), Some(3443), direct, Some("https://10.0.0.2:3443"), true),
            (settings(true, ""), Some(3443), direct, None, true),
            (settings(true, public), Some(3443), direct, Some(public), true),
            // The public address may not lead here.
            (settings(true, public), Some(3443), direct, Some("https://10.0.0.2:3443"), false),
            // Port 443 is forwarded to 3443, which is closed from outside.
            (settings(true, ""), Some(3443), direct, Some("https://10.0.0.2"), false),
            // HTTPS is being turned off.
            (settings(false, public), None, direct, Some(public), false),
            (settings(false, public), None, proxied, Some(public), true),
            (settings(false, ""), None, proxied, Some(public), false),
        ] {
            let mut headers = HeaderMap::new();
            if let Some(origin) = origin {
                headers.insert(header::ORIGIN, HeaderValue::from_static(origin));
            }
            if !over_https {
                assert!(
                    !is_safe(&settings, port, over_https, &headers),
                    "the proxy does not say that it uses HTTPS"
                );
                headers.insert("x-forwarded-proto", HeaderValue::from_static("https, http"));
            }
            assert_eq!(is_safe(&settings, port, over_https, &headers), safe, "{settings:?} {origin:?}");
        }
    }
}
