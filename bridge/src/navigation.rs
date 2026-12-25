use gilrs::{Axis, Button, EventType};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// One navigation step from a pad: `action` as the views name it, `family` for prompts.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct Navigation {
    pub action: &'static str,
    pub family: &'static str,
}

fn controller_family(name: &str, vendor: Option<u16>) -> &'static str {
    let name = name.to_ascii_lowercase();
    if vendor == Some(0x054c)
        || ["playstation", "dualshock", "dualsense", "sony"]
            .iter()
            .any(|s| name.contains(s))
    {
        "playstation"
    } else if vendor == Some(0x045e) || name.contains("xbox") || name.contains("x-box") {
        "xbox"
    } else {
        "generic"
    }
}

/// The pads the host makes for a game's players (`myinput`'s uinput and uhid devices) are
/// named "MyGS Remote ...". They carry another device's input to the game, never to the launcher.
fn host_made(os_name: &str) -> bool {
    os_name.starts_with("MyGS Remote")
}

fn button_action(button: Button) -> Option<&'static str> {
    match button {
        Button::South => Some("confirm"),
        Button::East => Some("back"),
        // Y game menu, X filters, Select notifications.
        Button::North => Some("menu"),
        Button::West => Some("filters"),
        Button::Select => Some("notifications"),
        Button::Start => Some("app-menu"),
        Button::LeftTrigger => Some("previous-section"),
        Button::RightTrigger => Some("next-section"),
        Button::LeftTrigger2 => Some("previous-settings"),
        Button::RightTrigger2 => Some("next-settings"),
        Button::DPadUp => Some("up"),
        Button::DPadDown => Some("down"),
        Button::DPadLeft => Some("left"),
        Button::DPadRight => Some("right"),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    Button(Button),
    Axis(Axis),
}

struct Held {
    device: usize,
    source: Source,
    navigation: Navigation,
    next: Instant,
}

#[derive(Default)]
struct NavigationState {
    held: Option<Held>,
    // Track every directional source, even when another input owns the repeat,
    // with its latest direction so the repeat can fall back to it.
    active: Vec<(usize, Source, Navigation)>,
    // Inputs held while the launcher is inactive must return to neutral before
    // they can navigate again, including analog jitter after focus returns.
    blocked: Vec<(usize, Source)>,
    // A reader opened after a loan: each stick must read neutral once before it navigates.
    fresh_axes: bool,
    neutral: Vec<(usize, Source)>,
}

impl NavigationState {
    fn block(&mut self, device: usize, source: Source) {
        if !self.blocked.contains(&(device, source)) {
            self.blocked.push((device, source));
        }
    }

    fn pause(&mut self) {
        self.held = None;
        self.blocked = self.active.iter().map(|a| (a.0, a.1)).collect();
    }

    fn release(&mut self, device: usize, source: Source, now: Instant) {
        if matches!(source, Source::Axis(_)) && !self.neutral.contains(&(device, source)) {
            self.neutral.push((device, source));
        }
        self.active
            .retain(|input| (input.0, input.1) != (device, source));
        self.blocked.retain(|input| *input != (device, source));
        if self
            .held
            .as_ref()
            .is_some_and(|held| held.device == device && held.source == source)
        {
            // A diagonal release hands the repeat to a source still held.
            self.held = self
                .active
                .iter()
                .find(|a| !self.blocked.contains(&(a.0, a.1)))
                .map(|a| Held {
                    device: a.0,
                    source: a.1,
                    navigation: a.2,
                    next: now + Duration::from_millis(110),
                });
        }
    }

    fn disconnect(&mut self, device: usize) {
        self.neutral.retain(|input| input.0 != device);
        self.active.retain(|input| input.0 != device);
        self.blocked.retain(|input| input.0 != device);
        if self.held.as_ref().is_some_and(|held| held.device == device) {
            self.held = None;
        }
    }

    fn press(
        &mut self,
        device: usize,
        source: Source,
        navigation: Navigation,
        focused: bool,
        now: Instant,
    ) -> Option<Navigation> {
        let directional = matches!(navigation.action, "up" | "down" | "left" | "right");
        if self.fresh_axes
            && matches!(source, Source::Axis(_))
            && !self.neutral.contains(&(device, source))
        {
            self.block(device, source);
        }
        if directional {
            match self
                .active
                .iter_mut()
                .find(|a| (a.0, a.1) == (device, source))
            {
                Some(entry) => entry.2 = navigation,
                None => self.active.push((device, source, navigation)),
            }
        }
        if !focused {
            if directional {
                self.block(device, source);
            }
            return None;
        }
        if self.blocked.contains(&(device, source)) {
            return None;
        }
        if directional {
            if self.held.as_ref().is_some_and(|held| {
                held.device == device && held.source == source && held.navigation == navigation
            }) {
                return None;
            }
            self.held = Some(Held {
                device,
                source,
                navigation,
                next: now + Duration::from_millis(350),
            });
        } else {
            self.held = None;
        }
        Some(navigation)
    }

    fn repeat(&mut self, now: Instant) -> Option<Navigation> {
        let held = self.held.as_mut()?;
        if now < held.next {
            return None;
        }
        held.next = now + Duration::from_millis(110);
        Some(held.navigation)
    }
}

/// A gamepad event as navigation reads it, with the pad's family.
#[derive(Clone, Copy, Debug, PartialEq)]
enum PadEvent {
    Pressed(Button),
    Released(Button),
    Axis(Axis, f32),
    Disconnected,
}
trait Reader {
    fn next(&mut self) -> Option<(usize, PadEvent, &'static str)>;
    /// Whether a controller that can navigate is connected.
    fn connected(&self) -> bool;
}
struct GilrsReader(gilrs::Gilrs);
impl Reader for GilrsReader {
    fn next(&mut self) -> Option<(usize, PadEvent, &'static str)> {
        loop {
            let event = self.0.next_event()?;
            let pad = match event.event {
                EventType::ButtonPressed(button, _) => PadEvent::Pressed(button),
                EventType::ButtonReleased(button, _) => PadEvent::Released(button),
                EventType::AxisChanged(axis @ (Axis::LeftStickX | Axis::LeftStickY), value, _) => {
                    PadEvent::Axis(axis, value)
                }
                EventType::Disconnected => PadEvent::Disconnected,
                _ => continue,
            };
            let gamepad = self.0.gamepad(event.id);
            if host_made(gamepad.os_name()) {
                continue;
            }
            let family = controller_family(gamepad.name(), gamepad.vendor_id());
            return Some((usize::from(event.id), pad, family));
        }
    }
    fn connected(&self) -> bool {
        self.0.gamepads().any(|(_, pad)| !host_made(pad.os_name()))
    }
}

/// How often the thread looks while no press can act: window unfocused, controllers lent, or
/// none connected. `wake` ends that wait at once.
const IDLE: Duration = Duration::from_millis(80);
/// Counts the changes that let a press act again (focus, loan, a stream that ended).
static CHANGES: Mutex<u64> = Mutex::new(0);
static CHANGED: Condvar = Condvar::new();
/// Call after such a change, so the first press is read as early as during navigation.
pub fn wake() {
    *CHANGES.lock().unwrap_or_else(|e| e.into_inner()) += 1;
    CHANGED.notify_all();
}
fn changes() -> u64 {
    *CHANGES.lock().unwrap_or_else(|e| e.into_inner())
}
/// Waits for a change after `seen`, for at most `limit`.
fn wait_for_change(seen: u64, limit: Duration) {
    let changes = CHANGES.lock().unwrap_or_else(|e| e.into_inner());
    let _ = CHANGED.wait_timeout_while(changes, limit, |now| *now == seen);
}

/// The launcher lends its controllers to a daemon-owned controllers-only relay
/// (`controllers.join`). While lent, navigation holds no gilrs reader at all; it opens a
/// new one when the daemon reports idle, with every stick blocked until it reads neutral
/// (gilrs reports a held stick's value on open). Lent from the start: only the daemon's
/// idle report, also after a reconnect, gives the controllers back.
pub struct Loan {
    wanted: AtomicBool,
    /// The acknowledgement: no reader is open.
    lent: AtomicBool,
    /// Bumped by every join start and end, so a status read before it cannot return input.
    epoch: AtomicU64,
    joins: AtomicUsize,
}
pub static LOAN: Loan = Loan::new();

/// While a controller on this device is on its test page, its buttons are the thing under
/// test: navigation ignores controllers, as it does while the window is unfocused. The
/// test page's reads renew this, so it ends by itself when the page closes.
static TEST_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
const TEST_HOLD: Duration = Duration::from_millis(1500);
fn uptime_ms() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}
pub fn hold_for_test() {
    TEST_UNTIL_MS.store(uptime_ms() + TEST_HOLD.as_millis() as u64, SeqCst);
}
pub(crate) fn testing() -> bool {
    uptime_ms() < TEST_UNTIL_MS.load(SeqCst)
}
impl Loan {
    const fn new() -> Self {
        Self {
            wanted: AtomicBool::new(true),
            lent: AtomicBool::new(true),
            epoch: AtomicU64::new(0),
            joins: AtomicUsize::new(0),
        }
    }
    /// Lends the controllers for one join request; the daemon's state gives them back.
    pub fn begin_join(&self) -> JoinGuard<'_> {
        self.joins.fetch_add(1, SeqCst);
        self.epoch.fetch_add(1, SeqCst);
        self.wanted.store(true, SeqCst);
        wake();
        JoinGuard(self)
    }
    /// Waits until navigation has dropped its reader.
    pub async fn lent(&self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        while !self.lent.load(SeqCst) {
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(4)).await;
        }
        true
    }
    pub fn observe(&self) -> u64 {
        self.epoch.load(SeqCst)
    }
    /// The daemon's join state, read after `observe` returned `seen`: lent while it holds a
    /// join. Ignored while a join request runs or if one started or ended since.
    pub fn report(&self, seen: u64, lent: bool) {
        if self.joins.load(SeqCst) == 0
            && self.epoch.load(SeqCst) == seen
            && self.wanted.swap(lent, SeqCst) != lent
        {
            wake();
        }
    }
    fn wanted(&self) -> bool {
        self.wanted.load(SeqCst)
    }
}
pub struct JoinGuard<'a>(&'a Loan);
impl Drop for JoinGuard<'_> {
    fn drop(&mut self) {
        self.0.epoch.fetch_add(1, SeqCst);
        self.0.joins.fetch_sub(1, SeqCst);
    }
}

type Open<R> = Box<dyn FnMut() -> Option<R> + Send>;
struct Navigator<R> {
    reader: Option<R>,
    open: Open<R>,
    /// gilrs could not start; as before, navigation stays off.
    unavailable: bool,
    state: NavigationState,
    /// The native app's palette binding: Select held `SELECT_HOLD` is `palette`, a shorter
    /// press is `notifications` on its release. Off, Select is `notifications` on the press.
    hold_select: bool,
    /// When Select went down, with the pad's family; `None` once it fired or was forgotten.
    select_down: Option<(Instant, &'static str)>,
    was_focused: bool,
}

/// How long Select is held for the command palette.
const SELECT_HOLD: Duration = Duration::from_millis(500);
impl<R: Reader> Navigator<R> {
    fn new(open: impl FnMut() -> Option<R> + Send + 'static) -> Self {
        Self {
            reader: None,
            open: Box::new(open),
            unavailable: false,
            state: NavigationState::default(),
            hold_select: false,
            select_down: None,
            was_focused: false,
        }
    }
    /// `tick`, after dropping what queued up while unfocused: a press made in a game must not
    /// act in the launcher once focus returns.
    fn step(&mut self, loan: &Loan, focused: bool, now: Instant) -> Vec<Navigation> {
        if focused && !self.was_focused {
            self.tick(loan, false, now);
        }
        self.was_focused = focused;
        self.tick(loan, focused, now)
    }
    /// One 8 ms step: the actions to emit.
    fn tick(&mut self, loan: &Loan, focused: bool, now: Instant) -> Vec<Navigation> {
        if loan.wanted() {
            // Drop before acknowledging, and forget every held input and repeat.
            self.reader = None;
            self.state = NavigationState::default();
            self.select_down = None;
            loan.lent.store(true, SeqCst);
            return vec![];
        }
        if self.reader.is_none() {
            if self.unavailable {
                return vec![];
            }
            self.reader = (self.open)();
            self.unavailable = self.reader.is_none();
            self.state = NavigationState {
                fresh_axes: true,
                ..Default::default()
            };
            loan.lent.store(false, SeqCst);
        }
        let Some(reader) = &mut self.reader else {
            return vec![];
        };
        let state = &mut self.state;
        if !focused {
            state.pause();
            self.select_down = None;
        }
        let mut out = vec![];
        while let Some((device, event, family)) = reader.next() {
            let (source, action) = match event {
                PadEvent::Pressed(Button::Select) if self.hold_select => {
                    if focused {
                        self.select_down = Some((now, family));
                    }
                    continue;
                }
                PadEvent::Released(Button::Select) if self.hold_select => {
                    if let Some((_, family)) = self.select_down.take() {
                        out.push(Navigation {
                            action: "notifications",
                            family,
                        });
                    }
                    continue;
                }
                PadEvent::Pressed(button) => (Source::Button(button), button_action(button)),
                PadEvent::Axis(axis, value) => {
                    let source = Source::Axis(axis);
                    if value.abs() < 0.35 {
                        state.release(device, source, now);
                    }
                    let action = if axis == Axis::LeftStickX {
                        direction(value, "left", "right")
                    } else {
                        direction(value, "down", "up")
                    };
                    (source, action)
                }
                PadEvent::Released(button) => {
                    state.release(device, Source::Button(button), now);
                    continue;
                }
                PadEvent::Disconnected => {
                    state.disconnect(device);
                    continue;
                }
            };
            if let Some(action) = action
                && let Some(navigation) =
                    state.press(device, source, Navigation { action, family }, focused, now)
            {
                out.push(navigation);
            }
        }
        if let Some((down, family)) = self.select_down
            && now.saturating_duration_since(down) >= SELECT_HOLD
        {
            self.select_down = None;
            out.push(Navigation {
                action: "palette",
                family,
            });
        }
        out.extend(state.repeat(now));
        out
    }
}

/// Native controller navigation remains available when the view has no Gamepad API.
/// Only the focused launcher receives events; gameplay is owned by myclient, and a
/// controllers-only join borrows the controllers (`LOAN`). `focused` says whether the app's
/// view has focus, `emit` hands each step to it. An `overlay` reader keeps its own loan:
/// the tray reads pads only while its overlay is focused.
pub fn spawn(
    overlay: bool,
    focused: impl Fn() -> bool + Send + 'static,
    emit: impl Fn(Navigation) + Send + 'static,
) {
    run(overlay, false, focused, emit);
}

/// `spawn` for the native app's window: Select held half a second is `palette`.
pub fn spawn_holding_select(
    focused: impl Fn() -> bool + Send + 'static,
    emit: impl Fn(Navigation) + Send + 'static,
) {
    run(false, true, focused, emit);
}

fn run(
    overlay: bool,
    hold_select: bool,
    focused: impl Fn() -> bool + Send + 'static,
    emit: impl Fn(Navigation) + Send + 'static,
) {
    std::thread::spawn(move || {
        let mut navigator = Navigator::new(|| gilrs::Gilrs::new().ok().map(GilrsReader));
        navigator.hold_select = hold_select;
        let overlay_loan = Loan::new();
        loop {
            let seen = changes();
            let focused = !crate::bridge::receiver_running() && focused();
            let loan = if overlay {
                overlay_loan.report(overlay_loan.observe(), !focused);
                &overlay_loan
            } else {
                &LOAN
            };
            for navigation in navigator.step(loan, focused && !testing(), Instant::now()) {
                emit(navigation);
            }
            if focused && navigator.reader.as_ref().is_some_and(Reader::connected) {
                std::thread::sleep(Duration::from_millis(8));
            } else {
                wait_for_change(seen, IDLE);
            }
        }
    });
}
fn direction(value: f32, negative: &'static str, positive: &'static str) -> Option<&'static str> {
    if value < -0.65 {
        Some(negative)
    } else if value > 0.65 {
        Some(positive)
    } else {
        None
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_hosts_player_pads_never_navigate() {
        for name in [
            "MyGS Remote Gamepad",
            "MyGS Remote X-Box 360 pad",
            "MyGS Remote Xbox Controller",
            "MyGS Remote DualSense USB",
            "MyGS Remote DualSense Edge USB",
            "MyGS Remote DualShock 4 USB",
            "MyGS Remote Nintendo Switch Pro Controller",
        ] {
            assert!(host_made(name), "{name}");
        }
        assert!(!host_made("Microsoft Xbox Series S|X Controller"));
        assert!(!host_made(
            "Sony Interactive Entertainment DualSense Wireless Controller"
        ));
    }
    #[test]
    fn neutral_and_noise_do_not_move_focus() {
        for v in [-0.3, 0., 0.3] {
            assert_eq!(direction(v, "left", "right"), None)
        }
    }
    #[test]
    fn threshold_routes_both_directions() {
        assert_eq!(direction(-0.8, "left", "right"), Some("left"));
        assert_eq!(direction(0.8, "left", "right"), Some("right"));
    }
    #[test]
    fn face_and_shoulder_actions_match_launcher_contract() {
        for (button, action) in [
            (Button::South, "confirm"),
            (Button::East, "back"),
            (Button::North, "menu"),
            (Button::West, "filters"),
            (Button::Select, "notifications"),
            (Button::Start, "app-menu"),
            (Button::LeftTrigger, "previous-section"),
            (Button::RightTrigger, "next-section"),
            (Button::LeftTrigger2, "previous-settings"),
            (Button::RightTrigger2, "next-settings"),
        ] {
            assert_eq!(button_action(button), Some(action));
        }
    }
    #[test]
    fn family_uses_vendor_and_recognizable_names() {
        for name in [
            "DualSense Wireless Controller",
            "DUALSHOCK 4",
            "PlayStation Controller",
            "Sony Controller",
        ] {
            assert_eq!(controller_family(name, None), "playstation");
        }
        assert_eq!(
            controller_family("Wireless Controller", Some(0x054c)),
            "playstation"
        );
        assert_eq!(controller_family("Controller", Some(0x045e)), "xbox");
        assert_eq!(controller_family("Xbox Elite", None), "xbox");
        assert_eq!(controller_family("Microsoft X-Box 360 pad", None), "xbox");
        assert_eq!(controller_family("8BitDo Controller", None), "generic");
    }
    #[test]
    fn payload_is_an_object_with_action_and_family() {
        assert_eq!(
            serde_json::to_value(Navigation {
                action: "menu",
                family: "xbox"
            })
            .unwrap(),
            serde_json::json!({"action": "menu", "family": "xbox"})
        );
    }
    #[test]
    fn repeat_follows_active_device_and_ignores_unrelated_releases() {
        let now = Instant::now();
        let source = Source::Button(Button::DPadRight);
        let xbox = Navigation {
            action: "right",
            family: "xbox",
        };
        let playstation = Navigation {
            action: "right",
            family: "playstation",
        };
        let mut state = NavigationState::default();
        assert_eq!(state.press(1, source, xbox, true, now), Some(xbox));
        assert_eq!(state.repeat(now + Duration::from_millis(349)), None);
        assert_eq!(
            state.press(2, source, playstation, true, now),
            Some(playstation)
        );
        state.release(1, source, now);
        state.release(2, Source::Button(Button::South), now);
        state.release(2, Source::Axis(Axis::LeftStickY), now);
        assert_eq!(
            state.repeat(now + Duration::from_millis(350)),
            Some(playstation)
        );
        state.disconnect(1);
        assert_eq!(
            state.repeat(now + Duration::from_millis(460)),
            Some(playstation)
        );
        state.disconnect(2);
        assert_eq!(state.repeat(now + Duration::from_secs(1)), None);
    }
    #[test]
    fn focus_or_receiver_pause_requires_neutral_before_repeating() {
        let now = Instant::now();
        let source = Source::Axis(Axis::LeftStickX);
        let nav = Navigation {
            action: "right",
            family: "generic",
        };
        let mut state = NavigationState::default();
        state.press(1, source, nav, true, now);
        state.pause();
        assert_eq!(state.repeat(now + Duration::from_secs(1)), None);
        assert_eq!(state.press(1, source, nav, true, now), None);
        state.release(1, source, now);
        assert_eq!(state.press(1, source, nav, true, now), Some(nav));
        state.release(1, source, now);
        assert_eq!(state.repeat(now + Duration::from_secs(1)), None);
        assert_eq!(state.press(2, source, nav, false, now), None);
        assert_eq!(state.press(2, source, nav, true, now), None);
        state.disconnect(2);
        assert_eq!(state.press(2, source, nav, true, now), Some(nav));
    }
    #[test]
    fn pause_blocks_both_diagonal_axes_until_each_returns_to_neutral() {
        let now = Instant::now();
        let x = Source::Axis(Axis::LeftStickX);
        let y = Source::Axis(Axis::LeftStickY);
        let right = Navigation {
            action: "right",
            family: "xbox",
        };
        let up = Navigation {
            action: "up",
            family: "xbox",
        };
        let mut state = NavigationState::default();
        state.press(1, x, right, true, now);
        state.press(1, y, up, true, now);
        state.pause();
        assert_eq!(state.press(1, x, right, true, now), None);
        assert_eq!(state.press(1, y, up, true, now), None);
        assert_eq!(state.repeat(now + Duration::from_secs(1)), None);
        state.release(1, x, now);
        assert_eq!(state.press(1, x, right, true, now), Some(right));
        assert_eq!(state.press(1, y, up, true, now), None);
        state.release(1, y, now);
        assert_eq!(state.press(1, y, up, true, now), Some(up));
    }

    #[test]
    fn pause_blocks_stick_after_face_button_cancels_repeat() {
        let now = Instant::now();
        let stick = Source::Axis(Axis::LeftStickX);
        let right = Navigation {
            action: "right",
            family: "playstation",
        };
        let confirm = Navigation {
            action: "confirm",
            family: "playstation",
        };
        let mut state = NavigationState::default();
        state.press(1, stick, right, true, now);
        state.press(1, Source::Button(Button::South), confirm, true, now);
        assert_eq!(state.repeat(now + Duration::from_secs(1)), None);
        state.pause();
        assert_eq!(state.press(1, stick, right, true, now), None);
        state.release(1, stick, now);
        assert_eq!(state.press(1, stick, right, true, now), Some(right));
    }

    #[test]
    fn releasing_a_diagonal_axis_keeps_repeating_the_remaining_one() {
        let now = Instant::now();
        let x = Source::Axis(Axis::LeftStickX);
        let y = Source::Axis(Axis::LeftStickY);
        let right = Navigation {
            action: "right",
            family: "xbox",
        };
        let up = Navigation {
            action: "up",
            family: "xbox",
        };
        let mut state = NavigationState::default();
        assert_eq!(state.press(1, x, right, true, now), Some(right));
        assert_eq!(state.press(1, y, up, true, now), Some(up));
        state.release(1, y, now);
        assert_eq!(state.repeat(now + Duration::from_millis(109)), None);
        assert_eq!(state.repeat(now + Duration::from_millis(110)), Some(right));
        // A paused (blocked) source never becomes the fallback.
        state.pause();
        state.press(1, y, up, true, now);
        state.release(1, y, now);
        assert_eq!(state.repeat(now + Duration::from_secs(1)), None);
        state.release(1, x, now);
        assert_eq!(state.repeat(now + Duration::from_secs(2)), None);
    }

    /// A fake gilrs: events queued by the test, opens and reads counted.
    #[derive(Clone, Default)]
    struct Pads {
        queue: std::sync::Arc<std::sync::Mutex<Vec<(usize, PadEvent)>>>,
        opens: std::sync::Arc<AtomicUsize>,
        reads: std::sync::Arc<AtomicUsize>,
    }
    struct FakeReader(Pads);
    impl Reader for FakeReader {
        fn next(&mut self) -> Option<(usize, PadEvent, &'static str)> {
            self.0.reads.fetch_add(1, SeqCst);
            let mut queue = self.0.queue.lock().unwrap();
            (!queue.is_empty()).then(|| {
                let (device, event) = queue.remove(0);
                (device, event, "xbox")
            })
        }
        fn connected(&self) -> bool {
            true
        }
    }
    impl Pads {
        fn push(&self, events: &[PadEvent]) {
            self.queue
                .lock()
                .unwrap()
                .extend(events.iter().map(|e| (1, *e)));
        }
        fn navigator(&self) -> Navigator<FakeReader> {
            let pads = self.clone();
            Navigator::new(move || {
                pads.opens.fetch_add(1, SeqCst);
                Some(FakeReader(pads.clone()))
            })
        }
    }
    fn actions(out: Vec<Navigation>) -> Vec<&'static str> {
        out.into_iter().map(|n| n.action).collect()
    }

    #[test]
    fn a_cold_start_while_joined_reads_nothing_until_the_daemon_reports_idle() {
        let loan = Loan::new();
        let pads = Pads::default();
        let mut nav = pads.navigator();
        pads.push(&[PadEvent::Pressed(Button::South)]);
        let now = Instant::now();
        for i in 0..10 {
            assert!(
                nav.tick(&loan, true, now + Duration::from_millis(i * 8))
                    .is_empty()
            );
        }
        assert_eq!(pads.opens.load(SeqCst) + pads.reads.load(SeqCst), 0);
        // The daemon still holds a join: still lent.
        loan.report(loan.observe(), true);
        assert!(nav.tick(&loan, true, now).is_empty());
        assert_eq!(pads.opens.load(SeqCst), 0);
        // Idle: a reader opens; the press made while lent was never read by it.
        pads.queue.lock().unwrap().clear();
        loan.report(loan.observe(), false);
        assert!(nav.tick(&loan, true, now).is_empty());
        assert_eq!(pads.opens.load(SeqCst), 1);
        pads.push(&[PadEvent::Pressed(Button::South)]);
        assert_eq!(actions(nav.tick(&loan, true, now)), ["confirm"]);
    }

    #[test]
    fn a_press_queued_while_unfocused_never_acts_when_focus_returns() {
        let loan = Loan::new();
        loan.report(loan.observe(), false);
        let pads = Pads::default();
        let mut nav = pads.navigator();
        let now = Instant::now();
        assert!(nav.step(&loan, true, now).is_empty());
        assert!(nav.step(&loan, false, now).is_empty());
        pads.push(&[
            PadEvent::Pressed(Button::South),
            PadEvent::Released(Button::South),
            PadEvent::Pressed(Button::DPadRight),
        ]);
        assert!(nav.step(&loan, true, now).is_empty());
        assert!(
            nav.step(&loan, true, now + Duration::from_secs(1))
                .is_empty(),
            "a direction held since then does not repeat"
        );
        pads.push(&[PadEvent::Pressed(Button::South)]);
        assert_eq!(actions(nav.step(&loan, true, now)), ["confirm"]);
    }

    #[test]
    fn a_change_ends_the_idle_wait_even_when_it_came_first() {
        let long = Duration::from_secs(20);
        let start = Instant::now();
        let seen = changes();
        wake();
        wait_for_change(seen, long);
        let seen = changes();
        let waiter = std::thread::spawn(move || wait_for_change(seen, long));
        wake();
        waiter.join().unwrap();
        // The loan wakes the thread itself, both ways.
        let loan = Loan::new();
        let seen = changes();
        loan.report(loan.observe(), false);
        wait_for_change(seen, long);
        let seen = changes();
        drop(loan.begin_join());
        wait_for_change(seen, long);
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_held_stick_after_handback_waits_for_neutral_and_never_repeats() {
        let loan = Loan::new();
        loan.report(loan.observe(), false);
        let pads = Pads::default();
        let mut nav = pads.navigator();
        let now = Instant::now();
        // gilrs reports the held stick's value as the reader opens.
        pads.push(&[PadEvent::Axis(Axis::LeftStickX, 0.9)]);
        assert!(nav.tick(&loan, true, now).is_empty());
        assert!(
            nav.tick(&loan, true, now + Duration::from_secs(1))
                .is_empty()
        );
        pads.push(&[PadEvent::Axis(Axis::LeftStickY, -0.9)]);
        assert!(
            nav.tick(&loan, true, now).is_empty(),
            "every stick is blocked"
        );
        pads.push(&[
            PadEvent::Axis(Axis::LeftStickX, 0.1),
            PadEvent::Axis(Axis::LeftStickX, 0.9),
        ]);
        assert_eq!(actions(nav.tick(&loan, true, now)), ["right"]);
        // Buttons were never blocked: a reopen only reports their release.
        pads.push(&[
            PadEvent::Released(Button::South),
            PadEvent::Pressed(Button::East),
        ]);
        assert_eq!(actions(nav.tick(&loan, true, now)), ["back"]);
    }

    #[test]
    fn joining_drops_the_reader_and_clears_held_repeats() {
        let loan = Loan::new();
        loan.report(loan.observe(), false);
        let pads = Pads::default();
        let mut nav = pads.navigator();
        let now = Instant::now();
        nav.tick(&loan, true, now);
        pads.push(&[PadEvent::Pressed(Button::DPadRight)]);
        assert_eq!(actions(nav.tick(&loan, true, now)), ["right"]);
        {
            let _join = loan.begin_join();
            assert!(
                !loan.lent.load(SeqCst),
                "not acknowledged before navigation drops it"
            );
            assert!(
                nav.tick(&loan, true, now + Duration::from_millis(400))
                    .is_empty()
            );
            assert!(loan.lent.load(SeqCst));
            let reads = pads.reads.load(SeqCst);
            pads.push(&[PadEvent::Pressed(Button::South)]);
            for i in 0..50 {
                assert!(
                    nav.tick(&loan, true, now + Duration::from_millis(500 + i * 8))
                        .is_empty()
                );
            }
            assert_eq!(pads.reads.load(SeqCst), reads, "zero reads while lent");
            // An idle report from before the join request cannot hand input back.
            loan.report(loan.observe(), false);
            assert!(loan.wanted());
        }
        // A status read before the join ended is stale too.
        let seen = loan.observe() - 1;
        loan.report(seen, false);
        assert!(loan.wanted());
        // Leave: the daemon reports idle; a new reader opens and the held D-pad stays quiet.
        pads.queue.lock().unwrap().clear();
        loan.report(loan.observe(), false);
        assert!(
            nav.tick(&loan, true, now + Duration::from_secs(2))
                .is_empty()
        );
        assert!(
            nav.tick(&loan, true, now + Duration::from_secs(3))
                .is_empty()
        );
        assert_eq!(pads.opens.load(SeqCst), 2);
    }

    #[test]
    fn a_held_select_opens_the_palette_and_a_short_one_still_opens_notifications() {
        let loan = Loan::new();
        loan.report(loan.observe(), false);
        let pads = Pads::default();
        let mut nav = pads.navigator();
        nav.hold_select = true;
        let now = Instant::now();
        let at = |ms| now + Duration::from_millis(ms);
        // A short press acts on release, as Notifications.
        pads.push(&[PadEvent::Pressed(Button::Select)]);
        assert!(nav.tick(&loan, true, at(0)).is_empty());
        assert!(nav.tick(&loan, true, at(200)).is_empty());
        pads.push(&[PadEvent::Released(Button::Select)]);
        assert_eq!(actions(nav.tick(&loan, true, at(300))), ["notifications"]);
        // Held half a second: the palette, once; the release adds nothing.
        pads.push(&[PadEvent::Pressed(Button::Select)]);
        assert!(nav.tick(&loan, true, at(1000)).is_empty());
        assert!(nav.tick(&loan, true, at(1400)).is_empty());
        assert_eq!(actions(nav.tick(&loan, true, at(1500))), ["palette"]);
        assert!(nav.tick(&loan, true, at(2500)).is_empty());
        pads.push(&[PadEvent::Released(Button::Select)]);
        assert!(nav.tick(&loan, true, at(2600)).is_empty());
        // Losing focus while held forgets the press.
        pads.push(&[PadEvent::Pressed(Button::Select)]);
        assert!(nav.tick(&loan, true, at(3000)).is_empty());
        assert!(nav.tick(&loan, false, at(3600)).is_empty());
        pads.push(&[PadEvent::Released(Button::Select)]);
        assert!(nav.tick(&loan, true, at(3700)).is_empty());
        // Without the hold (the Tauri app) Select opens Notifications on the press.
        nav.hold_select = false;
        pads.push(&[PadEvent::Pressed(Button::Select)]);
        assert_eq!(actions(nav.tick(&loan, true, at(4000))), ["notifications"]);
    }
}
