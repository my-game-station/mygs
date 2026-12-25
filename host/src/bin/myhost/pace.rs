//! How often the worker's main loop looks at the game. The worker runs all day, so with no
//! game its timers stop and `Management::began` wakes it (the 1 s registry tick checks too).
use super::Host;
use std::time::Duration;
use tokio::time::{Interval, MissedTickBehavior, interval};

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Load {
    Idle,
    /// A game on this host's own screen with no virtual pad: the 10 ms tick is enough.
    NoPads,
    /// A game's rumble ioctl blocks until it is answered, and a take-over's pad input is
    /// applied on this tick (`RunningGame::pump_feedback`): every millisecond.
    Pads,
}

/// What `h` needs now.
pub(super) fn load(h: &Host) -> Load {
    let management = &h.management;
    if h.running.is_some() || management.local_remote.is_some() {
        return Load::Pads;
    }
    match &management.local_pads {
        None => Load::Idle,
        Some(local) if local.idle() => Load::NoPads,
        Some(_) => Load::Pads,
    }
}

pub(super) struct Pace {
    pub feedback: Interval,
    pub tick: Interval,
    load: Load,
}
impl Pace {
    pub fn new() -> Self {
        let mut feedback = interval(Duration::from_millis(1));
        feedback.set_missed_tick_behavior(MissedTickBehavior::Skip);
        Self {
            feedback,
            tick: interval(Duration::from_millis(10)),
            load: Load::Idle,
        }
    }
    pub fn ticks(&self) -> bool {
        self.load != Load::Idle
    }
    pub fn feeds(&self) -> bool {
        self.load == Load::Pads
    }
    /// A timer that starts again fires at once, and never for the time it was stopped.
    pub fn set(&mut self, load: Load) {
        let (ticked, fed) = (self.ticks(), self.feeds());
        self.load = load;
        if self.ticks() && !ticked {
            self.tick.reset_immediately();
        }
        if self.feeds() && !fed {
            self.feedback.reset_immediately();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::Notify;
    use tokio::time::{Instant, sleep, timeout};

    /// Runs the loop's own select for `span`: how often each timer fired, and when first.
    async fn run(pace: &mut Pace, began: &Notify, span: Duration) -> (u32, u32, Option<Duration>) {
        let start = Instant::now();
        let (mut feedback, mut ticks, mut first) = (0, 0, None);
        let _ = timeout(span, async {
            loop {
                tokio::select! {
                    _ = began.notified(), if !pace.ticks() => pace.set(Load::Pads),
                    _ = pace.feedback.tick(), if pace.feeds() => {
                        feedback += 1;
                        first.get_or_insert(start.elapsed());
                    }
                    _ = pace.tick.tick(), if pace.ticks() => ticks += 1,
                }
            }
        })
        .await;
        (feedback, ticks, first)
    }

    #[tokio::test(start_paused = true)]
    async fn no_game_wakes_nothing_and_a_game_is_fed_every_millisecond_from_its_start() {
        let (mut pace, began) = (Pace::new(), Notify::new());
        let hour = Duration::from_secs(3600);
        assert_eq!(run(&mut pace, &began, hour).await, (0, 0, None));
        began.notify_one();
        let (feedback, ticks, first) = run(&mut pace, &began, Duration::from_millis(1000)).await;
        // At once, at the full rate, and with no burst for the hour that was slept.
        assert!(first.unwrap() <= Duration::from_millis(1), "{first:?}");
        assert!((999..=1001).contains(&feedback), "{feedback}");
        assert!((100..=101).contains(&ticks), "{ticks}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_local_game_without_a_virtual_pad_keeps_only_the_10_ms_tick() {
        let (mut pace, began) = (Pace::new(), Notify::new());
        pace.set(Load::NoPads);
        let (feedback, ticks, _) = run(&mut pace, &began, Duration::from_millis(1000)).await;
        assert_eq!(feedback, 0);
        assert!((100..=101).contains(&ticks), "{ticks}");
        // A pad joins: fed at the full rate again.
        sleep(Duration::from_secs(60)).await;
        pace.set(Load::Pads);
        let (feedback, _, first) = run(&mut pace, &began, Duration::from_millis(100)).await;
        assert!((99..=101).contains(&feedback), "{feedback}");
        assert!(first.unwrap() <= Duration::from_millis(1), "{first:?}");
    }
}
