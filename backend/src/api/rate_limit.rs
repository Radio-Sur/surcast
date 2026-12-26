//! How many requests an API token, or an address without one, may send. In
//! memory: a restart starts over.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::{header, HeaderMap, HeaderName, HeaderValue};
use axum::response::{IntoResponse, Response};
use uuid::Uuid;

use crate::auth::throttle::network;
use crate::errors::AppError;

pub const LIMIT: u32 = 300;
const WINDOW: Duration = Duration::from_secs(60);
/// Bounds the memory that many addresses can fill.
const MAX_CALLERS: usize = 50_000;

pub const LIMIT_HEADER: HeaderName = HeaderName::from_static("x-ratelimit-limit");
pub const REMAINING_HEADER: HeaderName = HeaderName::from_static("x-ratelimit-remaining");
pub const RESET_HEADER: HeaderName = HeaderName::from_static("x-ratelimit-reset");

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Caller {
    Token(Uuid),
    Address(Option<IpAddr>),
}

/// One window for everybody, so that a new one simply empties the map.
struct Window {
    ends: Instant,
    requests: HashMap<Caller, u32>,
}

pub struct RateLimiter(Mutex<Window>);

impl Default for RateLimiter {
    fn default() -> Self {
        Self(Mutex::new(Window {
            ends: Instant::now(),
            requests: HashMap::new(),
        }))
    }
}

impl RateLimiter {
    pub fn token(&self, id: Uuid) -> Budget {
        self.count(Caller::Token(id), Instant::now())
    }

    pub fn address(&self, address: Option<IpAddr>) -> Budget {
        self.count(Caller::Address(address.map(network)), Instant::now())
    }

    fn count(&self, caller: Caller, now: Instant) -> Budget {
        let mut window = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if now >= window.ends {
            window.requests.clear();
            window.ends = now + WINDOW;
        }
        let full = window.requests.len() >= MAX_CALLERS && !window.requests.contains_key(&caller);
        let caller = match caller {
            // Too many addresses at once share what is left. Tokens exist in
            // the database, so their number needs no limit here.
            Caller::Address(_) if full => Caller::Address(None),
            caller => caller,
        };
        let requests = window.requests.entry(caller).or_default();
        let remaining = LIMIT.checked_sub(*requests + 1);
        if remaining.is_some() {
            *requests += 1;
        }
        Budget {
            remaining,
            reset: window.ends - now,
        }
    }
}

/// What a caller has left in the current window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    /// `None`: this request is one too many.
    remaining: Option<u32>,
    reset: Duration,
}

impl Budget {
    fn reset_seconds(self) -> u64 {
        self.reset.as_millis().div_ceil(1000) as u64
    }

    /// The answer to a request beyond the limit.
    pub fn refusal(self) -> Option<Response> {
        if self.remaining.is_some() {
            return None;
        }
        let mut response = AppError::too_many_requests(format!("More than {LIMIT} requests per minute")).into_response();
        self.describe(response.headers_mut());
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from(self.reset_seconds()));
        Some(response)
    }

    pub fn describe(self, headers: &mut HeaderMap) {
        headers.insert(LIMIT_HEADER, HeaderValue::from(LIMIT));
        headers.insert(REMAINING_HEADER, HeaderValue::from(self.remaining.unwrap_or_default()));
        headers.insert(RESET_HEADER, HeaderValue::from(self.reset_seconds()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(last: u8) -> Caller {
        Caller::Address(Some(IpAddr::from([192, 0, 2, last])))
    }

    #[test]
    fn a_caller_gets_a_new_budget_every_minute() {
        let limiter = RateLimiter::default();
        let start = Instant::now();
        let token = Caller::Token(Uuid::new_v4());
        for sent in 1..=LIMIT {
            assert_eq!(limiter.count(token, start).remaining, Some(LIMIT - sent));
        }
        let late = start + Duration::from_millis(58_500);
        let refused = limiter.count(token, late);
        assert_eq!((refused.remaining, refused.reset_seconds()), (None, 2));
        assert_eq!(
            limiter.count(address(1), late).remaining,
            Some(LIMIT - 1),
            "others are not affected"
        );
        assert_eq!(limiter.count(token, start + WINDOW).remaining, Some(LIMIT - 1));
    }

    #[test]
    fn many_addresses_do_not_fill_the_memory() {
        let limiter = RateLimiter::default();
        let now = Instant::now();
        limiter.count(address(1), now);
        for number in 0..MAX_CALLERS as u32 {
            limiter.count(Caller::Address(Some(IpAddr::from((0x0a00_0000 + number).to_be_bytes()))), now);
        }
        assert!(limiter.0.lock().unwrap().requests.len() <= MAX_CALLERS + 1);
        assert_eq!(
            limiter.count(address(1), now).remaining,
            Some(LIMIT - 2),
            "known addresses keep their own budget"
        );
        assert_eq!(
            limiter.count(Caller::Token(Uuid::new_v4()), now).remaining,
            Some(LIMIT - 1),
            "tokens never share one"
        );
    }
}
