//! The limits a join request passes: failed
//! tries count per device id and per source address; the first five need only a 3-second
//! guard between tries, then each further failure waits 30 s, 60 s, 2 min, 5 min, 15 min,
//! then 1 h. A join, or an hour without a failed try after the wait ended, forgives the
//! count. A Reject or wrong pick makes that device id and source wait 10 minutes. At most 20
//! failed tries per hour device-wide. Raw budgets of 30 requests per hour per source and 60
//! in all sit behind those. Every map here is bounded. Time is passed in so tests drive the
//! clock.
use std::{
    collections::{HashMap, VecDeque},
    hash::Hash,
    net::IpAddr,
    time::{Duration, Instant},
};

/// A waiting request ends after this long without a decision.
pub const REQUEST_TTL: Duration = Duration::from_secs(120);
/// Failed tries that need no wait beyond [`TRY_GUARD`].
pub const FREE_FAILURES: u32 = 5;
/// The least time between a failed try and the next one.
pub const TRY_GUARD: Duration = Duration::from_secs(3);
/// The wait after the 6th, 7th, ... failed try; the last one repeats.
pub const BACKOFF_SECS: [u64; 6] = [30, 60, 120, 300, 900, 3600];
/// A count of failed tries is forgotten after this long without another, counted from
/// the end of its wait.
pub const FORGIVE_AFTER: Duration = Duration::from_secs(3600);
/// A refused device id and its source address wait this long before asking again.
pub const REJECT_COOLDOWN: Duration = Duration::from_secs(600);
/// Failed tries device-wide per hour.
pub const FAILED_PER_HOUR: usize = 20;
/// Requests counted per source per hour. Above what five free tries and the waits allow in
/// an hour, so the waits always trip first.
pub const REQUESTS_PER_SOURCE: usize = 30;
/// Requests counted device-wide per hour. Bounds the per-source map.
pub const REQUESTS_GLOBAL: usize = 60;
/// Devices and sources whose failed tries are tracked at once (each map).
pub const TRACKED: usize = 256;
const RATE_WINDOW: Duration = Duration::from_secs(3600);

/// IPv6 peers are bucketed by /64, since one host can hold a whole prefix.
fn source_bucket(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6((u128::from(v6) & !((1u128 << 64) - 1)).into()),
        v4 => v4,
    }
}

/// Failed tries of one device id or source.
#[derive(Clone, Copy)]
struct Strikes {
    failures: u32,
    last: Instant,
}
impl Strikes {
    /// When the next try may come.
    fn until(&self) -> Instant {
        self.last + backoff(self.failures)
    }
}

/// The wait after `failures` failed tries.
pub fn backoff(failures: u32) -> Duration {
    match failures {
        0 => Duration::ZERO,
        n if n <= FREE_FAILURES => TRY_GUARD,
        n => {
            let step = ((n - FREE_FAILURES - 1) as usize).min(BACKOFF_SECS.len() - 1);
            Duration::from_secs(BACKOFF_SECS[step])
        }
    }
}

/// Whole seconds from `now` to `until`, at least 1.
fn seconds_until(now: Instant, until: Instant) -> u64 {
    (until
        .saturating_duration_since(now)
        .as_millis()
        .div_ceil(1000) as u64)
        .max(1)
}

/// Drop counts forgiven by an hour without a failed try. The hour runs from the end of
/// the wait, so a device that sat out the longest wait does not start over at once.
fn forget<K: Eq + Hash>(map: &mut HashMap<K, Strikes>, now: Instant) {
    map.retain(|_, s| now.saturating_duration_since(s.until()) < FORGIVE_AFTER);
}

/// Count one failed try for `key`; past [`TRACKED`] keys the oldest is forgotten.
fn strike<K: Eq + Hash + Clone>(map: &mut HashMap<K, Strikes>, now: Instant, key: K) {
    forget(map, now);
    if !map.contains_key(&key)
        && map.len() >= TRACKED
        && let Some(oldest) = map
            .iter()
            .min_by_key(|(_, s)| s.last)
            .map(|(k, _)| k.clone())
    {
        map.remove(&oldest);
    }
    let entry = map.entry(key).or_insert(Strikes {
        failures: 0,
        last: now,
    });
    entry.failures = entry.failures.saturating_add(1);
    entry.last = now;
}

#[derive(Default)]
pub struct Limits {
    global: VecDeque<Instant>,
    sources: HashMap<IpAddr, VecDeque<Instant>>,
    rejected_sources: HashMap<IpAddr, Instant>,
    rejected_devices: HashMap<String, Instant>,
    source_strikes: HashMap<IpAddr, Strikes>,
    device_strikes: HashMap<String, Strikes>,
    /// Failed tries in the last hour, device-wide, oldest first.
    failed: VecDeque<Instant>,
}

impl Limits {
    fn forget_old(&mut self, now: Instant) {
        let old = |t: &Instant| now.saturating_duration_since(*t) >= RATE_WINDOW;
        while self.global.front().is_some_and(old) {
            self.global.pop_front();
        }
        self.sources.retain(|_, times| {
            while times.front().is_some_and(old) {
                times.pop_front();
            }
            !times.is_empty()
        });
        while self.failed.front().is_some_and(old) {
            self.failed.pop_front();
        }
        let fresh = |t: &mut Instant| now.saturating_duration_since(*t) < REJECT_COOLDOWN;
        self.rejected_sources.retain(|_, t| fresh(t));
        self.rejected_devices.retain(|_, t| fresh(t));
        forget(&mut self.source_strikes, now);
        forget(&mut self.device_strikes, now);
    }

    /// Whole seconds `source` (device `device_id`) must wait before asking: the longest of
    /// its failed tries, a Reject, the device-wide failed tries and the raw request budgets.
    /// `None` when it may ask now.
    pub fn wait(&mut self, now: Instant, source: IpAddr, device_id: &str) -> Option<u64> {
        self.forget_old(now);
        let hour = |t: Option<&Instant>| t.map(|t| *t + RATE_WINDOW);
        let bucket = source_bucket(source);
        let strikes = |s: Option<&Strikes>| s.map(Strikes::until);
        let mut until = strikes(self.source_strikes.get(&bucket))
            .max(strikes(self.device_strikes.get(device_id)));
        if self.failed.len() >= FAILED_PER_HOUR {
            until = until.max(hour(self.failed.front()));
        }
        if let Some(times) = self.sources.get(&bucket)
            && times.len() >= REQUESTS_PER_SOURCE
        {
            until = until.max(hour(times.front()));
        }
        if self.global.len() >= REQUESTS_GLOBAL {
            until = until.max(hour(self.global.front()));
        }
        let rejected = self
            .rejected_sources
            .get(&bucket)
            .copied()
            .max(self.rejected_devices.get(device_id).copied())
            .map(|at| at + REJECT_COOLDOWN);
        until
            .max(rejected)
            .filter(|until| *until > now)
            .map(|until| seconds_until(now, until))
    }

    /// Count one request from `source` against the raw budgets; `false` when over them.
    /// A refused request is not stored, so the maps never outgrow the global budget.
    pub fn count_request(&mut self, now: Instant, source: IpAddr) -> bool {
        self.forget_old(now);
        let bucket = source_bucket(source);
        let used = self.sources.get(&bucket).map_or(0, VecDeque::len);
        if used >= REQUESTS_PER_SOURCE || self.global.len() >= REQUESTS_GLOBAL {
            return false;
        }
        self.global.push_back(now);
        self.sources.entry(bucket).or_default().push_back(now);
        true
    }

    /// A join forgives the failed tries of `source` and `device_id`.
    pub fn succeeded(&mut self, source: IpAddr, device_id: &str) {
        self.source_strikes.remove(&source_bucket(source));
        self.device_strikes.remove(device_id);
    }

    /// A request refused by Reject or a wrong pick: the device and its source wait
    /// [`REJECT_COOLDOWN`]. A wrong pick is a failed try too.
    pub fn refused(&mut self, now: Instant, source: IpAddr, device_id: &str, wrong: bool) {
        if wrong {
            self.failed(now, source, device_id);
        }
        self.forget_old(now);
        self.rejected_sources.insert(source_bucket(source), now);
        self.rejected_devices.insert(device_id.to_owned(), now);
    }

    /// A failed try: counted for its device and source and device-wide.
    pub fn failed(&mut self, now: Instant, source: IpAddr, device_id: &str) {
        strike(&mut self.source_strikes, now, source_bucket(source));
        strike(&mut self.device_strikes, now, device_id.to_owned());
        self.forget_old(now);
        if self.failed.len() >= FAILED_PER_HOUR {
            self.failed.pop_front();
        }
        self.failed.push_back(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_free_failures_then_escalating_waits() {
        let now = Instant::now();
        let source: IpAddr = "192.0.2.1".parse().unwrap();
        let mut limits = Limits::default();
        for _ in 0..FREE_FAILURES {
            limits.failed(now, source, "a");
        }
        assert_eq!(limits.wait(now, source, "a"), Some(TRY_GUARD.as_secs()));
        limits.failed(now, source, "a");
        assert_eq!(limits.wait(now, source, "a"), Some(BACKOFF_SECS[0]));
        limits.succeeded(source, "a");
        assert_eq!(limits.wait(now, source, "a"), None);
    }

    #[test]
    fn a_reject_waits_ten_minutes_for_device_and_source() {
        let now = Instant::now();
        let source: IpAddr = "2001:db8::1".parse().unwrap();
        let mut limits = Limits::default();
        limits.refused(now, source, "a", false);
        let cooldown = REJECT_COOLDOWN.as_secs();
        assert_eq!(limits.wait(now, source, "b"), Some(cooldown));
        let same_prefix: IpAddr = "2001:db8::2".parse().unwrap();
        assert_eq!(limits.wait(now, same_prefix, "b"), Some(cooldown));
        assert_eq!(limits.wait(now + REJECT_COOLDOWN, source, "a"), None);
    }

    #[test]
    fn raw_request_budget_per_source() {
        let now = Instant::now();
        let source: IpAddr = "192.0.2.1".parse().unwrap();
        let mut limits = Limits::default();
        for _ in 0..REQUESTS_PER_SOURCE {
            assert!(limits.count_request(now, source));
        }
        assert!(!limits.count_request(now, source));
        assert!(limits.wait(now, source, "a").is_some());
    }
}
