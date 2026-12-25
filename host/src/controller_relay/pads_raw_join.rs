//! The raw lane for one of the host's own DualSense pads (`Pads::join_on_press`). Until its
//! joining press the pad is an SDL evdev pad like any other: read only, no hidraw node
//! opened. The press asks the caller (`host_raw`) to open its hidraw node off the tick
//! (`PadsUpdate::raw_join`, answered by `raw_joined`); the SDL pad stays open and unread
//! while the `RawLane` plays, and takes over typed when the lane is refused, fails or
//! cannot open.
use super::*;

#[derive(Default)]
pub(super) struct RawJoin {
    /// The SDL pad that asked for, or holds, the raw lane; `poll` skips it.
    pub pad: Option<u32>,
    /// Its hidraw node, for the next `PadsUpdate`.
    pub node: Option<PathBuf>,
    /// An open failed: DualSense pads play typed until the relay stops.
    off: bool,
}
impl RawJoin {
    /// At a joining press: true when `pad` waits for its hidraw open instead of being
    /// announced typed. Only a real USB or Bluetooth DualSense whose hidraw node is known
    /// not to be this session's emulator (the game's virtual DualSense has one too).
    pub fn ask(&mut self, root: &Path, join: Option<&JoinOnPress>, pad: &Pad) -> bool {
        if self.off || self.pad.is_some() || pad.arrival.kind != ControllerType::Dualsense {
            return false;
        }
        let node = pad.path.as_deref().and_then(|path| hidraw_node(root, path));
        let Some(node) = node
            .filter(|node| join.is_some_and(|join| (join.emulator)(node.to_str()) == Some(false)))
        else {
            return false;
        };
        (self.pad, self.node) = (Some(pad.id), Some(node));
        true
    }
    /// `id` left or was unplugged: the lane it held or asked for is closed.
    pub fn release(&mut self, id: u32, raw: &mut Option<RawLane>, slots: &mut SlotTable) {
        if self.pad != Some(id) {
            return;
        }
        (self.pad, self.node) = (None, None);
        if let Some(raw) = raw.take() {
            slots.leave(&raw.arrival.identity);
        }
    }
}
/// The hidraw node of the HID device behind SDL's evdev node, if it is a raw-capable
/// DualSense (`native_client::candidates`). Reads sysfs only; opens nothing.
fn hidraw_node(root: &Path, evdev: &str) -> Option<PathBuf> {
    let event = Path::new(evdev).file_name()?;
    let hid = root.join("sys/class/input").join(event);
    let name = std::fs::read_dir(hid.join("device/device/hidraw"))
        .ok()?
        .flatten()
        .next()?
        .file_name();
    let dev = root.join("dev");
    let node = dev.join(name);
    super::super::native_client::candidates(&root.join("sys/class/hidraw"), &dev)
        .contains(&node)
        .then_some(node)
}

impl Pads {
    /// The answer to `PadsUpdate::raw_join`. Some: that pad now holds the raw lane and is
    /// announced with its offer on the next poll. None (the open failed): it is announced
    /// typed, and so is every later DualSense. False: no raw lane; close what was opened
    /// (also when the pad left or was unplugged meanwhile).
    pub fn raw_joined(&mut self, opened: Option<(DualSenseHidOffer, &Path)>) -> bool {
        let pad = self.raw_join.pad;
        let Some(i) = pad.and_then(|id| self.pads.iter().position(|p| p.id == id)) else {
            return false;
        };
        let Some((offer, hidraw)) = opened else {
            self.raw_join.off = true;
            self.raw_fallback();
            return false;
        };
        // The lane takes the pad's slot, also when the two identities differ.
        self.slots.leave(&self.pads[i].arrival.identity);
        let Ok(raw) = raw_lane(&mut self.slots, &self.root, offer, hidraw) else {
            self.raw_fallback();
            return false;
        };
        // The pad mirrors the lane's seat, so its Leave and its unplug are the lane's.
        let pad = &mut self.pads[i];
        (pad.arrival.slot, pad.arrival.generation) = (raw.arrival.slot, raw.arrival.generation);
        // Keep the press until raw admission: a refused offer still needs it on SDL.
        pad.announced = true;
        eprintln!(
            "MyGS input: DualSense in slot {} (raw lane)",
            raw.arrival.slot
        );
        self.raw = Some(raw);
        true
    }
    /// A pad of this relay holds the raw lane (ready or not).
    pub fn raw_held(&self) -> bool {
        self.raw.is_some()
    }
    /// The raw lane did not open, or its link failed: the same pad plays typed through
    /// SDL, announced under a new generation without another press.
    pub fn raw_fallback(&mut self) {
        let Some(id) = self.raw_join.pad else {
            return;
        };
        let Some(pad) = self.pads.iter_mut().find(|p| p.id == id) else {
            return;
        };
        if self.raw.is_some() && pad.announced {
            self.departed
                .push((pad.arrival.slot, pad.arrival.generation));
        }
        self.raw_join.release(id, &mut self.raw, &mut self.slots);
        pad.announced = false;
        self.slots.leave(&pad.arrival.identity);
        match self.slots.join(&pad.arrival.identity) {
            Some((slot, generation)) => {
                (pad.arrival.slot, pad.arrival.generation) = (slot, generation);
            }
            None => pad.waiting = Some(u32::MAX), // no slot left: a fresh press asks again
        }
    }
    /// The host did not seat the raw offer (another controller holds the game's one raw
    /// lane): typed instead.
    pub(super) fn raw_refused(&mut self, arrivals: &[ControllerArrival]) {
        let mine = self.raw.as_ref().is_some_and(|raw| {
            arrivals.iter().any(|a| {
                a.raw.is_some()
                    && (a.slot, a.generation) == (raw.arrival.slot, raw.arrival.generation)
            })
        });
        if mine {
            eprintln!("MyGS input: DualSense plays typed: the raw lane is taken");
            self.raw_fallback();
        }
    }
}

#[cfg(test)]
#[path = "pads_raw_join_tests.rs"]
mod tests;
