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
use uuid::Uuid;

use crate::errors::AppError;

const MAX_FAILURES: usize = 10;
const WINDOW: Duration = Duration::from_secs(5 * 60);
/// Bounds the memory an attacker can fill with made-up usernames.
const MAX_ENTRIES: usize = 10_000;

/// Three of a million codes are right at any time. A stolen password then
/// finds one in a day with a chance of less than 0.1 %.
const MAX_WRONG_CODES: usize = 10;
const CODE_WINDOW: Duration = Duration::from_secs(60 * 60);

/// Username and client address, hashed so that long usernames cost no memory.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ThrottleKey([u8; 32]);

impl ThrottleKey {
    pub fn new(username: &str, address: Option<IpAddr>) -> Self {
        let address = address.map(network);
        let mut hasher = Sha256::new();
        hasher.update(username.to_lowercase());
        hasher.update([0]);
        hasher.update(address.map(|address| address.to_string()).unwrap_or_default());
        Self(hasher.finalize().into())
    }
}

/// What counts as one client: an IPv6 client owns a whole /64 and could change
/// addresses at will.
pub fn network(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() >> 64 << 64)),
        v4 => v4,
    }
}

/// Recent failures, oldest first.
#[derive(Default)]
pub struct LoginThrottle {
    failures: Mutex<HashMap<ThrottleKey, VecDeque<Instant>>>,
    /// Wrong codes of each account, from any address. Only someone who already
    /// knows the password causes them, so strangers can neither lock the owner
    /// out nor push an entry out with made-up usernames.
    wrong_codes: Mutex<HashMap<Uuid, VecDeque<Instant>>>,
}

/// Adds an attempt unless `max` others happened within `window`.
fn count(times: &mut VecDeque<Instant>, now: Instant, window: Duration, max: usize) -> bool {
    while times.front().is_some_and(|at| now.saturating_duration_since(*at) >= window) {
        times.pop_front();
    }
    let allowed = times.len() < max;
    if allowed {
        times.push_back(now);
    }
    allowed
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

    /// Uncounts one attempt and remembers the failures before it.
    pub fn take_back(&self, key: ThrottleKey) {
        if let Some(times) = self.lock().get_mut(&key) {
            times.pop_back();
        }
    }

    /// Like [`Self::attempt`], for a code of the second step. It counts for the
    /// address and for the account, until [`Self::code_accepted`].
    pub fn attempt_code(&self, key: ThrottleKey, user_id: Uuid) -> Result<(), AppError> {
        self.attempt_code_at(key, user_id, Instant::now())
    }

    pub fn code_accepted(&self, key: ThrottleKey, user_id: Uuid) {
        self.succeeded(key);
        self.lock_codes().remove(&user_id);
    }

    fn lock_codes(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, VecDeque<Instant>>> {
        self.wrong_codes.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn attempt_code_at(&self, key: ThrottleKey, user_id: Uuid, now: Instant) -> Result<(), AppError> {
        self.attempt_at(key, now)?;
        if !count(self.lock_codes().entry(user_id).or_default(), now, CODE_WINDOW, MAX_WRONG_CODES) {
            return Err(
                AppError::too_many_requests("Too many wrong codes for this account, try again in an hour".into())
                    .with_code("TWO_FACTOR_THROTTLED"),
            );
        }
        Ok(())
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
        if !count(failures.entry(key).or_default(), now, WINDOW, MAX_FAILURES) {
            return Err(
                AppError::too_many_requests("Too many failed attempts, try again in a few minutes".into()).with_code("LOGIN_THROTTLED"),
            );
        }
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
    fn wrong_codes_are_limited_across_addresses_and_only_for_that_account() {
        let throttle = LoginThrottle::default();
        let start = Instant::now();
        let (stolen, other) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let address = |number: u64| key("admin", &format!("192.0.2.{number}"));
        for number in 0..MAX_WRONG_CODES as u64 {
            throttle
                .attempt_code_at(address(number), stolen, start + Duration::from_secs(number))
                .unwrap();
        }
        let later = start + WINDOW * 2;
        let refused = throttle.attempt_code_at(address(100), stolen, later).unwrap_err();
        assert_eq!(refused.code(), "TWO_FACTOR_THROTTLED");
        throttle.attempt_code_at(address(101), other, later).unwrap();
        // The password alone is still accepted from anywhere.
        throttle.attempt_at(address(102), later).unwrap();
        throttle.attempt_code_at(address(103), stolen, start + CODE_WINDOW).unwrap();
    }

    #[test]
    fn a_right_password_does_not_give_an_address_more_codes_to_try() {
        let throttle = LoginThrottle::default();
        let address = key("admin", "192.0.2.1");
        for _ in 0..MAX_FAILURES {
            throttle.attempt(address).unwrap();
            throttle.take_back(address);
            throttle.attempt_code(address, Uuid::from_u128(1)).unwrap();
        }
        assert_eq!(throttle.attempt(address).unwrap_err().code(), "LOGIN_THROTTLED");
    }

    #[test]
    fn an_accepted_code_forgets_the_wrong_ones() {
        let throttle = LoginThrottle::default();
        let (address, user) = (key("admin", "192.0.2.1"), Uuid::from_u128(1));
        for _ in 0..MAX_WRONG_CODES {
            throttle.attempt_code(address, user).unwrap();
        }
        throttle.code_accepted(address, user);
        throttle.attempt_code(address, user).unwrap();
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
