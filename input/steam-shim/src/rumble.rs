//! A pad's rumble, played on a thread of its own: an effect upload on a uinput pad waits for
//! MyInput to answer it, which must never stall the game's thread. One setting waits at
//! most, and the newest replaces it. A worker that fails ends, and a later setting starts a
//! new one after a growing pause, so rumble comes back after a passing failure.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, atomic::AtomicBool};
use std::time::{Duration, Instant};

/// Both motors, for `length` or until the next setting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Motors {
    pub strong: u16,
    pub weak: u16,
    pub length: Option<Duration>,
}

const STOP: Motors = Motors {
    strong: 0,
    weak: 0,
    length: None,
};

/// What plays the motors: the pad's force feedback node, or a fake in tests.
pub(crate) trait Motor: Send {
    fn play(&mut self, strong: u16, weak: u16) -> bool;
}

/// Opens the motor, on the worker thread.
pub(crate) type Open = Box<dyn Fn() -> Option<Box<dyn Motor>> + Send + Sync>;

const FIRST_RETRY: Duration = Duration::from_millis(250);
const LAST_RETRY: Duration = Duration::from_secs(4);

static RUMBLE_FAILED: AtomicBool = AtomicBool::new(false);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Default)]
struct Slot {
    pending: Option<Motors>,
    /// The pad left: the worker ends.
    closed: bool,
    /// The worker ended (it could not open or play).
    gone: bool,
    /// The worker played at least once.
    played: bool,
}

#[derive(Default)]
struct Mailbox {
    slot: Mutex<Slot>,
    ready: Condvar,
}

struct State {
    mailbox: Option<Arc<Mailbox>>,
    last: Option<Motors>,
    retry_at: Option<Instant>,
    backoff: Duration,
}

pub(crate) struct Rumbler {
    open: Arc<Open>,
    state: Mutex<State>,
    first_retry: Duration,
}

impl Rumbler {
    pub(crate) fn new(open: Open) -> Rumbler {
        Self::with_retry(open, FIRST_RETRY)
    }

    fn with_retry(open: Open, first_retry: Duration) -> Rumbler {
        Rumbler {
            open: Arc::new(open),
            state: Mutex::new(State {
                mailbox: None,
                last: None,
                retry_at: None,
                backoff: first_retry,
            }),
            first_retry,
        }
    }

    pub(crate) fn set(&self, motors: Motors) {
        let mut s = lock(&self.state);
        let now = Instant::now();
        let ended = s.mailbox.as_ref().map(|m| {
            let slot = lock(&m.slot);
            slot.gone.then_some(slot.played)
        });
        match ended {
            Some(Some(played)) => {
                let wait = if played { self.first_retry } else { s.backoff };
                s.backoff = (wait * 2).min(LAST_RETRY);
                s.retry_at = Some(now + wait);
                s.mailbox = None;
                s.last = None;
                crate::log_once(&RUMBLE_FAILED, "a pad refused rumble; retrying later");
            }
            // Games set the same values every frame; each upload costs MyInput a round trip.
            Some(None) if s.last == Some(motors) && motors.length.is_none() => return,
            _ => {}
        }
        if s.mailbox.is_none() {
            if s.retry_at.is_some_and(|t| now < t) {
                return;
            }
            let mailbox = Arc::new(Mailbox::default());
            let (open, worker) = (self.open.clone(), mailbox.clone());
            let started = std::thread::Builder::new()
                .name("mygs-rumble".into())
                .spawn(move || work(&open, &worker));
            if started.is_err() {
                crate::log_once(&RUMBLE_FAILED, "a pad rumble thread did not start");
                let wait = s.backoff;
                s.backoff = (wait * 2).min(LAST_RETRY);
                s.retry_at = Some(now + wait);
                return;
            }
            s.mailbox = Some(mailbox);
        }
        if let Some(m) = &s.mailbox {
            lock(&m.slot).pending = Some(motors);
            m.ready.notify_one();
        }
        s.last = Some(motors);
    }
}

impl Drop for Rumbler {
    fn drop(&mut self) {
        if let Some(m) = &lock(&self.state).mailbox {
            lock(&m.slot).closed = true;
            m.ready.notify_one();
        }
    }
}

/// Plays the newest setting until the pad leaves or the motor fails.
fn work(open: &Open, mailbox: &Mailbox) {
    let Some(mut motor) = open() else {
        lock(&mailbox.slot).gone = true;
        return;
    };
    let mut until: Option<Instant> = None;
    loop {
        let mut slot = lock(&mailbox.slot);
        let motors = loop {
            if slot.closed {
                return;
            }
            if let Some(m) = slot.pending.take() {
                break m;
            }
            match until {
                Some(t) => {
                    let left = t.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        break STOP;
                    }
                    slot = mailbox
                        .ready
                        .wait_timeout(slot, left)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                }
                None => slot = mailbox.ready.wait(slot).unwrap_or_else(|e| e.into_inner()),
            }
        };
        drop(slot);
        until = motors.length.map(|l| Instant::now() + l);
        let played = motor.play(motors.strong, motors.weak);
        let mut slot = lock(&mailbox.slot);
        if !played {
            slot.gone = true;
            return;
        }
        slot.played = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn motors(strong: u16) -> Motors {
        Motors {
            strong,
            weak: 0,
            length: None,
        }
    }

    /// Records plays; fails the plays whose index is in `fail`, and waits on `gate` first.
    struct Fake {
        plays: Arc<Mutex<Vec<u16>>>,
        fail: Vec<usize>,
        gate: Option<Arc<Mutex<mpsc::Receiver<()>>>>,
    }

    impl Motor for Fake {
        fn play(&mut self, strong: u16, _: u16) -> bool {
            if let Some(gate) = &self.gate {
                let _ = lock(gate).recv();
            }
            let mut plays = lock(&self.plays);
            plays.push(strong);
            !self.fail.contains(&(plays.len() - 1))
        }
    }

    fn wait_for(plays: &Mutex<Vec<u16>>, n: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while lock(plays).len() < n {
            assert!(Instant::now() < deadline, "only {:?}", lock(plays));
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_failed_play_is_retried_after_a_pause() {
        let plays = Arc::new(Mutex::new(Vec::new()));
        let recorded = plays.clone();
        let open: Open = Box::new(move || {
            Some(Box::new(Fake {
                plays: recorded.clone(),
                fail: vec![0],
                gate: None,
            }) as Box<dyn Motor>)
        });
        let rumbler = Rumbler::with_retry(open, Duration::from_millis(30));
        rumbler.set(motors(1));
        wait_for(&plays, 1);
        // Let the failed worker end, then ask inside the pause: dropped, not queued.
        std::thread::sleep(Duration::from_millis(5));
        rumbler.set(motors(2));
        rumbler.set(motors(3));
        std::thread::sleep(Duration::from_millis(40));
        rumbler.set(motors(4));
        wait_for(&plays, 2);
        std::thread::sleep(Duration::from_millis(10));
        assert_eq!(
            *lock(&plays),
            vec![1, 4],
            "the pad plays again after one failure"
        );
    }

    #[test]
    fn settings_sent_while_a_play_blocks_keep_only_the_newest() {
        let plays = Arc::new(Mutex::new(Vec::new()));
        let (release, gate) = mpsc::channel();
        let gate = Arc::new(Mutex::new(gate));
        let recorded = plays.clone();
        let open: Open = Box::new(move || {
            Some(Box::new(Fake {
                plays: recorded.clone(),
                fail: vec![],
                gate: Some(gate.clone()),
            }) as Box<dyn Motor>)
        });
        let rumbler = Rumbler::new(open);
        rumbler.set(motors(1));
        // The worker takes the first setting and blocks in play.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let s = lock(&rumbler.state);
            let taken = lock(&s.mailbox.as_ref().unwrap().slot).pending.is_none();
            if taken {
                break;
            }
            assert!(Instant::now() < deadline);
            drop(s);
            std::thread::sleep(Duration::from_millis(1));
        }
        for strong in 2..=1000 {
            rumbler.set(motors(strong));
        }
        {
            let s = lock(&rumbler.state);
            let slot = lock(&s.mailbox.as_ref().unwrap().slot);
            assert_eq!(
                slot.pending,
                Some(motors(1000)),
                "one pending setting, the newest"
            );
        }
        release.send(()).unwrap();
        release.send(()).unwrap();
        wait_for(&plays, 2);
        std::thread::sleep(Duration::from_millis(10));
        assert_eq!(*lock(&plays), vec![1, 1000]);
    }
}
