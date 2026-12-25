//! What a seat plays on: an emulator, or a DualSense that takes raw reports and is fed
//! typed or raw (`Device`), with the lights and triggers the game set on it (`Typed`).
use super::*;
use myinput::raw_family::{self, Layout, RawFamily};

pub trait Emulator: Send {
    fn kind(&self) -> EmulatorKind;
    /// The identity requested by the seat, even if an Edge fell back to a DualSense.
    fn requested_kind(&self) -> EmulatorKind {
        self.kind()
    }
    fn apply(&mut self, state: &ControllerState) -> Result<()>;
    fn release(&mut self) -> Result<()>;
    fn feedback(&mut self) -> Result<Vec<Feedback>>;
    /// The kernel device the emulator created, which a streamed game's device view shows.
    fn sysfs_path(&mut self) -> Option<std::path::PathBuf> {
        None
    }
    /// Its kernel device's `phys`, read once when it was shown to the game.
    fn phys(&self) -> Option<&str> {
        None
    }
    /// A DualSense that can also be fed a physical DualSense's raw reports hands its relay
    /// over once (`device`); the emptied emulator is dropped.
    fn relay(&mut self) -> Option<Box<dyn Relay>> {
        None
    }
}
/// Shared so a device can be built off the host lock (`Pending::build`).
pub type MakeEmulator = Arc<dyn Fn(EmulatorKind, u8) -> Result<Box<dyn Emulator>> + Send + Sync>;
pub(super) type MapReport<'a> = dyn FnMut(&mut [u8; 64]) -> Result<()> + 'a;
/// The raw lane's relay of one DualSense (`NativeController`; a fake in tests).
pub trait Relay: Send {
    fn capabilities(&self, controller_audio: bool) -> ControllerCapabilities;
    fn input(&mut self, frame: &MediaFrame, epoch: u64) -> Result<Instant>;
    fn input_with(
        &mut self,
        frame: &MediaFrame,
        epoch: u64,
        map: &mut MapReport<'_>,
    ) -> Result<Instant> {
        let Ok(mut payload) = <[u8; 64]>::try_from(frame.payload.as_slice()) else {
            return self.input(frame, epoch);
        };
        map(&mut payload)?;
        self.input(
            &MediaFrame {
                kind: frame.kind,
                epoch: frame.epoch,
                pts_ns: frame.pts_ns,
                frame_id: frame.frame_id,
                payload: payload.into(),
            },
            epoch,
        )
    }
    fn send_mapped_raw(&mut self, report: &[u8]) -> Result<()> {
        self.send_input(report)
    }
    fn release(&mut self) -> Result<()>;
    fn layout_calibration(&self) -> Option<myinput::virtual_dualsense::MotionCalibration> {
        None
    }
    fn new_attachment(&mut self) -> Result<()>;
    fn poll_feedback(&mut self, now: Instant) -> Result<Vec<Feedback>>;
    /// Typed lane: one input report encoded from a snapshot.
    fn send_input(&mut self, report: &[u8]) -> Result<()>;
    /// Typed lane: the game's output reports since the last call.
    fn outputs(&mut self) -> Result<Vec<Vec<u8>>>;
    /// The game's remembered output reports, oldest first.
    fn remembered(&self) -> Vec<Vec<u8>>;
    /// No raw input since its release or for the neutralising interval: the raw-lane
    /// controller is gone, so its slot is free for another.
    fn idle(&self) -> bool;
    /// Raw lane: the calibration (feature report 0x05) of the pad whose reports follow.
    fn raw_source(&mut self, _calibration: &[u8]) {}
    /// The vendor and product the game sees: only a pad of the same family feeds it raw.
    fn identity(&self) -> (u16, u16) {
        (0x054c, 0x0ce6)
    }
    fn family(&self) -> Option<&'static RawFamily> {
        let (vendor, product) = self.identity();
        raw_family::family(vendor, product)
    }
    /// The relay's kernel device, which a streamed game's device view shows.
    fn sysfs_path(&mut self) -> Option<std::path::PathBuf> {
        None
    }
    /// Its kernel device's `phys`, read once when it was shown to the game.
    fn phys(&self) -> Option<&str> {
        None
    }
}
impl Emulator for LinuxInjector {
    fn kind(&self) -> EmulatorKind {
        LinuxInjector::kind(self)
    }
    fn apply(&mut self, state: &ControllerState) -> Result<()> {
        self.apply_gamepad(&InputState {
            controller: state.clone(),
            ..Default::default()
        })
    }
    fn release(&mut self) -> Result<()> {
        LinuxInjector::release(self)
    }
    fn feedback(&mut self) -> Result<Vec<Feedback>> {
        self.poll_feedback()
    }
    fn sysfs_path(&mut self) -> Option<std::path::PathBuf> {
        LinuxInjector::sysfs_path(self)
    }
}
/// A new session DualSense on its way to a seat: only carries its relay to
/// `device`, which feeds it typed or raw.
pub(super) struct KeptDualSense(pub(super) Option<NativeController>);
impl Emulator for KeptDualSense {
    fn kind(&self) -> EmulatorKind {
        EmulatorKind::Dualsense
    }
    fn apply(&mut self, _: &ControllerState) -> Result<()> {
        Ok(())
    }
    fn release(&mut self) -> Result<()> {
        Ok(())
    }
    fn feedback(&mut self) -> Result<Vec<Feedback>> {
        Ok(vec![])
    }
    fn sysfs_path(&mut self) -> Option<std::path::PathBuf> {
        self.0.as_mut()?.sysfs_path()
    }
    fn relay(&mut self) -> Option<Box<dyn Relay>> {
        Some(Box::new(self.0.take()?))
    }
}
/// The kernel-backed virtual pads: each reports its own kind and its uinput device.
macro_rules! virtual_pad_emulator {
    ($pad:ty, $kind:expr) => {
        impl Emulator for $pad {
            fn kind(&self) -> EmulatorKind {
                $kind
            }
            fn apply(&mut self, state: &ControllerState) -> Result<()> {
                <$pad>::apply(self, state)
            }
            fn release(&mut self) -> Result<()> {
                <$pad>::release(self)
            }
            fn feedback(&mut self) -> Result<Vec<Feedback>> {
                <$pad>::feedback(self)
            }
            fn sysfs_path(&mut self) -> Option<std::path::PathBuf> {
                self.readiness().ok()?.sysfs_path
            }
        }
    };
}
virtual_pad_emulator!(VirtualXbox, EmulatorKind::Xbox);
virtual_pad_emulator!(VirtualDualShock4, EmulatorKind::Dualshock4);
virtual_pad_emulator!(VirtualSwitchPro, EmulatorKind::SwitchPro);

/// A typed Edge cannot become a standard DualSense raw relay.
pub(super) struct TypedEdge {
    hid: myinput::uhid::UhidDualSense,
    typed: TypedDualSense,
    edge: bool,
}

impl TypedEdge {
    pub(super) fn create(unique: String, mac: [u8; 6], haptics: Arc<HapticLevel>) -> Result<Self> {
        let (hid, edge) =
            match myinput::virtual_dualsense::create_device_for(unique.clone(), mac, true) {
                Ok(hid) => (hid, true),
                Err(error) => {
                    // shortcut: kernels without the Edge keys expose a standard DualSense.
                    mygs_library::log::line(
                        "host",
                        &format!("virtual DualSense Edge unavailable: {error:#}"),
                    );
                    (create_device(unique, mac)?, false)
                }
            };
        Ok(Self {
            hid,
            typed: TypedDualSense::new(haptics),
            edge,
        })
    }
}

impl Emulator for TypedEdge {
    fn kind(&self) -> EmulatorKind {
        if self.edge {
            EmulatorKind::DualsenseEdge
        } else {
            EmulatorKind::Dualsense
        }
    }
    fn requested_kind(&self) -> EmulatorKind {
        EmulatorKind::DualsenseEdge
    }
    fn apply(&mut self, state: &ControllerState) -> Result<()> {
        self.hid
            .send_input(&self.typed.input_for(state, self.edge)?)?;
        Ok(())
    }
    fn release(&mut self) -> Result<()> {
        self.hid.neutralize()
    }
    fn feedback(&mut self) -> Result<Vec<Feedback>> {
        Ok(self.typed.feedback(self.hid.poll_outputs()?))
    }
    fn sysfs_path(&mut self) -> Option<std::path::PathBuf> {
        self.hid.readiness().ok()?.sysfs_path
    }
}

/// A device the game's device view shows while it lives. The grant is the first field, so
/// its nodes are withdrawn before the device is destroyed and its numbers can be reused.
struct Shown<T: ?Sized> {
    _grant: Option<Grant>,
    phys: Option<String>,
    inner: Box<T>,
}
fn grant(devices: &SessionDevices, path: Option<std::path::PathBuf>) -> Result<Option<Grant>> {
    path.map(|path| devices.authorize(path)).transpose()
}
pub(super) fn show_emulator(
    devices: &SessionDevices,
    mut e: Box<dyn Emulator>,
) -> Result<Box<dyn Emulator>> {
    let path = e.sysfs_path();
    Ok(Box::new(Shown {
        phys: path.as_deref().and_then(crate::steam_input_seats::phys_of),
        _grant: grant(devices, path)?,
        inner: e,
    }))
}
pub(super) fn show_relay(
    devices: &SessionDevices,
    mut r: Box<dyn Relay>,
) -> Result<Box<dyn Relay>> {
    let path = r.sysfs_path();
    Ok(Box::new(Shown {
        phys: path.as_deref().and_then(crate::steam_input_seats::phys_of),
        _grant: grant(devices, path)?,
        inner: r,
    }))
}
impl Emulator for Shown<dyn Emulator> {
    fn kind(&self) -> EmulatorKind {
        self.inner.kind()
    }
    fn requested_kind(&self) -> EmulatorKind {
        self.inner.requested_kind()
    }
    fn apply(&mut self, state: &ControllerState) -> Result<()> {
        self.inner.apply(state)
    }
    fn release(&mut self) -> Result<()> {
        self.inner.release()
    }
    fn feedback(&mut self) -> Result<Vec<Feedback>> {
        self.inner.feedback()
    }
    fn sysfs_path(&mut self) -> Option<std::path::PathBuf> {
        self.inner.sysfs_path()
    }
    fn phys(&self) -> Option<&str> {
        self.phys.as_deref()
    }
    fn relay(&mut self) -> Option<Box<dyn Relay>> {
        let inner = self.inner.relay()?;
        Some(Box::new(Shown {
            _grant: self._grant.take(),
            phys: self.phys.take(),
            inner,
        }))
    }
}
impl Relay for Shown<dyn Relay> {
    fn capabilities(&self, controller_audio: bool) -> ControllerCapabilities {
        self.inner.capabilities(controller_audio)
    }
    fn input(&mut self, frame: &MediaFrame, epoch: u64) -> Result<Instant> {
        self.inner.input(frame, epoch)
    }
    fn input_with(
        &mut self,
        frame: &MediaFrame,
        epoch: u64,
        map: &mut MapReport<'_>,
    ) -> Result<Instant> {
        self.inner.input_with(frame, epoch, map)
    }
    fn send_mapped_raw(&mut self, report: &[u8]) -> Result<()> {
        self.inner.send_mapped_raw(report)
    }
    fn release(&mut self) -> Result<()> {
        self.inner.release()
    }
    fn layout_calibration(&self) -> Option<myinput::virtual_dualsense::MotionCalibration> {
        self.inner.layout_calibration()
    }
    fn new_attachment(&mut self) -> Result<()> {
        self.inner.new_attachment()
    }
    fn poll_feedback(&mut self, now: Instant) -> Result<Vec<Feedback>> {
        self.inner.poll_feedback(now)
    }
    fn send_input(&mut self, report: &[u8]) -> Result<()> {
        self.inner.send_input(report)
    }
    fn outputs(&mut self) -> Result<Vec<Vec<u8>>> {
        self.inner.outputs()
    }
    fn remembered(&self) -> Vec<Vec<u8>> {
        self.inner.remembered()
    }
    fn idle(&self) -> bool {
        self.inner.idle()
    }
    fn raw_source(&mut self, calibration: &[u8]) {
        self.inner.raw_source(calibration)
    }
    fn sysfs_path(&mut self) -> Option<std::path::PathBuf> {
        self.inner.sysfs_path()
    }
    fn phys(&self) -> Option<&str> {
        self.phys.as_deref()
    }
    fn identity(&self) -> (u16, u16) {
        self.inner.identity()
    }
}

/// The kind a relay presents: its raw family's own (a DualShock 4, an Edge or a DualSense).
fn relay_kind(relay: &dyn Relay) -> EmulatorKind {
    relay
        .family()
        .and_then(|f| myinput::output::emulator_for(&[], None, &[], f.kind, true).ok())
        .unwrap_or(EmulatorKind::Dualsense)
}

pub(super) enum Device {
    Emulator(Box<dyn Emulator>),
    /// A DualSense that takes raw reports. With an encoder while it is fed typed: a session
    /// DualSense nobody plays raw (`device`), or a controller's own relay
    /// after it came back by Bluetooth. Changing lane never changes the device, so the game
    /// sees no unplug.
    Relay(Box<dyn Relay>, Option<TypedFeed>),
}
impl Device {
    pub(super) fn kind(&self) -> EmulatorKind {
        match self {
            Self::Emulator(e) => e.kind(),
            Self::Relay(raw, _) => relay_kind(raw.as_ref()),
        }
    }
    pub(super) fn requested_kind(&self) -> EmulatorKind {
        match self {
            Self::Emulator(e) => e.requested_kind(),
            Self::Relay(raw, _) => relay_kind(raw.as_ref()),
        }
    }
    pub(super) fn phys(&self) -> Option<&str> {
        match self {
            Self::Emulator(e) => e.phys(),
            Self::Relay(raw, _) => raw.phys(),
        }
    }
    pub(super) fn release(&mut self) -> Result<()> {
        match self {
            Self::Emulator(e) => e.release(),
            Self::Relay(raw, _) => raw.release(),
        }
    }
    /// The kernel device the game sees (`pad_check`).
    pub(super) fn sysfs_path(&mut self) -> Option<std::path::PathBuf> {
        match self {
            Self::Emulator(e) => e.sysfs_path(),
            Self::Relay(raw, _) => raw.sysfs_path(),
        }
    }
    pub(super) fn raw_lane(&self) -> bool {
        matches!(self, Self::Relay(_, None))
    }
    /// A relay a pad of this identity can feed raw (`raw_family`): the same vendor and
    /// product, so a DualShock 4 or an Edge never feeds a DualSense, nor the reverse.
    pub(super) fn takes_raw_from(&self, vendor: u16, product: u16) -> bool {
        matches!(self, Self::Relay(relay, _) if relay.identity() == (vendor, product))
    }
    /// A relay the typed lane can feed: a DualSense's, or with `own`, also the relay built
    /// for this controller (a DualShock 4 that fell back to typed keeps its relay, so the
    /// game sees no unplug).
    pub(super) fn takes_typed(&self, own: bool) -> bool {
        matches!(self, Self::Relay(relay, _)
            if relay.family().is_none_or(|f| own || f.layout == Layout::DualSense))
    }
    /// A relay of the standard DualSense, the only family whose speaker and haptics stream.
    pub(super) fn audio(&self) -> bool {
        matches!(self, Self::Relay(relay, _)
            if relay.family().is_some_and(RawFamily::audio))
    }
    /// A raw-lane relay without raw input: its controller is gone.
    pub(super) fn idle(&self) -> bool {
        matches!(self, Self::Relay(raw, None) if raw.idle())
    }
    /// A typed snapshot: to an emulator, or encoded into the relay on the typed lane.
    pub(super) fn apply(&mut self, state: &ControllerState) -> Result<()> {
        match self {
            Self::Emulator(e) => e.apply(state),
            Self::Relay(raw, Some(typed)) => {
                let edge = raw
                    .family()
                    .is_some_and(|f| f.kind == ControllerType::DualsenseEdge);
                raw.send_input(&typed.input_for(state, edge)?)
            }
            Self::Relay(_, None) => Ok(()),
        }
    }
    /// The game's outputs as typed feedback (never called on the raw lane).
    pub(super) fn typed_feedback(&mut self) -> Result<Vec<Feedback>> {
        match self {
            Self::Emulator(e) => e.feedback(),
            Self::Relay(raw, Some(typed)) => Ok(typed.feedback(raw.outputs()?)),
            Self::Relay(_, None) => Ok(vec![]),
        }
    }
}
/// The device a new emulator becomes. A game must keep the controller it had: a DualSense
/// taken away and replaced mid-game came back as a plain pad (wrong face buttons, no
/// haptics). So a session DualSense is a relay from the start, fed typed here and raw once
/// a DualSense takes its seat on the raw lane (`Controllers::lane_change`).
pub(super) fn device(
    haptics: &Option<Arc<HapticLevel>>,
    mut emulator: Box<dyn Emulator>,
) -> Device {
    match emulator.relay() {
        Some(relay) => {
            let typed = typed_feed(haptics, relay.identity());
            Device::Relay(relay, Some(typed))
        }
        None => Device::Emulator(emulator),
    }
}
/// Haptics reach a typed DualSense as rumble only with a `dualsense` plan.
pub(super) fn typed_feed(haptics: &Option<Arc<HapticLevel>>, relay: (u16, u16)) -> TypedFeed {
    match myinput::raw_family::family(relay.0, relay.1).map(|f| f.layout) {
        Some(myinput::raw_family::Layout::DualShock4) => TypedFeed::DualShock4(Default::default()),
        _ => TypedFeed::DualSense(TypedDualSense::new(haptics.clone().unwrap_or_default())),
    }
}
/// The typed encoder of a relay: reports of the relay's own family.
pub(super) enum TypedFeed {
    DualSense(TypedDualSense),
    DualShock4(myinput::virtual_dualshock4::TypedDualShock4),
}
impl TypedFeed {
    /// `edge`: a DualSense relay presenting an Edge keeps its paddles and function buttons.
    pub(super) fn input_for(&mut self, state: &ControllerState, edge: bool) -> Result<[u8; 64]> {
        match self {
            Self::DualSense(typed) => typed.input_for(state, edge),
            Self::DualShock4(typed) => typed.input(state),
        }
    }
    pub(super) fn feedback(&mut self, reports: Vec<Vec<u8>>) -> Vec<Feedback> {
        match self {
            Self::DualSense(typed) => typed.feedback(reports),
            Self::DualShock4(typed) => typed.feedback(reports),
        }
    }
}
pub(super) struct Slot {
    pub(super) generation: u64,
    /// None for a slot brought by a client that sends no arrivals.
    pub(super) identity: Option<String>,
    pub(super) device: Device,
    /// The controller a relay was built for: it gets the relay back once its holder left.
    pub(super) origin: Option<String>,
    pub(super) present: bool,
    /// The game's lights and triggers on this slot's device; new with each device.
    pub(super) typed: Typed,
    /// Button substitutions for the pad holding the slot, set when it arrives.
    pub(super) subs: myinput::mapping::Substitutes,
    /// The pad that arrived on this slot and whether it has motion; None for a seat made
    /// without an arrival. A changed controller type rebuilds the device from it.
    pub(super) pad: Option<Pad>,
    pub(super) layout: super::layout::SeatLayout,
}
pub(super) type Pad = (ControllerType, bool);
impl Slot {
    /// A seat on `device`, not present, with nothing known about the pad that plays on it.
    pub(super) fn new(generation: u64, device: Device) -> Self {
        Self {
            generation,
            identity: None,
            device,
            origin: None,
            present: false,
            typed: Typed::default(),
            subs: Default::default(),
            pad: None,
            layout: Default::default(),
        }
    }
    /// The lane a device that takes raw reports is fed on from now; the device stays. What
    /// the game set on it so far is the typed lane's starting state.
    pub(super) fn feed(&mut self, raw: bool, haptics: &Option<Arc<HapticLevel>>) {
        let Device::Relay(relay, encoder) = &mut self.device else {
            return;
        };
        self.typed = Typed::default();
        *encoder = (!raw).then(|| {
            let mut typed = typed_feed(haptics, relay.identity());
            let seeded = typed.feedback(relay.remembered());
            self.typed.step(seeded, false, Instant::now());
            typed
        });
    }
}

/// A lost datagram must not leave a controller's lights or triggers wrong until the game
/// changes them again: the last of each is re-sent while the slot is present.
const TYPED_RENEW: Duration = Duration::from_millis(100);

/// The last trigger effects (each side; empty means never set), light and player lights the
/// game set on one emulator. Rumble is not kept: it has its own lease.
#[derive(Default)]
pub(super) struct Typed {
    pub(super) left: Vec<u8>,
    pub(super) right: Vec<u8>,
    pub(super) light: Option<[u8; 3]>,
    pub(super) leds: Option<u8>,
    /// When the remembered state is sent again; None sends it on the next present step.
    due: Option<Instant>,
}
impl Typed {
    /// The slot became present again: send everything at once.
    pub(super) fn wake(&mut self) {
        self.due = None;
    }
    /// Remembers the typed updates in `fresh` and returns what to forward: fresh updates as
    /// they came, or, when due, the whole remembered state in at most three items instead.
    pub(super) fn step(
        &mut self,
        fresh: Vec<Feedback>,
        present: bool,
        now: Instant,
    ) -> Vec<Feedback> {
        let mut out = vec![];
        let mut typed = vec![];
        // Only changes are forwarded between renewals: games repeat these flags on every report.
        for feedback in fresh {
            match feedback {
                Feedback::AdaptiveTriggers { left, right } => {
                    let changed = |side: Vec<u8>, kept: &mut Vec<u8>| {
                        if side.is_empty() || side == *kept {
                            return vec![];
                        }
                        *kept = side.clone();
                        side
                    };
                    let left = changed(left, &mut self.left);
                    let right = changed(right, &mut self.right);
                    if !(left.is_empty() && right.is_empty()) {
                        typed.push(Feedback::AdaptiveTriggers { left, right });
                    }
                }
                Feedback::Light { rgb } => {
                    if self.light.replace(rgb) != Some(rgb) {
                        typed.push(feedback);
                    }
                }
                Feedback::PlayerLeds { mask } => {
                    if self.leds.replace(mask) != Some(mask) {
                        typed.push(feedback);
                    }
                }
                other => out.push(other),
            }
        }
        if !present {
            self.wake();
            return vec![];
        }
        let nothing = self.left.is_empty() && self.right.is_empty();
        if nothing && self.light.is_none() && self.leds.is_none() {
            return out;
        }
        if self.due.is_some_and(|due| now < due) {
            out.extend(typed);
            return out;
        }
        self.due = Some(now + TYPED_RENEW);
        if !nothing {
            out.push(Feedback::AdaptiveTriggers {
                left: self.left.clone(),
                right: self.right.clone(),
            });
        }
        out.extend(self.light.map(|rgb| Feedback::Light { rgb }));
        out.extend(self.leds.map(|mask| Feedback::PlayerLeds { mask }));
        out
    }
}
