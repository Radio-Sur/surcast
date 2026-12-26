//! Which addresses webhooks may connect to. Whoever manages the webhooks of a
//! station must not reach services inside the server's own network with them.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::Url;

use crate::errors::AppError;

/// Every address of the host is in the server's own network.
#[derive(Debug)]
pub struct AddressRefused;

impl std::fmt::Display for AddressRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the address is not public")
    }
}

impl std::error::Error for AddressRefused {}

/// Resolves host names to public addresses only. The client connects to what
/// it gets from here, so a name cannot point elsewhere after the check.
pub struct PublicResolver;

impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let mut addresses: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            addresses.retain(|address| is_public(address.ip()));
            if addresses.is_empty() {
                return Err(AddressRefused.into());
            }
            Ok(Box::new(addresses.into_iter()) as Addrs)
        })
    }
}

/// The address if the URL contains one. Such hosts never reach a resolver.
fn literal_address(url: &Url) -> Option<IpAddr> {
    let host = url.host_str()?;
    host.trim_start_matches('[').trim_end_matches(']').parse().ok()
}

pub fn is_refused(url: &Url) -> bool {
    literal_address(url).is_some_and(|address| !is_public(address))
}

pub fn validate_url(raw: &str, allow_private: bool) -> Result<(), AppError> {
    let url = Url::parse(raw)
        .ok()
        // A password would be shown to everyone who may see the address.
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.username().is_empty() && url.password().is_none())
        .ok_or_else(|| {
            AppError::bad_request("The address must start with http:// or https:// and contain no password".into())
                .with_code("WEBHOOK_URL_INVALID")
        })?;
    if !allow_private && is_refused(&url) {
        return Err(
            AppError::bad_request("Only administrators may use addresses inside the server's network".into())
                .with_code("WEBHOOK_TARGET_PRIVATE"),
        );
    }
    Ok(())
}

fn is_public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => is_public_v4(address),
        IpAddr::V6(address) => is_public_v6(address),
    }
}

fn is_public_v4(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    let reserved = match (a, b, c) {
        (0 | 10 | 127, ..) => true,
        // Carrier-grade NAT.
        (100, 64..=127, _) => true,
        (169, 254, _) | (172, 16..=31, _) | (192, 168, _) => true,
        (192, 0, 0 | 2) | (198, 18 | 19, _) | (198, 51, 100) | (203, 0, 113) => true,
        // Multicast and everything above it.
        (224.., ..) => true,
        _ => false,
    };
    !reserved
}

fn is_public_v6(address: Ipv6Addr) -> bool {
    match address.segments() {
        // NAT64: how servers without IPv4 reach IPv4 addresses.
        [0x64, 0xff9b, 0, 0, 0, 0, high, low] => is_public_v4(Ipv4Addr::from((u32::from(high) << 16) | u32::from(low))),
        // Teredo and other special purposes, documentation, 6to4.
        [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002, ..] => false,
        // Only this range is routed on the internet.
        [first, ..] => first & 0xe000 == 0x2000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_addresses_are_allowed() {
        for address in [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.1",
            "100.127.255.255",
            "127.0.0.1",
            "127.8.8.8",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::7f00:1",
            "::ffff:127.0.0.1",
            "::ffff:8.8.8.8",
            "64:ff9b::a00:1",
            "2001:0:53aa:64c::1",
            "2002:7f00:1::",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "ff02::1",
        ] {
            assert!(!is_public(address.parse().unwrap()), "{address}");
        }
        for address in [
            "1.1.1.1",
            "100.63.0.1",
            "100.128.0.1",
            "172.15.0.1",
            "172.32.0.1",
            "192.167.1.1",
            "2606:4700:4700::1111",
            "64:ff9b::808:808",
        ] {
            assert!(is_public(address.parse().unwrap()), "{address}");
        }
    }

    #[test]
    fn unusable_urls_are_refused_when_saving() {
        for (url, code) in [
            ("", "WEBHOOK_URL_INVALID"),
            ("example.com/hook", "WEBHOOK_URL_INVALID"),
            ("ftp://example.com/", "WEBHOOK_URL_INVALID"),
            ("file:///etc/passwd", "WEBHOOK_URL_INVALID"),
            ("https://user:pass@example.com/", "WEBHOOK_URL_INVALID"),
            ("http://127.0.0.1:8080/", "WEBHOOK_TARGET_PRIVATE"),
            // Other spellings of 127.0.0.1.
            ("http://2130706433/", "WEBHOOK_TARGET_PRIVATE"),
            ("http://0x7f.1/", "WEBHOOK_TARGET_PRIVATE"),
            ("http://127.0.0.1./", "WEBHOOK_TARGET_PRIVATE"),
            ("http://[::1]/", "WEBHOOK_TARGET_PRIVATE"),
            ("http://[::ffff:10.0.0.1]/", "WEBHOOK_TARGET_PRIVATE"),
        ] {
            assert_eq!(validate_url(url, false).expect_err(url).code(), code, "{url}");
        }
        assert!(validate_url("https://example.com/hook?key=1", false).is_ok());
        assert!(validate_url("http://192.168.1.5/hook", true).is_ok());
    }
}
