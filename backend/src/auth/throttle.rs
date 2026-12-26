//! Limits how fast passwords can be guessed. In memory: a restart forgets the
//! failures, which an attacker cannot cause.

use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use axum::http::HeaderMap;
use sha2::{Digest, Sha256};

use crate::errors::AppError;

const MAX_FAILURES: usize = 10;
const WINDOW: Duration = Duration::from_secs(5 * 60);
/// Bounds the memory an attacker can fill with made-up usernames.
const MAX_ENTRIES: usize = 10_000;

/// Username and client address, hashed so that long usernames cost no memory.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ThrottleKey([u8; 32]);

impl ThrottleKey {
    pub fn new(username: &str, address: Option<IpAddr>) -> Self {
        // One IPv6 client owns a whole /64 and could change addresses at will.
        let address = address.map(|address| match address {
            IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() >> 64 << 64)),
            v4 => v4,
        });
        let mut hasher = Sha256::new();
        hasher.update(username.to_lowercase());
        hasher.update([0]);
        hasher.update(address.map(|address| address.to_string()).unwrap_or_default());
        Self(hasher.finalize().into())
    }
}

/// Recent failures, oldest first.
#[derive(Default)]
pub struct LoginThrottle {
    failures: Mutex<HashMap<ThrottleKey, VecDeque<Instant>>>,
}

impl LoginThrottle {
    /// Counts the attempt as failed before the password is checked, so that
    /// parallel guesses are limited too. [`Self::succeeded`] takes it back.
    pub fn attempt(&self, key: ThrottleKey) -> Result<(), AppError> {
        self.attempt_at(key, Instant::now())
    }

    pub fn succeeded(&self, key: ThrottleKey) {
        self.lock().remove(&key);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<ThrottleKey, VecDeque<Instant>>> {
        self.failures.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn attempt_at(&self, key: ThrottleKey, now: Instant) -> Result<(), AppError> {
        let recent = |at: &Instant| now.saturating_duration_since(*at) < WINDOW;
        let mut failures = self.lock();
        if !failures.contains_key(&key) && failures.len() >= MAX_ENTRIES {
            failures.retain(|_, times| times.back().is_some_and(recent));
            if failures.len() >= MAX_ENTRIES {
                let oldest = failures.iter().min_by_key(|(_, times)| times.back().copied()).map(|(key, _)| *key);
                if let Some(oldest) = oldest {
                    failures.remove(&oldest);
                }
            }
        }
        let times = failures.entry(key).or_default();
        while times.front().is_some_and(|at| !recent(at)) {
            times.pop_front();
        }
        if times.len() >= MAX_FAILURES {
            return Err(
                AppError::too_many_requests("Too many failed attempts, try again in a few minutes".into()).with_code("LOGIN_THROTTLED"),
            );
        }
        times.push_back(now);
        Ok(())
    }
}

/// The address a request came from. `None` only without a network peer (tests).
pub struct ClientAddress(pub Option<IpAddr>);

impl<S: Send + Sync> FromRequestParts<S> for ClientAddress {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let peer = ConnectInfo::<SocketAddr>::from_request_parts(parts, state).await.ok();
        Ok(Self(peer.map(|ConnectInfo(peer)| client_address(peer.ip(), &parts.headers))))
    }
}

/// Only a reverse proxy on the same host or network may name the client;
/// anyone else could forge the header to escape the limit. Proxies append the
/// address they saw, so the last one that is not theirs is the client, and
/// whatever the client sent itself stands further to the left.
fn client_address(peer: IpAddr, headers: &HeaderMap) -> IpAddr {
    let mut client = peer.to_canonical();
    let hops = headers
        .get_all("x-forwarded-for")
        .iter()
        .rev()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.rsplit(','));
    for hop in hops {
        if !is_local(client) {
            break;
        }
        let hop = hop.trim();
        let Some(address) = hop
            .parse()
            .ok()
            .or_else(|| hop.parse::<SocketAddr>().ok().map(|address| address.ip()))
        else {
            break;
        };
        client = address.to_canonical();
    }
    client
}

fn is_local(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(username: &str, address: &str) -> ThrottleKey {
        ThrottleKey::new(username, Some(address.parse().unwrap()))
    }

    #[test]
    fn the_eleventh_attempt_within_five_minutes_is_refused() {
        let throttle = LoginThrottle::default();
        let start = Instant::now();
        for second in 0..10 {
            throttle
                .attempt_at(key("Admin", "192.0.2.1"), start + Duration::from_secs(second * 10))
                .unwrap();
        }
        let refused = throttle
            .attempt_at(key("admin", "192.0.2.1"), start + Duration::from_secs(120))
            .unwrap_err();
        assert_eq!(refused.code(), "LOGIN_THROTTLED");
        throttle
            .attempt_at(key("admin", "192.0.2.2"), start + Duration::from_secs(120))
            .expect("another address is not affected");
        throttle
            .attempt_at(key("other", "192.0.2.1"), start + Duration::from_secs(120))
            .expect("another account is not affected");
        // Only the first failure has left the window, so only one more fits in.
        let later = start + WINDOW + Duration::from_secs(5);
        throttle.attempt_at(key("admin", "192.0.2.1"), later).unwrap();
        assert!(throttle.attempt_at(key("admin", "192.0.2.1"), later).is_err());
    }

    #[test]
    fn success_forgets_the_failures() {
        let throttle = LoginThrottle::default();
        for _ in 0..MAX_FAILURES {
            throttle.attempt(key("admin", "192.0.2.1")).unwrap();
        }
        throttle.succeeded(key("admin", "192.0.2.1"));
        throttle.attempt(key("admin", "192.0.2.1")).unwrap();
    }

    #[test]
    fn the_memory_is_bounded_and_drops_the_oldest_entry() {
        let throttle = LoginThrottle::default();
        let start = Instant::now();
        for number in 0..=MAX_ENTRIES {
            throttle
                .attempt_at(key(&number.to_string(), "192.0.2.1"), start + Duration::from_millis(number as u64))
                .unwrap();
        }
        let failures = throttle.lock();
        assert_eq!(failures.len(), MAX_ENTRIES);
        assert!(!failures.contains_key(&key("0", "192.0.2.1")));
        assert!(failures.contains_key(&key("1", "192.0.2.1")));
    }

    #[test]
    fn an_ipv6_client_cannot_escape_within_its_network() {
        assert!(key("admin", "2001:db8:1:2::1") == key("admin", "2001:db8:1:2:ffff::9"));
        assert!(key("admin", "2001:db8:1:2::1") != key("admin", "2001:db8:1:3::1"));
    }

    #[test]
    fn the_forwarded_address_counts_only_behind_a_local_proxy() {
        let address_of = |headers: &HeaderMap| client_address("127.0.0.1".parse().unwrap(), headers).to_string();
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "203.0.113.7, 10.0.0.2".parse().unwrap());
        let address = |peer: &str| client_address(peer.parse().unwrap(), &headers).to_string();
        assert_eq!(address("127.0.0.1"), "203.0.113.7");
        assert_eq!(address("::ffff:172.18.0.4"), "203.0.113.7");
        assert_eq!(address("::1"), "203.0.113.7");
        assert_eq!(address("198.51.100.9"), "198.51.100.9");

        headers.insert("x-forwarded-for", "192.0.2.1, 203.0.113.7".parse().unwrap());
        assert_eq!(address_of(&headers), "203.0.113.7", "a client cannot forge its address");
        headers.append("x-forwarded-for", "192.168.1.5".parse().unwrap());
        assert_eq!(address_of(&headers), "203.0.113.7");

        headers.insert("x-forwarded-for", "unknown".parse().unwrap());
        assert_eq!(address_of(&headers), "127.0.0.1");
    }
}
