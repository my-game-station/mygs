//! The input reader must reach EOF even while the desktop thread is blocked.
use mss_mynav::input::Input;
use std::{
    collections::VecDeque,
    sync::{Condvar, Mutex},
    time::Duration,
};

#[derive(Default)]
pub struct Inbox {
    pending: Mutex<Pending>,
    wake: Condvar,
}

/// Longest a press waits for its answer.
pub const PATIENCE: Duration = Duration::from_millis(250);
/// The same when only a slow scan of an unchanged launcher was in the way.
pub const PATIENCE_UNCHANGED: Duration = Duration::from_secs(1);

// A second of two moving sticks and triggers, and room for buttons.
const CAPACITY: usize = 1024;

#[derive(Default)]
struct Pending {
    queue: VecDeque<(Duration, Option<Input>)>,
    reset: bool,
    closed: bool,
}

#[derive(Debug, PartialEq)]
pub enum Delivery {
    Closed,
    Reset,
    Idle,
    Message(Option<Input>),
}

impl Inbox {
    pub fn push(&self, now: Duration, input: Option<Input>) {
        let mut pending = self.pending.lock().unwrap();
        if pending.queue.len() == CAPACITY {
            pending.queue.clear();
            pending.reset = true;
        }
        pending.queue.push_back((now, input));
        self.wake.notify_one();
    }
    pub fn close(&self) {
        self.pending.lock().unwrap().closed = true;
        self.wake.notify_one();
    }
    pub fn closed(&self) -> bool {
        self.pending.lock().unwrap().closed
    }
    pub fn len(&self) -> usize {
        self.pending.lock().unwrap().queue.len()
    }
    pub fn wait(&self, timeout: Duration) {
        let pending = self.pending.lock().unwrap();
        if pending.queue.is_empty() && !pending.closed {
            drop(self.wake.wait_timeout(pending, timeout).unwrap());
        }
    }
    pub fn take(&self, now: Duration, patience: Duration) -> Delivery {
        let mut p = self.pending.lock().unwrap();
        if p.closed {
            return Delivery::Closed;
        }
        while p
            .queue
            .front()
            .is_some_and(|(at, _)| now.saturating_sub(*at) > patience)
        {
            p.queue.pop_front();
            p.reset = true;
        }
        if std::mem::take(&mut p.reset) {
            return Delivery::Reset;
        }
        p.queue
            .pop_front()
            .map_or(Delivery::Idle, |(_, i)| Delivery::Message(i))
    }
}

/// Events the stdout thread has not confirmed yet, timed from the first one sent: time spent
/// scanning before it is not the writer's.
pub struct Unconfirmed {
    count: usize,
    since: Duration,
}
impl Unconfirmed {
    /// `sent` events are on their way since `now`.
    pub fn new(sent: usize, now: Duration) -> Self {
        Self {
            count: sent,
            since: now,
        }
    }
    pub fn sent(&mut self, now: Duration) {
        if self.count == 0 {
            self.since = now;
        }
        self.count += 1;
    }
    pub fn confirmed(&mut self, now: Duration) {
        self.count = self.count.saturating_sub(1);
        self.since = now;
    }
    pub fn any(&self) -> bool {
        self.count > 0
    }
    pub fn stuck(&self, now: Duration) -> bool {
        self.any() && now.saturating_sub(self.since) > Duration::from_millis(500)
    }
}

#[test]
fn only_an_unread_event_ends_the_helper_not_the_scan_before_it() {
    let ms = Duration::from_millis;
    let mut events = Unconfirmed::new(1, ms(0));
    assert!(!events.stuck(ms(500)));
    assert!(events.stuck(ms(501)));
    events.confirmed(ms(501));
    // 800 ms of scanning with nothing on its way, then an outline.
    assert!(!events.stuck(ms(1301)));
    events.sent(ms(1301));
    assert!(!events.stuck(ms(1302)));
    // A second event does not restart the first one's time.
    events.sent(ms(1700));
    assert!(events.stuck(ms(1802)));
    events.confirmed(ms(1803));
    assert!(events.any() && !events.stuck(ms(1804)));
}

#[test]
fn a_press_made_during_a_slow_scan_is_kept_only_for_an_unchanged_launcher() {
    let press = || {
        mss_mynav::protocol::decode(
            r#"{"version":2,"type":"input","action":"A","state":"pressed"}"#,
        )
    };
    let (at, now) = (Duration::from_millis(100), Duration::from_millis(900));
    let inbox = Inbox::default();
    // A stick kept moving during the scan too.
    for _ in 0..100 {
        inbox.push(at, press());
    }
    assert_eq!(inbox.len(), 100);
    assert_eq!(
        inbox.take(now, PATIENCE_UNCHANGED),
        Delivery::Message(press())
    );
    assert_eq!(inbox.take(now, PATIENCE), Delivery::Reset);
    assert_eq!(inbox.take(now, PATIENCE), Delivery::Idle);
}

#[test]
fn eof_preempts_even_a_full_queue() {
    let inbox = Inbox::default();
    for _ in 0..=CAPACITY {
        inbox.push(Duration::ZERO, None);
    }
    inbox.close();
    assert!(inbox.closed());
    inbox.wait(Duration::ZERO);
    assert_eq!(
        inbox.take(Duration::ZERO, PATIENCE_UNCHANGED),
        Delivery::Closed
    );
}

#[test]
fn expired_input_cancels_holds_without_replaying_presses() {
    let inbox = Inbox::default();
    let press = || {
        mss_mynav::protocol::decode(
            r#"{"version":2,"type":"input","action":"A","state":"pressed"}"#,
        )
    };
    inbox.push(Duration::ZERO, press());
    inbox.push(Duration::from_millis(1), None);
    let now = Duration::from_millis(1001);
    assert_eq!(inbox.take(now, PATIENCE_UNCHANGED), Delivery::Reset);
    assert_eq!(inbox.take(now, PATIENCE_UNCHANGED), Delivery::Message(None));
    assert_eq!(inbox.take(now, PATIENCE_UNCHANGED), Delivery::Idle);
}
