//! Keeps failed WebDAV logins from flooding the log and the audit table
//! (issue #142).
//!
//! WebDAV has no per-request rate limit, and a sync client with a wrong
//! password repeats it on every request, dozens of times a second. So the
//! same failure is recorded once per [`WINDOW`], and one address gets at most
//! `LIED_RATELIMIT_LOGIN_PER_MIN` different ones recorded in that time; that
//! more were left out is said once. This limits the *records* only: every
//! failed login is refused the same way, recorded or not.
//!
//! In memory, like the other rate-limit state: a restart merely records a
//! failure once more.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(60);

/// Addresses tracked at once. Beyond it, new ones share the entry for
/// "address unknown", so memory and records stay bounded even if someone
/// invents addresses (`X-Forwarded-For` can be forged).
const MAX_ADDRESSES: usize = 100;

/// What to do about a failed login.
#[derive(Debug, PartialEq, Eq)]
pub enum Admission {
    Record,
    /// Leave it out, but say that failures are being left out.
    LimitReached,
    Skip,
}

struct Window {
    started: Instant,
    recorded: HashSet<(String, &'static str)>,
    limit_said: bool,
}

pub struct LoginFailures {
    per_address: usize,
    windows: Mutex<HashMap<Option<IpAddr>, Window>>,
}

impl LoginFailures {
    pub fn new(per_address: u32) -> Self {
        Self {
            per_address: per_address.max(1) as usize,
            windows: Mutex::default(),
        }
    }

    /// Whether this failure is to be recorded; remembers it if so.
    pub fn admit(
        &self,
        address: Option<IpAddr>,
        username: &str,
        reason: &'static str,
    ) -> Admission {
        self.admit_at(Instant::now(), address, username, reason)
    }

    fn admit_at(
        &self,
        now: Instant,
        mut address: Option<IpAddr>,
        username: &str,
        reason: &'static str,
    ) -> Admission {
        let current = |w: &Window| now.duration_since(w.started) < WINDOW;
        let mut windows = self.windows.lock().unwrap_or_else(PoisonError::into_inner);
        if windows.len() >= MAX_ADDRESSES && !windows.contains_key(&address) {
            windows.retain(|_, w| current(w));
            if windows.len() >= MAX_ADDRESSES {
                address = None;
            }
        }
        let window = windows.entry(address).or_insert_with(|| Window {
            started: now,
            recorded: HashSet::new(),
            limit_said: false,
        });
        if !current(window) {
            window.started = now;
            window.recorded.clear();
            window.limit_said = false;
        }
        let failure = (username.to_string(), reason);
        if window.recorded.contains(&failure) {
            Admission::Skip
        } else if window.recorded.len() < self.per_address {
            window.recorded.insert(failure);
            Admission::Record
        } else if !window.limit_said {
            window.limit_said = true;
            Admission::LimitReached
        } else {
            Admission::Skip
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(n: u32) -> Option<IpAddr> {
        Some(IpAddr::from(n.to_be_bytes()))
    }

    impl LoginFailures {
        fn records(&self, now: Instant, address: Option<IpAddr>, username: &str) -> bool {
            self.admit_at(now, address, username, "wrong") == Admission::Record
        }
    }

    #[test]
    fn a_repeated_failure_is_recorded_once_per_window() {
        let failures = LoginFailures::new(10);
        let start = Instant::now();
        assert!(failures.records(start, address(1), "anna"));
        assert!(!failures.records(start, address(1), "anna"));
        let other_reason = failures.admit_at(start, address(1), "anna", "revoked");
        assert_eq!(other_reason, Admission::Record);
        assert!(failures.records(start, address(2), "anna"));
        assert!(failures.records(start + WINDOW, address(1), "anna"));
    }

    #[test]
    fn one_address_is_cut_off_and_that_is_said_once() {
        let failures = LoginFailures::new(3);
        let start = Instant::now();
        for window in [start, start + WINDOW] {
            let all: Vec<_> = (0..100)
                .map(|n| failures.admit_at(window, address(1), &format!("user{n}"), "wrong"))
                .collect();
            assert!(all[..3].iter().all(|a| *a == Admission::Record));
            assert_eq!(all[3], Admission::LimitReached);
            assert!(all[4..].iter().all(|a| *a == Admission::Skip));
        }
    }

    #[test]
    fn invented_addresses_share_one_entry_once_the_table_is_full() {
        let failures = LoginFailures::new(3);
        let start = Instant::now();
        let recorded = (0..MAX_ADDRESSES as u32 + 100)
            .filter(|n| failures.records(start, address(*n), &format!("user{n}")))
            .count();
        assert_eq!(recorded, MAX_ADDRESSES + 3);
        // A minute later the old ones are gone and there is room again.
        assert!(failures.records(start + WINDOW, address(u32::MAX), "anna"));
        assert_eq!(failures.windows.lock().unwrap().len(), 1);
    }
}
