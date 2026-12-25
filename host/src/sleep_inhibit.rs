//! Keep the host awake while it streams or a game runs (`hosting.keep_awake`). Controller input from a
//! remote device is not desktop activity, so without this the host may suspend or lock
//! mid-game. The inhibitor is a logind `sleep:idle` block lock held by a `systemd-inhibit`
//! child that runs `cat` on a pipe only this process holds: dropping the lock, or this
//! process dying for any reason, closes the pipe and logind releases the lock.
use std::process::{Child, Command, Stdio};

/// Anything whose drop releases the lock.
pub type Lock = Box<dyn Send>;
type Take = Box<dyn Fn() -> Option<Lock> + Send>;

pub struct KeepAwake {
    enabled: bool,
    live: bool,
    /// A game runs here, played locally, streamed, or waiting for Resume after a lost stream.
    game: bool,
    /// `Some(None)`: tried this stream and failed; not retried until the next one.
    held: Option<Option<Lock>>,
    take: Take,
}

impl KeepAwake {
    pub fn new(enabled: bool) -> Self {
        Self::with(enabled, Box::new(systemd_inhibit))
    }

    pub fn with(enabled: bool, take: Take) -> Self {
        Self {
            enabled,
            live: false,
            game: false,
            held: None,
            take,
        }
    }

    pub fn enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        self.apply();
    }

    /// A stream (or a remote launch feeding one) is active.
    pub fn streaming(&mut self, live: bool) {
        self.live = live;
        self.apply();
    }

    /// A game is running on this host (one waiting for Resume keeps it awake too).
    pub fn game_running(&mut self, running: bool) {
        self.game = running;
        self.apply();
    }

    fn apply(&mut self) {
        let want = self.enabled && (self.live || self.game);
        if want && self.held.is_none() {
            let lock = (self.take)();
            mygs_library::log::line(
                "host",
                if lock.is_some() {
                    "Keep awake: sleep and idle blocked while a game runs or streams"
                } else {
                    "Keep awake: could not block sleep (systemd-inhibit unavailable)"
                },
            );
            self.held = Some(lock);
        } else if !want
            && let Some(lock) = self.held.take()
            && lock.is_some()
        {
            mygs_library::log::line("host", "Keep awake: sleep and idle allowed again");
        }
    }
}

struct Inhibitor(Child);

impl Drop for Inhibitor {
    fn drop(&mut self) {
        // Closing stdin ends `cat` and the lock; kill covers a stuck child. Then reap it.
        drop(self.0.stdin.take());
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn systemd_inhibit() -> Option<Lock> {
    Command::new("systemd-inhibit")
        .args([
            "--what=sleep:idle",
            "--who=MyGS",
            "--why=A game stream is active",
            "--mode=block",
            "cat",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
        .map(|child| Box::new(Inhibitor(child)) as Lock)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicIsize, AtomicUsize, Ordering},
    };

    struct Fake(Arc<AtomicIsize>);
    impl Drop for Fake {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn fake(works: bool) -> (KeepAwake, Arc<AtomicIsize>, Arc<AtomicUsize>) {
        let (held, takes) = (Arc::new(AtomicIsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (h, t) = (held.clone(), takes.clone());
        let keep = KeepAwake::with(
            true,
            Box::new(move || {
                t.fetch_add(1, Ordering::SeqCst);
                works.then(|| {
                    h.fetch_add(1, Ordering::SeqCst);
                    Box::new(Fake(h.clone())) as Lock
                })
            }),
        );
        (keep, held, takes)
    }

    #[test]
    fn the_lock_is_held_once_per_stream_and_dropped_when_it_ends() {
        let (mut keep, held, takes) = fake(true);
        keep.streaming(true);
        keep.streaming(true);
        assert_eq!(held.load(Ordering::SeqCst), 1);
        assert_eq!(takes.load(Ordering::SeqCst), 1);
        keep.streaming(false);
        assert_eq!(held.load(Ordering::SeqCst), 0);
        keep.streaming(true);
        assert_eq!(takes.load(Ordering::SeqCst), 2);
        drop(keep);
        assert_eq!(held.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_running_game_holds_the_lock_without_a_stream() {
        let (mut keep, held, _) = fake(true);
        keep.game_running(true);
        assert_eq!(held.load(Ordering::SeqCst), 1);
        keep.streaming(true);
        keep.streaming(false);
        assert_eq!(
            held.load(Ordering::SeqCst),
            1,
            "a lost stream keeps the waiting game's lock"
        );
        keep.game_running(false);
        assert_eq!(held.load(Ordering::SeqCst), 0);
        keep.enabled(false);
        keep.game_running(true);
        assert_eq!(
            held.load(Ordering::SeqCst),
            0,
            "the setting off never holds it"
        );
    }

    #[test]
    fn the_setting_releases_and_retakes_during_a_stream() {
        let (mut keep, held, _) = fake(true);
        keep.streaming(true);
        keep.enabled(false);
        assert_eq!(held.load(Ordering::SeqCst), 0);
        keep.enabled(true);
        assert_eq!(held.load(Ordering::SeqCst), 1);
        let (mut off, held, takes) = fake(true);
        off.enabled(false);
        off.streaming(true);
        assert_eq!(
            (held.load(Ordering::SeqCst), takes.load(Ordering::SeqCst)),
            (0, 0)
        );
    }

    #[test]
    fn a_failed_lock_is_not_retried_until_the_next_stream() {
        let (mut keep, _, takes) = fake(false);
        keep.streaming(true);
        keep.streaming(true);
        assert_eq!(takes.load(Ordering::SeqCst), 1);
        keep.streaming(false);
        keep.streaming(true);
        assert_eq!(takes.load(Ordering::SeqCst), 2);
    }
}
