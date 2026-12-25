//! Continue here on the host itself: the stream crosses loopback, so the
//! settings that protect a network path only add delay. Remote streams never come here.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// The host address is this machine (127.0.0.1, ::1 or a mapped loopback). A name is not.
pub fn is_local(host: &str) -> bool {
    host.parse::<std::net::SocketAddr>()
        .is_ok_and(|address| address.ip().to_canonical().is_loopback())
}

/// The media sockets ask for 4 MiB (`media_udp::RECEIVE_BUFFER`); below that the kernel clamps
/// them and an unpaced keyframe burst can overflow the receive queue, so pacing stays on.
const UNPACED_RMEM: usize = 4 * 1024 * 1024;

/// `net.core.rmem_max` lets an unpaced keyframe burst fit the receive queue.
pub fn unpaced_fits(rmem_max: Option<usize>) -> bool {
    rmem_max.is_some_and(|bytes| bytes >= UNPACED_RMEM)
}

pub fn rmem_max() -> Option<usize> {
    std::fs::read_to_string("/proc/sys/net/core/rmem_max")
        .ok()?
        .trim()
        .parse()
        .ok()
}

static STAGE_TIMES: AtomicBool = AtomicBool::new(false);

/// Print receive times for this process: a local stream, or `MYGS_AUDIO_STATS` (the player's
/// opt-in video timing switch).
pub fn enable_stage_times() {
    STAGE_TIMES.store(true, Relaxed);
}
pub fn stage_times() -> bool {
    STAGE_TIMES.load(Relaxed) || std::env::var_os("MYGS_AUDIO_STATS").is_some()
}

const WINDOW: Duration = Duration::from_secs(5);

// Written from the media receive path, which must not block or print.
static FRAMES: AtomicU64 = AtomicU64::new(0);
static TOTAL_NS: AtomicU64 = AtomicU64::new(0);
static MAX_NS: AtomicU64 = AtomicU64::new(0);

/// One completed access unit: first datagram to the unit complete.
pub fn received(age_ns: u64) {
    FRAMES.fetch_add(1, Relaxed);
    TOTAL_NS.fetch_add(age_ns, Relaxed);
    MAX_NS.fetch_max(age_ns, Relaxed);
}

/// The receive times, summarised every five seconds by the stats tick.
#[derive(Default)]
pub struct ReceiveTimes {
    window: Option<Instant>,
}
impl ReceiveTimes {
    pub fn take(&mut self, now: Instant) -> Option<String> {
        let start = *self.window.get_or_insert(now);
        if now.duration_since(start) < WINDOW {
            return None;
        }
        self.window = Some(now);
        // shortcut: the three counters are taken one by one, so a unit landing in between
        // may split across windows; fine for a diagnostic line.
        let frames = FRAMES.swap(0, Relaxed);
        let (total, max) = (TOTAL_NS.swap(0, Relaxed), MAX_NS.swap(0, Relaxed));
        (frames > 0).then(|| {
            format!(
                "MyGS receive times: frames={frames} receive_mean={:.2}ms receive_max={:.2}ms",
                total as f64 / frames as f64 / 1e6,
                max as f64 / 1e6
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_loopback_host_address_is_local() {
        for local in [
            "127.0.0.1:47990",
            "127.8.0.1:1",
            "[::1]:47990",
            "[::ffff:127.0.0.1]:1",
        ] {
            assert!(is_local(local), "{local}");
        }
        for remote in [
            "192.168.7.3:47990",
            "[fd7a:115c:a1e0::1]:1",
            "localhost:47990",
            "GamingPc",
            "",
        ] {
            assert!(!is_local(remote), "{remote}");
        }
    }

    #[test]
    fn pacing_goes_off_only_when_the_receive_queue_holds_a_burst() {
        assert!(!unpaced_fits(None));
        assert!(!unpaced_fits(Some(212_992)));
        assert!(!unpaced_fits(Some(UNPACED_RMEM - 1)));
        assert!(unpaced_fits(Some(UNPACED_RMEM)));
        assert!(unpaced_fits(Some(16 * 1024 * 1024)));
    }

    #[test]
    fn receive_times_print_one_line_per_window_and_start_over() {
        let start = Instant::now();
        let mut times = ReceiveTimes::default();
        received(500_000);
        assert_eq!(times.take(start), None);
        received(1_500_000);
        received(1_000_000);
        assert_eq!(times.take(start + Duration::from_secs(1)), None);
        assert_eq!(
            times.take(start + WINDOW).as_deref(),
            Some("MyGS receive times: frames=3 receive_mean=1.00ms receive_max=1.50ms")
        );
        received(200_000);
        received(400_000);
        assert_eq!(times.take(start + WINDOW + Duration::from_secs(1)), None);
        assert_eq!(
            times.take(start + WINDOW * 2).as_deref(),
            Some("MyGS receive times: frames=2 receive_mean=0.30ms receive_max=0.40ms")
        );
        assert_eq!(times.take(start + WINDOW * 3), None);
    }
}
