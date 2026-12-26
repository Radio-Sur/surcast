//! Limits on strangers: how many may knock at once, and how often they may
//! guess a password.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Connections that have not authenticated yet, in total and per address.
const MAX_WAITING: usize = 128;
const MAX_WAITING_PER_ADDRESS: usize = 16;

const MAX_FAILURES: usize = 10;
const FAILURE_WINDOW: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
pub(super) struct Gate {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    waiting: HashMap<IpAddr, usize>,
    failures: HashMap<IpAddr, VecDeque<Instant>>,
}

/// A place among the waiting connections, given back when dropped.
pub(super) struct Waiting {
    gate: Arc<Gate>,
    address: IpAddr,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let mut state = self.gate.state();
        if let Some(count) = state.waiting.get_mut(&self.address) {
            *count -= 1;
            if *count == 0 {
                state.waiting.remove(&self.address);
            }
        }
    }
}

/// One customer usually owns a whole IPv6 /64.
fn origin(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() & !u128::from(u64::MAX))),
        v4 => v4,
    }
}

impl Gate {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// `None` when too many are waiting.
    pub fn enter(self: &Arc<Self>, address: IpAddr) -> Option<Waiting> {
        let address = origin(address);
        let mut state = self.state();
        let total: usize = state.waiting.values().sum();
        let same = state.waiting.get(&address).copied().unwrap_or(0);
        if total >= MAX_WAITING || same >= MAX_WAITING_PER_ADDRESS {
            return None;
        }
        state.waiting.insert(address, same + 1);
        Some(Waiting {
            gate: self.clone(),
            address,
        })
    }

    pub fn is_throttled(&self, address: IpAddr, now: Instant) -> bool {
        self.state()
            .failures
            .get(&origin(address))
            .is_some_and(|failures| failures.iter().filter(|&&at| now.duration_since(at) < FAILURE_WINDOW).count() >= MAX_FAILURES)
    }

    pub fn record_failure(&self, address: IpAddr, now: Instant) {
        let mut state = self.state();
        state.failures.retain(|_, failures| {
            failures.retain(|&at| now.duration_since(at) < FAILURE_WINDOW);
            !failures.is_empty()
        });
        state.failures.entry(origin(address)).or_default().push_back(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn failures_block_an_address_until_they_are_old() {
        let gate = Gate::default();
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        for second in 0..10 {
            assert!(!gate.is_throttled(address("10.0.0.1"), after(second)));
            gate.record_failure(address("10.0.0.1"), after(second));
        }
        assert!(gate.is_throttled(address("10.0.0.1"), after(10)));
        assert!(gate.is_throttled(address("::ffff:10.0.0.1"), after(10)));
        assert!(!gate.is_throttled(address("10.0.0.2"), after(10)));
        assert!(!gate.is_throttled(address("10.0.0.1"), after(300)));
    }

    #[test]
    fn a_whole_ipv6_network_is_one_address() {
        let gate = Gate::default();
        let now = Instant::now();
        for host in 0..10 {
            gate.record_failure(address(&format!("2001:db8::{host}")), now);
        }
        assert!(gate.is_throttled(address("2001:db8::ffff:1"), now));
        assert!(!gate.is_throttled(address("2001:db8:0:1::1"), now));
    }

    #[test]
    fn one_address_cannot_take_every_place() {
        let gate = Arc::new(Gate::default());
        let mut waiting: Vec<_> = (0..20).filter_map(|_| gate.enter(address("10.0.0.1"))).collect();
        assert_eq!(waiting.len(), MAX_WAITING_PER_ADDRESS);
        assert!(gate.enter(address("10.0.0.2")).is_some());
        waiting.pop();
        assert!(gate.enter(address("10.0.0.1")).is_some());
    }
}
