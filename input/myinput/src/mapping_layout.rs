//! Stateful parts of a controller layout. A mapper belongs to one physical attachment.
use super::*;
use std::collections::BTreeSet;

const MAX_STEP: Duration = Duration::from_millis(50);
/// A control whose bindings all wait (long press, double press, chord) sends itself for this
/// long when tapped without firing any of them.
const TAP_PULSE: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    fn value(self, [x, y]: [f32; 2]) -> f32 {
        match self {
            Self::Left => -x,
            Self::Right => x,
            Self::Up => -y,
            Self::Down => y,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Source {
    Button {
        bit: u8,
    },
    Stick {
        side: StickSide,
        direction: Direction,
    },
    Dpad {
        direction: Direction,
    },
    Trigger {
        index: u8,
    },
}

impl Source {
    fn valid(self) -> bool {
        match self {
            Self::Button { bit } => bit < BUTTON_BITS,
            Self::Trigger { index } => index < 2,
            _ => true,
        }
    }

    /// `thresholds`: each trigger's profile threshold; a trigger without one acts at half travel.
    fn held(self, state: &ControllerState, thresholds: [f32; 2]) -> bool {
        match self {
            Self::Button { bit } => state.buttons & (1 << bit) != 0,
            Self::Stick { side, direction } => direction.value(stick(state, side)) >= 0.5,
            Self::Dpad { direction } => direction.value(state.dpad.map(f32::from)) > 0.,
            Self::Trigger { index } => {
                let (value, threshold) = (
                    state.triggers[usize::from(index)],
                    thresholds[usize::from(index)],
                );
                if threshold > 0. {
                    value > threshold
                } else {
                    value >= 0.5
                }
            }
        }
    }

    /// Any travel of a trigger counts, so a withheld trigger leaks no analog below its threshold.
    fn touched(self, state: &ControllerState, thresholds: [f32; 2]) -> bool {
        let travel = match self {
            Self::Button {
                bit: index @ (11 | 12),
            }
            | Self::Trigger { index } => state.triggers[usize::from(index % 11)] > 0.,
            _ => false,
        };
        travel || self.held(state, thresholds)
    }

    /// The button bit this control sets, for chords.
    fn bit(self) -> Option<u8> {
        match self {
            Self::Button { bit } => Some(bit),
            Self::Trigger { index } => Some(11 + index),
            _ => None,
        }
    }

    /// A stick direction never passes through: its bindings replace it as before.
    // shortcut: Button 11/12 and the same trigger count as different controls here.
    fn passes_through(self, set: &BindingSet) -> bool {
        if matches!(self, Self::Stick { .. }) {
            return false;
        }
        let mut bound = false;
        for b in set.bindings.iter().filter(|b| b.source == self) {
            if b.activator == Activator::Press {
                return false;
            }
            bound = true;
        }
        bound
    }

    /// Holds this control fully down in `physical`; a trigger also gets its digital bit.
    fn press(self, physical: &mut ControllerState) {
        match self {
            Self::Button {
                bit: index @ (11 | 12),
            }
            | Self::Trigger { index } => {
                let index = index % 11;
                physical.triggers[usize::from(index)] = 1.;
                physical.buttons |= 1 << (11 + index);
            }
            Self::Button { bit } => physical.buttons |= 1 << bit,
            Self::Dpad { direction } => {
                let (axis, value) = match direction {
                    Direction::Left => (0, -1),
                    Direction::Right => (0, 1),
                    Direction::Up => (1, -1),
                    Direction::Down => (1, 1),
                };
                // A direction held now on the same axis wins over a replayed tap.
                if physical.dpad[axis] == 0 {
                    physical.dpad[axis] = value;
                }
            }
            Self::Stick { .. } => {}
        }
    }

    /// Takes this physical control out of `physical` before the profile maps it, so a bound
    /// control does its binding instead of itself while remaps and other producers of the
    /// same output still reach the controller. A trigger's digital bit is that trigger.
    fn mask(
        self,
        input: &ControllerState,
        physical: &mut ControllerState,
        clear: &mut [[bool; 2]; 2],
    ) {
        let axis = |direction| match direction {
            Direction::Left | Direction::Right => 0,
            Direction::Up | Direction::Down => 1,
        };
        match self {
            Self::Button {
                bit: index @ (11 | 12),
            }
            | Self::Trigger { index } => {
                let index = index % 11;
                physical.triggers[usize::from(index)] = 0.;
                physical.buttons &= !(1 << (11 + index));
            }
            Self::Button { bit } => physical.buttons &= !(1 << bit),
            Self::Dpad { direction } => {
                if direction.value(input.dpad.map(f32::from)) > 0. {
                    physical.dpad[axis(direction)] = 0;
                }
            }
            Self::Stick { side, direction } => {
                if direction.value(stick(input, side)) > 0. {
                    clear[side as usize][axis(direction)] = true;
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Activator {
    #[default]
    Press,
    LongPress {
        ms: u16,
    },
    DoublePress {
        ms: u16,
    },
    Chord {
        buttons: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Button {
        bit: u8,
    },
    Key {
        code: u16,
    },
    MouseButton {
        button: u8,
    },
    /// Signed notches per second on the horizontal and vertical axes.
    Wheel {
        rate: [f32; 2],
    },
    /// A digital Steam Input game action, by its id in the game's action table.
    GameAction {
        id: u16,
    },
}

impl Action {
    fn valid(self) -> bool {
        match self {
            Self::Button { bit } => bit < BUTTON_BITS,
            Self::Key { code } => (1..=255).contains(&code),
            Self::MouseButton { button } => button < 5,
            Self::Wheel { rate } => rate.into_iter().all(|v| v.abs() <= 120.),
            Self::GameAction { id } => id != 0,
        }
    }

    fn apply(self, output: &mut Mapped, wheel: &mut [f32; 2], dt: f32) {
        match self {
            Self::Button { bit } => {
                output.controller.buttons |= 1 << bit;
                // Virtual pads encode trigger travel from the analog value.
                if let 11 | 12 = bit {
                    output.controller.triggers[usize::from(bit - 11)] = 1.;
                }
            }
            Self::Key { code } => {
                output.keys.insert(code);
            }
            Self::MouseButton { button } => output.mouse_buttons |= 1 << button,
            Self::Wheel { rate } => add(wheel, rate.map(|v| v * dt)),
            Self::GameAction { id } => {
                output
                    .game_actions
                    .insert(id, crate::steam_actions::ActionValue::Digital(true));
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub source: Source,
    #[serde(default)]
    pub activator: Activator,
    pub action: Action,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StickPointer {
    // shortcut: flick stick needs a separate camera calibration and turn transition.
    pub side: StickSide,
    /// Pointer units per second at full deflection.
    pub speed: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BindingSet {
    pub bindings: Vec<Binding>,
    pub pointer: Option<StickPointer>,
}

impl BindingSet {
    fn validate(&self) -> Result<()> {
        ensure!(self.bindings.len() <= 32, "too many bindings");
        for b in &self.bindings {
            ensure!(b.source.valid() && b.action.valid(), "invalid binding");
            match b.activator {
                Activator::LongPress { ms } | Activator::DoublePress { ms } => {
                    ensure!((50..=2000).contains(&ms), "invalid activator interval");
                }
                Activator::Chord { buttons } => {
                    ensure!(buttons != 0 && buttons & !BUTTONS == 0, "invalid chord");
                }
                Activator::Press => {}
            }
        }
        if let Some(pointer) = self.pointer {
            ensure!(
                (0. ..=6000.).contains(&pointer.speed),
                "invalid pointer speed"
            );
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    pub hold_button: u8,
    pub bindings: BindingSet,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum GyroEnable {
    #[default]
    Always,
    Button {
        bit: u8,
    },
    RightStickTouch,
}

impl GyroEnable {
    fn active(self, input: &ControllerState) -> bool {
        match self {
            Self::Always => true,
            Self::Button { bit } => input.buttons & (1 << bit) != 0,
            Self::RightStickTouch => input.right_stick_touched,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum TrackpadMode {
    Off,
    Mouse { span: f32, inertia_ms: u16 },
    Stick { side: StickSide },
    Scroll { span: f32 },
    Regions { regions: Vec<TrackpadRegion> },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrackpadRegion {
    pub rect: [f32; 4],
    pub action: Action,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Layout {
    pub base: BindingSet,
    pub layers: Vec<Layer>,
    pub mute_controller: bool,
    /// Pointer units for one degree of in-game camera rotation at the game's sensitivity.
    pub mouse_units_per_degree: Option<f32>,
    pub gyro_enable: GyroEnable,
    /// Left then right. Null keeps the default for that surface.
    pub trackpads: [Option<TrackpadMode>; 2],
    /// Analog Steam Input game actions.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub game_analog: Vec<crate::steam_actions::AnalogBinding>,
}

impl Layout {
    pub(super) fn validate(&self) -> Result<()> {
        self.base.validate()?;
        crate::steam_actions::AnalogBinding::validate(&self.game_analog)?;
        ensure!(self.layers.len() <= 4, "too many layers");
        let mut buttons = BTreeSet::new();
        for layer in &self.layers {
            ensure!(
                layer.hold_button < BUTTON_BITS && buttons.insert(layer.hold_button),
                "invalid layer button"
            );
            layer.bindings.validate()?;
        }
        if let GyroEnable::Button { bit } = self.gyro_enable {
            ensure!(bit < BUTTON_BITS, "invalid gyro enable button");
        }
        if let Some(scale) = self.mouse_units_per_degree {
            ensure!((0.01..=1000.).contains(&scale), "invalid camera scale");
        }
        for mode in self.trackpads.iter().flatten() {
            match mode {
                TrackpadMode::Mouse { span, inertia_ms } => {
                    ensure!(
                        (1. ..=6000.).contains(span) && *inertia_ms <= 500,
                        "invalid trackpad mouse settings"
                    );
                }
                TrackpadMode::Scroll { span } => {
                    ensure!((1. ..=120.).contains(span), "invalid trackpad scroll span");
                }
                TrackpadMode::Regions { regions } => {
                    ensure!(regions.len() <= 16, "too many trackpad regions");
                    for r in regions {
                        ensure!(
                            valid_rect(r.rect) && r.action.valid(),
                            "invalid trackpad region"
                        );
                    }
                }
                TrackpadMode::Off | TrackpadMode::Stick { .. } => {}
            }
        }
        Ok(())
    }
}

impl Profile {
    /// Keep controller mappings usable when the game has no isolated desktop sink.
    pub fn disable_desktop_output(&mut self) {
        let layout = &mut self.layout;
        layout.mute_controller = false;
        layout.mouse_units_per_degree = None;
        layout.gyro_enable = GyroEnable::Always;
        if matches!(self.gyro, GyroMode::Mouse { .. }) {
            self.gyro = GyroMode::Motion;
        }
        for set in std::iter::once(&mut layout.base)
            .chain(layout.layers.iter_mut().map(|layer| &mut layer.bindings))
        {
            set.pointer = None;
            set.bindings.retain(|binding| {
                matches!(
                    binding.action,
                    Action::Button { .. } | Action::GameAction { .. }
                )
            });
        }
        for mode in &mut layout.trackpads {
            match mode {
                None | Some(TrackpadMode::Off | TrackpadMode::Stick { .. }) => {}
                Some(TrackpadMode::Regions { regions }) => {
                    regions.retain(|region| matches!(region.action, Action::Button { .. }));
                }
                Some(TrackpadMode::Mouse { .. } | TrackpadMode::Scroll { .. }) => {
                    *mode = Some(TrackpadMode::Off);
                }
            }
        }
    }

    pub fn keyboard_and_mouse() -> Self {
        use Direction::*;
        let directions = [Up, Left, Down, Right];
        let wasd = directions
            .into_iter()
            .zip([17, 30, 31, 32])
            .map(|(direction, code)| {
                (
                    Source::Stick {
                        side: StickSide::Left,
                        direction,
                    },
                    Action::Key { code },
                )
            });
        let buttons = [
            (0, 57),
            (1, 29),
            (2, 18),
            (3, 19),
            (4, 16),
            (5, 33),
            (6, 15),
            (7, 1),
            (9, 42),
        ]
        .into_iter()
        .map(|(bit, code)| (Source::Button { bit }, Action::Key { code }));
        let clicks = [(0, 1), (1, 0)]
            .into_iter()
            .map(|(index, button)| (Source::Trigger { index }, Action::MouseButton { button }));
        Self {
            layout: Layout {
                base: BindingSet {
                    bindings: wasd
                        .chain(buttons)
                        .chain(clicks)
                        .map(|(source, action)| Binding {
                            source,
                            action,
                            activator: Activator::Press,
                        })
                        .collect(),
                    pointer: Some(StickPointer {
                        side: StickSide::Right,
                        speed: 1500.,
                    }),
                },
                mute_controller: true,
                ..Layout::default()
            },
            // Mouse look starts with a dead zone against drift and a precise curve.
            right_stick: StickProfile {
                dead_zone: 0.15,
                curve: Curve::Power { exponent: 2. },
                ..StickProfile::default()
            },
            ..Profile::default()
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Press {
    down_at: Option<Instant>,
    first_up: Option<Instant>,
    double: bool,
    long: bool,
}

impl Press {
    fn active(
        &mut self,
        binding: Binding,
        input: &ControllerState,
        thresholds: [f32; 2],
        now: Instant,
    ) -> bool {
        let down = binding.source.held(input, thresholds);
        let start = self.down_at;
        let was_down = start.is_some();
        if down {
            self.down_at.get_or_insert(now);
        } else {
            self.down_at = None;
        }
        let interval = |ms| Duration::from_millis(u64::from(ms));
        match binding.activator {
            Activator::Press => down,
            Activator::Chord { buttons } => down && input.buttons & buttons == buttons,
            Activator::LongPress { ms } => {
                let reached = |at| now.saturating_duration_since(at) >= interval(ms);
                // A release seen after the deadline, before any tick, still fires once.
                let on = if down {
                    self.down_at.is_some_and(reached)
                } else {
                    !self.long && start.is_some_and(reached)
                };
                self.long = down && on;
                on
            }
            Activator::DoublePress { ms } => {
                if down && !was_down {
                    self.double = self
                        .first_up
                        .take()
                        .is_some_and(|at| now.saturating_duration_since(at) <= interval(ms));
                } else if !down && was_down && !std::mem::take(&mut self.double) {
                    self.first_up = Some(now);
                }
                self.double
            }
        }
    }
}

/// A control whose bindings all wait. Long and double press withhold it while held and send
/// a tap when the press ends with nothing fired; a chord lets it through until the chord is
/// complete, then withholds it until release.
#[derive(Clone, Copy)]
struct Tap {
    source: Source,
    held: bool,
    fired: bool,
    hold: bool,
    released_at: Option<Instant>,
    pulse_until: Option<Instant>,
    /// A tap that came while one was still pulsing starts after a release gap.
    next_pulse: Option<Instant>,
    withhold: bool,
}

impl Tap {
    /// `carried`: down across a set switch, so it counts as fired: no tap on release.
    fn new(source: Source, carried: bool) -> Self {
        Self {
            source,
            held: carried,
            fired: carried,
            hold: false,
            released_at: None,
            pulse_until: None,
            next_pulse: None,
            withhold: false,
        }
    }

    fn tap(&mut self, now: Instant) {
        match self.pulse_until {
            Some(end) => {
                self.next_pulse.get_or_insert(end + TAP_PULSE);
            }
            None => self.pulse_until = Some(now + TAP_PULSE),
        }
    }

    /// A chord took this control: it sends nothing until released.
    fn consume(&mut self) {
        self.fired = true;
        self.hold = true;
        self.released_at = None;
        self.pulse_until = None;
        self.next_pulse = None;
        self.withhold = true;
    }

    /// `window`: the longest double press interval, if any binding is a double press.
    /// `touched`: any travel at all, so a hold lasts until the control is fully let go.
    fn step(
        &mut self,
        held: bool,
        touched: bool,
        fired: bool,
        timed: bool,
        window: Option<Duration>,
        now: Instant,
    ) {
        let was = std::mem::replace(&mut self.held, held);
        if let Some(at) = self.released_at
            && window.is_none_or(|w| now.saturating_duration_since(at) > w)
        {
            self.released_at = None;
            self.tap(now);
        }
        if held && !was && self.released_at.is_none() {
            self.fired = false;
        }
        if fired {
            self.fired = true;
            self.hold = true;
            self.released_at = None;
        }
        if !held && was && timed && !self.fired {
            if window.is_some() {
                self.released_at = Some(now);
            } else {
                self.tap(now);
            }
        }
        if !touched {
            self.hold = false;
        }
        if self.pulse_until.is_some_and(|end| now >= end) {
            self.pulse_until = None;
        }
        if self.pulse_until.is_none()
            && let Some(start) = self.next_pulse
            && now >= start
        {
            self.next_pulse = None;
            self.pulse_until = Some(now + TAP_PULSE);
        }
        // A waiting control is always withheld: its sub-threshold trigger travel too.
        self.withhold = timed || self.hold;
    }
}

#[derive(Default)]
struct Gyro {
    bias: Option<[f32; 3]>,
    last_sample: Option<Instant>,
    quiet: Option<QuietWindow>,
}

struct QuietWindow {
    start: Instant,
    sample: [f32; 3],
    accel: Option<[f32; 3]>,
    mean: [f32; 3],
    count: u32,
}

fn norm_squared(vector: [f32; 3]) -> f32 {
    vector.into_iter().map(|v| v * v).sum()
}

fn distance_squared(a: [f32; 3], b: [f32; 3]) -> f32 {
    norm_squared(std::array::from_fn(|i| a[i] - b[i]))
}

impl Gyro {
    fn calibrate(&mut self, sample: [f32; 3], accel: Option<[f32; 3]>, now: Instant, aiming: bool) {
        let previous = self.last_sample.replace(now);
        // A steady turn can look like rest to an IMU. Once calibrated, hold the
        // bias fixed during aim. A gated mode can recalibrate while aim is off.
        if (aiming && self.bias.is_some())
            || norm_squared(sample) > 0.15f32.powi(2)
            || accel
                .is_some_and(|a| !(9.31f32.powi(2)..=10.31f32.powi(2)).contains(&norm_squared(a)))
        {
            self.quiet = None;
            return;
        }
        let continuous =
            previous.is_some_and(|at| now.saturating_duration_since(at) <= 2 * MAX_STEP);
        if let Some(quiet) = &mut self.quiet
            && continuous
            && distance_squared(quiet.sample, sample) < 0.025f32.powi(2)
            && match (quiet.accel, accel) {
                (Some(a), Some(b)) => distance_squared(a, b) < 0.3f32.powi(2),
                (None, None) => true,
                _ => false,
            }
        {
            quiet.count += 1;
            for (mean, value) in quiet.mean.iter_mut().zip(sample) {
                *mean += (value - *mean) / quiet.count as f32;
            }
            if now.saturating_duration_since(quiet.start) >= Duration::from_millis(500) {
                self.bias = Some(quiet.mean);
                self.quiet = None;
            }
        } else {
            self.quiet = Some(QuietWindow {
                start: now,
                sample,
                accel,
                mean: sample,
                count: 1,
            });
        }
    }

    fn rate(&self, sample: [f32; 3]) -> [f32; 2] {
        let bias = self.bias.unwrap_or_default();
        [sample[1] - bias[1], sample[0] - bias[0]]
    }
}

#[derive(Default)]
struct Trackpad {
    contact: Option<[f32; 2]>,
    sampled_at: Option<Instant>,
    velocity: [f32; 2],
    moved_at: Option<Instant>,
    released_at: Option<Instant>,
}

struct Frame<'a> {
    now: Instant,
    dt: f32,
    fresh: bool,
    output: &'a mut Mapped,
    motion: [f32; 2],
    wheel: [f32; 2],
}

impl Trackpad {
    fn apply(&mut self, mode: &TrackpadMode, contact: Option<[f32; 2]>, frame: &mut Frame<'_>) {
        let mut sample_dt = 0.;
        let delta = if frame.fresh {
            sample_dt = self.sampled_at.replace(frame.now).map_or(0., |at| {
                frame.now.saturating_duration_since(at).as_secs_f32()
            });
            let previous = std::mem::replace(&mut self.contact, contact);
            if let Some((a, b)) = previous.zip(contact) {
                [b[0] - a[0], b[1] - a[1]]
            } else {
                if contact.is_some() {
                    *self = Self {
                        contact,
                        sampled_at: Some(frame.now),
                        ..Self::default()
                    };
                } else if previous.is_some() {
                    self.released_at = Some(frame.now);
                }
                [0.; 2]
            }
        } else {
            [0.; 2]
        };
        match mode {
            TrackpadMode::Off => {}
            TrackpadMode::Mouse { span, inertia_ms } => {
                add(&mut frame.motion, delta.map(|v| v * span));
                if delta != [0.; 2] {
                    if sample_dt > 0. {
                        self.velocity = delta.map(|v| (v * span / sample_dt).clamp(-6000., 6000.));
                    }
                    self.moved_at = Some(frame.now);
                }
                if let Some((released, moved)) = self.released_at.zip(self.moved_at)
                    && released.saturating_duration_since(moved) <= Duration::from_millis(65)
                    && *inertia_ms != 0
                {
                    let span = f32::from(*inertia_ms) / 1000.;
                    let elapsed = frame.now.saturating_duration_since(released).as_secs_f32();
                    if elapsed >= span {
                        return;
                    }
                    let end = elapsed;
                    let start = (elapsed - frame.dt).clamp(0., span);
                    let integral = (end - start) * (1. - (end + start) / (2. * span));
                    add(&mut frame.motion, self.velocity.map(|v| v * integral));
                }
            }
            // Only a touched surface overrides its stick; the right surface wins a tie.
            TrackpadMode::Stick { side } => {
                if let Some(xy) = contact {
                    *stick_mut(&mut frame.output.controller, *side) = xy.map(|v| v * 2. - 1.);
                }
            }
            TrackpadMode::Scroll { span } => {
                add(&mut frame.wheel, [delta[0] * span, -delta[1] * span]);
            }
            TrackpadMode::Regions { regions } => {
                if let Some([x, y]) = contact {
                    for r in regions {
                        let [x0, y0, x1, y1] = r.rect;
                        if (x0..=x1).contains(&x) && (y0..=y1).contains(&y) {
                            r.action.apply(frame.output, &mut frame.wheel, frame.dt);
                        }
                    }
                }
            }
        }
    }
}

fn add(total: &mut [f32; 2], delta: [f32; 2]) {
    for (a, b) in total.iter_mut().zip(delta) {
        *a += b;
    }
}

fn stick_mut(c: &mut ControllerState, side: StickSide) -> &mut [f32; 2] {
    match side {
        StickSide::Left => &mut c.left_stick,
        StickSide::Right => &mut c.right_stick,
    }
}

fn stick(c: &ControllerState, side: StickSide) -> [f32; 2] {
    match side {
        StickSide::Left => c.left_stick,
        StickSide::Right => c.right_stick,
    }
}

fn whole(carry: &mut [f32; 2], movement: [f32; 2]) -> [i32; 2] {
    std::array::from_fn(|i| {
        let total = carry[i] + movement[i];
        carry[i] = total.fract();
        (total as i32).clamp(-32767, 32767)
    })
}

/// The caller feeds fresh physical snapshots and can advance held controls between them.
#[derive(Default)]
pub struct Mapper {
    last: Option<Instant>,
    carry: [[f32; 2]; 2],
    presses: Vec<Press>,
    taps: Vec<Tap>,
    /// Chord buttons withheld from the game until they are released.
    chord_hold: u32,
    /// The set just switched: controls already down count as carried holds.
    switched: bool,
    layer: Option<usize>,
    gyro: Gyro,
    trackpads: [Trackpad; 2],
}

impl Mapper {
    pub fn apply(
        &mut self,
        profile: &Profile,
        input: &ControllerState,
        now: Instant,
        fresh: bool,
    ) -> Mapped {
        let dt = self
            .last
            .replace(now)
            .map_or(Duration::ZERO, |at| now.saturating_duration_since(at))
            .min(MAX_STEP)
            .as_secs_f32();
        let layout = &profile.layout;
        let layer = layout
            .layers
            .iter()
            .position(|l| input.buttons & (1 << l.hold_button) != 0);
        if self.layer != layer {
            self.presses.clear();
            self.taps.clear();
            self.chord_hold = 0;
            self.switched = true;
            self.layer = layer;
        }
        let set = layer.map_or(&layout.base, |i| &layout.layers[i].bindings);
        let thresholds = profile.triggers.map(|t| t.threshold);
        self.presses.resize(set.bindings.len(), Press::default());
        let mut active = 0u32;
        for (i, (b, press)) in set.bindings.iter().zip(&mut self.presses).enumerate() {
            if press.active(*b, input, thresholds, now) {
                active |= 1 << i;
            }
        }
        if set.bindings.iter().any(|b| b.activator != Activator::Press) {
            self.update_taps(set, input, thresholds, active, now);
        } else {
            self.taps.clear();
            self.chord_hold = 0;
        }
        self.switched = false;
        // Bound controls and the pointer's stick leave the physical state before mapping, so
        // remaps, touch regions and gyro to stick still reach the controller.
        let mut output =
            if layout.mute_controller || (set.bindings.is_empty() && set.pointer.is_none()) {
                profile.apply(input)
            } else {
                let mut physical = input.clone();
                let mut clear = [[false; 2]; 2];
                for b in &set.bindings {
                    if !self.taps.iter().any(|t| t.source == b.source) {
                        b.source.mask(input, &mut physical, &mut clear);
                    }
                }
                let mut held = self.chord_hold;
                while held != 0 {
                    let bit = held.trailing_zeros() as u8;
                    held &= held - 1;
                    Source::Button { bit }.mask(input, &mut physical, &mut clear);
                }
                for tap in &self.taps {
                    if tap.pulse_until.is_some() {
                        tap.source.press(&mut physical);
                    } else if tap.withhold {
                        tap.source.mask(input, &mut physical, &mut clear);
                    }
                }
                if let Some(pointer) = set.pointer {
                    *stick_mut(&mut physical, pointer.side) = [0.; 2];
                }
                profile.apply_clearing(&physical, clear)
            };
        if layout.mute_controller {
            output.controller = ControllerState::default();
        }
        let mut frame = Frame {
            now,
            dt,
            fresh,
            output: &mut output,
            motion: [0.; 2],
            wheel: [0.; 2],
        };
        for (i, b) in set.bindings.iter().enumerate() {
            if active >> i & 1 != 0 {
                b.action.apply(frame.output, &mut frame.wheel, dt);
            }
        }
        if let Some(pointer) = set.pointer {
            // The pointer follows the physical stick's dead zone, curve and inversion only.
            let shaped = match pointer.side {
                StickSide::Left => profile.left_stick.apply(input.left_stick),
                StickSide::Right => profile.right_stick.apply(input.right_stick),
            };
            add(&mut frame.motion, shaped.map(|v| v * pointer.speed * dt));
        }
        if let (GyroMode::Mouse { gain }, Some(sample)) = (profile.gyro, input.gyro) {
            let aiming = layout.gyro_enable.active(input);
            if fresh {
                self.gyro.calibrate(sample, input.acceleration, now, aiming);
            }
            if aiming {
                let rate = self.gyro.rate(sample);
                let scale = layout.mouse_units_per_degree.unwrap_or(1.);
                add(
                    &mut frame.motion,
                    rate.map(|v| v.to_degrees() * gain * scale * dt),
                );
            }
        }
        const DEFAULT_RIGHT: TrackpadMode = TrackpadMode::Mouse {
            span: 1200.,
            inertia_ms: 0,
        };
        for (i, trackpad) in self.trackpads.iter_mut().enumerate() {
            let Some(mode) = layout.trackpads[i]
                .as_ref()
                .or((i == 1).then_some(&DEFAULT_RIGHT))
            else {
                continue;
            };
            let contact = input
                .trackpads
                .iter()
                .find(|p| usize::from(p.id) == i)
                .map(|p| [p.x, p.y]);
            trackpad.apply(mode, contact, &mut frame);
        }
        frame.output.mouse_delta = whole(&mut self.carry[0], frame.motion);
        frame.output.mouse_scroll = whole(&mut self.carry[1], frame.wheel);
        crate::steam_actions::apply_analog(&layout.game_analog, profile, input, dt, &mut output);
        output
    }

    fn update_taps(
        &mut self,
        set: &BindingSet,
        input: &ControllerState,
        thresholds: [f32; 2],
        active: u32,
        now: Instant,
    ) {
        self.taps.retain(|t| t.source.passes_through(set));
        for b in &set.bindings {
            if b.activator != Activator::Press
                && !self.taps.iter().any(|t| t.source == b.source)
                && b.source.passes_through(set)
            {
                self.taps.push(Tap::new(
                    b.source,
                    self.switched && b.source.held(input, thresholds),
                ));
            }
        }
        self.chord_hold &= input.buttons;
        for tap in &mut self.taps {
            let (mut fired, mut timed, mut window) = (false, false, None);
            for (i, b) in set.bindings.iter().enumerate() {
                if b.source != tap.source {
                    continue;
                }
                let on = active >> i & 1 != 0;
                fired |= on;
                match b.activator {
                    Activator::LongPress { .. } => timed = true,
                    Activator::DoublePress { ms } => {
                        timed = true;
                        window = window.max(Some(Duration::from_millis(u64::from(ms))));
                    }
                    Activator::Chord { buttons } if on => self.chord_hold |= buttons,
                    Activator::Chord { .. } | Activator::Press => {}
                }
            }
            tap.step(
                tap.source.held(input, thresholds),
                tap.source.touched(input, thresholds),
                fired,
                timed,
                window,
                now,
            );
        }
        // A chord's other buttons are consumed too: no tap of them when they are let go.
        for tap in &mut self.taps {
            if tap
                .source
                .bit()
                .is_some_and(|bit| self.chord_hold >> bit & 1 != 0)
            {
                tap.consume();
            }
        }
    }
}

#[cfg(test)]
#[path = "mapping_layout_tests.rs"]
mod tests;
