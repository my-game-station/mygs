//! Host side of microphone passthrough (build list 150): whether the device may send it,
//! read at most every [`RECHECK`] on the datagram path. No host switch: the device turns it on itself.
use super::Host;
use std::time::{Duration, Instant};

const RECHECK: Duration = Duration::from_secs(2);

/// Whether a device may send its microphone: every paired device may when the
/// host can play it into the game.
pub(super) fn allowed(h: &Host) -> bool {
    h.config.integration.is_some()
}

/// One connection's view of the setting, so 50 packets a second do not read it 50 times.
#[derive(Default)]
pub(super) struct Gate(Option<(Instant, bool)>);
impl Gate {
    pub(super) fn open(&mut self, now: Instant, read: impl FnOnce() -> bool) -> bool {
        match self.0 {
            Some((at, open)) if now.duration_since(at) < RECHECK => open,
            _ => {
                let open = read();
                self.0 = Some((now, open));
                open
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_is_read_again_only_after_the_interval() {
        let (mut gate, start, mut reads) = (Gate::default(), Instant::now(), 0);
        let mut ask = |gate: &mut Gate, after: u64, value: bool| {
            gate.open(start + Duration::from_millis(after), || {
                reads += 1;
                value
            })
        };
        assert!(!ask(&mut gate, 0, false));
        // Turned on: seen at the next reading, not before.
        assert!(!ask(&mut gate, 1_000, true));
        assert!(ask(&mut gate, 2_000, true));
        assert!(ask(&mut gate, 3_000, false));
        assert!(!ask(&mut gate, 4_000, false));
        assert_eq!(reads, 3);
    }
}
