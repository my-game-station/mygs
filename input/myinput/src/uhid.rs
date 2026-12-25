//! Host-side native USB HID relay. No composite USB audio interfaces are created.
use crate::rawhid::*;
use anyhow::{Result, bail};
use std::{
    fs::File,
    path::{Path, PathBuf},
};
use uhid_virt::{Bus, CreateParams, OutputEvent, ReportType, StreamError, UHIDDevice};

#[derive(Clone, Debug)]
pub struct NativeHidReadiness {
    pub sysfs_path: Option<PathBuf>,
    pub driver: Option<String>,
    pub event_nodes: Vec<PathBuf>,
    pub hidraw_nodes: Vec<PathBuf>,
    pub touch_isolated: bool,
}
/// The kernel HID device this process created with `phys`, if it exists yet.
fn owned_path(phys: &str) -> Result<Option<PathBuf>> {
    for entry in std::fs::read_dir("/sys/bus/hid/devices")? {
        let path = entry?.path();
        let Ok(event) = std::fs::read_to_string(path.join("uevent")) else {
            continue;
        };
        if event.lines().any(|line| line == format!("HID_PHYS={phys}")) {
            return Ok(Some(path));
        }
    }
    Ok(None)
}
/// Driver and device nodes of the UHID device created with `phys`.
pub(crate) fn readiness(phys: &str) -> Result<NativeHidReadiness> {
    let mut readiness = NativeHidReadiness {
        sysfs_path: owned_path(phys)?,
        driver: None,
        event_nodes: vec![],
        hidraw_nodes: vec![],
        touch_isolated: false,
    };
    if let Some(path) = &readiness.sysfs_path {
        readiness.driver = std::fs::read_link(path.join("driver"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
        if let Ok(nodes) = std::fs::read_dir(path.join("hidraw")) {
            for node in nodes.flatten() {
                readiness
                    .hidraw_nodes
                    .push(Path::new("/dev").join(node.file_name()));
            }
        }
        if let Ok(inputs) = std::fs::read_dir(path.join("input")) {
            for input in inputs.flatten() {
                if let Ok(nodes) = std::fs::read_dir(input.path()) {
                    for node in nodes.flatten() {
                        let name = node.file_name().to_string_lossy().into_owned();
                        if name
                            .strip_prefix("event")
                            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                        {
                            readiness
                                .event_nodes
                                .push(Path::new("/dev/input").join(name));
                        }
                    }
                }
            }
        }
    }
    Ok(readiness)
}
const TOUCH_RETRY: std::time::Duration = std::time::Duration::from_millis(250);

pub struct UhidDualSense {
    device: UHIDDevice<File>,
    layout: crate::raw_family::Layout,
    offer: DualSenseHidOffer,
    phys: String,
    touchpad: TouchpadIsolation,
}

#[derive(Default)]
pub(crate) struct TouchpadIsolation {
    touch_grabs: Vec<(PathBuf, evdev::Device)>,
    pub(crate) isolated: bool,
    /// When the last isolation attempt walked sysfs; retries are spaced by `TOUCH_RETRY`.
    touch_checked: Option<std::time::Instant>,
}
impl TouchpadIsolation {
    /// Grab only this UHID device's own kernel touchpad so native reports cannot move the
    /// host desktop cursor. Lack of permission is a capability limitation, not bypassed.
    pub(crate) fn update(&mut self, phys: &str) -> Result<()> {
        // Called on every input and output poll (about 1 kHz): once grabbed, the grab
        // holds for the device's life, and until then sysfs is walked at most every
        // `TOUCH_RETRY` instead of on every report.
        if self.isolated
            || self
                .touch_checked
                .is_some_and(|at| at.elapsed() < TOUCH_RETRY)
        {
            return Ok(());
        }
        self.touch_checked = Some(std::time::Instant::now());
        let Some(path) = owned_path(phys)? else {
            return Ok(());
        };
        let Ok(inputs) = std::fs::read_dir(path.join("input")) else {
            return Ok(());
        };
        let mut found = 0;
        let mut isolated = 0;
        for input in inputs.flatten() {
            let name = std::fs::read_to_string(input.path().join("name")).unwrap_or_default();
            if !name.trim().ends_with("Touchpad") {
                continue;
            }
            found += 1;
            let Ok(nodes) = std::fs::read_dir(input.path()) else {
                continue;
            };
            for node in nodes.flatten() {
                let name = node.file_name().to_string_lossy().into_owned();
                if !name.starts_with("event") {
                    continue;
                }
                let event = Path::new("/dev/input").join(name);
                if self.touch_grabs.iter().any(|(path, _)| *path == event) {
                    isolated += 1;
                    continue;
                }
                if let Ok(mut device) = evdev::Device::open(&event)
                    && device.grab().is_ok()
                {
                    self.touch_grabs.push((event, device));
                    isolated += 1;
                }
            }
        }
        self.isolated = found > 0 && found == isolated;
        Ok(())
    }
}

/// An emulator's kernel-facing `phys` and `uniq`; its session id is already unique per
/// emulator (`virtual_dualsense::emulator_identity`).
fn emulator_names(session_id: &str) -> (String, String) {
    (
        format!("mygs-ds-{}", &session_id[..16]),
        format!("mygs-{}", &session_id[..24]),
    )
}
/// Relay `relay` of a session on the host: its own `phys`, `uniq` and pairing address
/// (report 9, or 0x12 on a DualShock 4, which hid_playstation keys its devices on), so two
/// relays of the same
/// controller can coexist. Never an emulator's: `mygs-dsr` is not a hex prefix and the
/// address starts 06, not 02. The rest of the offer stays the controller's.
pub fn relay_identity(offer: &mut DualSenseHidOffer, relay: u8) -> (String, String) {
    let session = &offer.session_id;
    let id = u32::from_str_radix(session.get(8..16).unwrap_or(""), 16)
        .unwrap_or(0)
        .to_be_bytes();
    let names = (
        format!("mygs-dsr{relay}-{}", &session[..16]),
        format!("mygs-dsr{relay}-{}", &session[..24]),
    );
    let address = offer.layout().map_or(9, |layout| layout.address_id());
    if let Some(pairing) = offer.features.get_mut(&address).filter(|p| p.len() >= 7) {
        pairing[1..7].copy_from_slice(&[0x06, id[0], id[1], id[2], id[3], relay]);
    }
    names
}
impl UhidDualSense {
    pub fn create(offer: DualSenseHidOffer) -> Result<Self> {
        Self::create_typed(offer, false)
    }
    /// A typed Edge is the DualSense offer under the Edge's product id.
    pub(crate) fn create_typed(mut offer: DualSenseHidOffer, edge: bool) -> Result<Self> {
        offer.validate()?;
        if edge {
            offer.product = crate::virtual_dualsense::DUALSENSE_EDGE_ID.1;
        }
        let (phys, uniq) = emulator_names(&offer.session_id);
        Self::named(offer, phys, uniq)
    }
    /// The raw lane's relay number `relay` of its session (`relay_identity`).
    pub fn create_relay(mut offer: DualSenseHidOffer, relay: u8) -> Result<Self> {
        offer.validate()?;
        let (phys, uniq) = relay_identity(&mut offer, relay);
        Self::named(offer, phys, uniq)
    }
    fn named(offer: DualSenseHidOffer, phys: String, uniq: String) -> Result<Self> {
        let family = offer.family()?;
        let device = UHIDDevice::create(CreateParams {
            // "MyGS Remote" keeps the launcher off this pad (apps/desktop navigation.rs `host_made`).
            name: format!("MyGS Remote {} USB", family.name),
            phys: phys.clone(),
            uniq,
            bus: Bus::USB,
            vendor: u32::from(offer.vendor),
            product: u32::from(offer.product),
            version: u32::from(offer.usb_version),
            country: 0,
            rd_data: offer.descriptor.clone(),
        })?;
        Ok(Self {
            device,
            layout: family.layout,
            offer,
            phys,
            touchpad: TouchpadIsolation::default(),
        })
    }
    /// The motion calibration this device answers readers with, in USB layout.
    pub fn calibration(&self) -> Option<&[u8]> {
        self.offer
            .features
            .get(&self.layout.calibration_id())
            .map(Vec::as_slice)
    }
    /// The vendor and product the game sees.
    pub fn identity(&self) -> (u16, u16) {
        (self.offer.vendor, self.offer.product)
    }
    pub fn layout(&self) -> crate::raw_family::Layout {
        self.layout
    }
    pub fn readiness(&self) -> Result<NativeHidReadiness> {
        let mut readiness = readiness(&self.phys)?;
        readiness.touch_isolated = self.touchpad.isolated;
        Ok(readiness)
    }
    /// Service feature requests synchronously from validated, physically prefetched
    /// reports. Unsupported requests are answered explicitly instead of timing out.
    pub fn poll_outputs(&mut self) -> Result<Vec<Vec<u8>>> {
        self.drain_outputs(false)
    }

    pub(crate) fn poll_probe(&mut self) -> Result<()> {
        self.drain_outputs(true).map(|_| ())
    }

    fn drain_outputs(&mut self, probing: bool) -> Result<Vec<Vec<u8>>> {
        let mut outputs = vec![];
        for _ in 0..64 {
            // The rest stays queued in the kernel for the next poll, 1 ms later.
            if outputs.len() >= 32 {
                break;
            }
            let event = match self.device.read() {
                Ok(event) => event,
                Err(StreamError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    break;
                }
                Err(StreamError::Io(error)) => return Err(error.into()),
                Err(StreamError::UnknownEventType(kind)) => bail!("unknown UHID event{kind}"),
            };
            match event {
                OutputEvent::GetReport {
                    id,
                    report_number,
                    report_type,
                } => {
                    let value = (report_type == ReportType::Feature)
                        .then(|| self.offer.features.get(&report_number))
                        .flatten();
                    match value {
                        Some(data) => {
                            self.device.write_get_report_reply(id, 0, data.clone())?;
                        }
                        None => {
                            self.device.write_get_report_reply(id, 95, vec![])?;
                        }
                    }
                }
                OutputEvent::SetReport {
                    id,
                    report_number,
                    report_type,
                    data,
                } => {
                    let valid = report_type == ReportType::Output
                        && report_number == self.layout.output_id()
                        && self.layout.validate_output(&data).is_ok();
                    self.device
                        .write_set_report_reply(id, if valid { 0 } else { 95 })?;
                    if valid {
                        outputs.push(data);
                    }
                }
                // A game can write any report to the hidraw node; a foreign one is ignored.
                OutputEvent::Output { data } if self.layout.validate_output(&data).is_ok() => {
                    outputs.push(data);
                }
                OutputEvent::Stop if !probing => bail!("native virtual HID stopped"),
                _ => {}
            }
        }
        self.touchpad.update(&self.phys)?;
        Ok(outputs)
    }
    pub fn send_input(&mut self, report: &[u8]) -> Result<()> {
        validate_raw_input(report)?;
        self.touchpad.update(&self.phys)?;
        let data = self.layout.relay_input(report, self.touchpad.isolated);
        self.device.write(&data)?;
        Ok(())
    }
    pub fn neutralize(&mut self) -> Result<()> {
        self.device.write(&self.layout.neutral_input())?;
        Ok(())
    }
}
/// What the virtual DualSense is given from a physical USB input report.
#[cfg(test)]
pub(crate) fn relay_input(report: &[u8], touch_isolated: bool) -> Vec<u8> {
    crate::raw_family::Layout::DualSense.relay_input(report, touch_isolated)
}
impl Drop for UhidDualSense {
    fn drop(&mut self) {
        let _ = self.neutralize();
        let _ = self.device.destroy();
    }
}

#[cfg(test)]
mod relay_identity_tests {
    use super::*;
    use crate::virtual_dualsense::{emulator_identity, synthetic_offer};

    #[test]
    fn each_relay_has_its_own_names_and_address_never_an_emulators() {
        let session = "0123456789abcdef".repeat(4);
        let real = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
        let relay = |n| {
            let mut offer = synthetic_offer(session.clone(), real);
            let (phys, uniq) = relay_identity(&mut offer, n);
            (phys, uniq, offer)
        };
        let (phys1, uniq1, one) = relay(1);
        let (phys2, uniq2, two) = relay(2);
        assert!(phys1 != phys2 && uniq1 != uniq2);
        let mac = |o: &DualSenseHidOffer| o.features[&9][1..7].to_vec();
        assert!(mac(&one) != mac(&two) && mac(&one) != real);
        assert!(one.validate().is_ok());
        // Only the address changes: calibration, firmware and the rest of report 9 stay.
        let original = synthetic_offer(session.clone(), real);
        assert_eq!(one.features[&5], original.features[&5]);
        assert_eq!(one.features[&0x20], original.features[&0x20]);
        assert_eq!(one.features[&9][7..], original.features[&9][7..]);
        assert_eq!(one.features[&9][0], 9);
        for index in 0..=u8::MAX {
            let (unique, emulator_mac) = emulator_identity(&session, index);
            let (phys, uniq) = emulator_names(&unique);
            for (p, u, o) in [(&phys1, &uniq1, &one), (&phys2, &uniq2, &two)] {
                assert!(*p != phys && *u != uniq && mac(o) != emulator_mac);
            }
        }
    }
}

#[cfg(test)]
mod relay_input_tests {
    use super::relay_input;

    #[test]
    fn battery_byte_survives_the_relay() {
        let mut report = [0u8; 64];
        report[0] = 1;
        report[10] = 0x06; // touchpad click and mute
        report[52] = 0x55;
        report[53] = 0x29; // charging, level 9
        report[54] = 0x0f; // headset and microphone status
        let relayed = relay_input(&report, true);
        assert_eq!(relayed[53], 0x29);
        assert_eq!((relayed[52], relayed[54]), (0, 0));
        assert_eq!(
            relayed[10], 0x02,
            "mute is not forwarded, the touchpad click is"
        );
        let untouched = relay_input(&report, false);
        assert_eq!(untouched[10], 0);
        assert!(untouched[33..41].iter().all(|byte| *byte == 0x80));
    }
}
