//! The pads the raw lane relays, as a table of families: identity, USB report shapes, the
//! feature reports the host device answers with, and Bluetooth framing. Every relayed
//! report is in the USB layout; a pad on Bluetooth is converted on the client.
//!
//! DualShock 4 layout facts (report sizes and offsets, the Bluetooth gyro calibration
//! order, the pairing address in USB feature 0x12) follow the behaviour of the Linux
//! hid-playstation driver (GPL), studied only; no code was used.
use crate::arrival::ControllerType;
use crate::dualsense_bt::crc;
use anyhow::{Context, Result, ensure};
use std::collections::BTreeMap;
use std::ops::RangeInclusive;

/// How a family's reports are laid out. The DualSense Edge shares the DualSense's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    DualSense,
    DualShock4,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RawFamily {
    pub name: &'static str,
    pub vendor: u16,
    pub products: &'static [u16],
    pub kind: ControllerType,
    pub layout: Layout,
}

pub const FAMILIES: &[RawFamily] = &[
    RawFamily {
        name: "DualSense",
        vendor: 0x054c,
        products: &[0x0ce6],
        kind: ControllerType::Dualsense,
        layout: Layout::DualSense,
    },
    RawFamily {
        name: "DualSense Edge",
        vendor: 0x054c,
        products: &[0x0df2],
        kind: ControllerType::DualsenseEdge,
        layout: Layout::DualSense,
    },
    RawFamily {
        name: "DualShock 4",
        vendor: 0x054c,
        products: &[0x05c4, 0x09cc],
        kind: ControllerType::Dualshock4,
        layout: Layout::DualShock4,
    },
];

/// A host listing this relays every family here on the raw lane. An older host takes only
/// the DualSense raw and refuses the whole launch for another family's offer.
pub const CAPABILITY: &str = "raw-hid-families-v1";

/// The family of a USB or Bluetooth identity, if the raw lane relays it.
pub fn family(vendor: u16, product: u16) -> Option<&'static RawFamily> {
    FAMILIES
        .iter()
        .find(|f| f.vendor == vendor && f.products.contains(&product))
}

impl RawFamily {
    /// Only the DualSense itself streams speaker and HD haptics audio.
    pub fn audio(&self) -> bool {
        self.products == [0x0ce6]
    }
}

/// A sysfs `uevent`'s pad: its family, product and whether it is on Bluetooth (else USB).
pub fn uevent_pad(uevent: &str) -> Option<(&'static RawFamily, u16, bool)> {
    let id = uevent
        .lines()
        .find_map(|line| line.trim().strip_prefix("HID_ID="))?;
    let mut parts = id.split(':');
    let bus = u32::from_str_radix(parts.next()?, 16).ok()?;
    let vendor = u16::try_from(u32::from_str_radix(parts.next()?, 16).ok()?).ok()?;
    let product = u16::try_from(u32::from_str_radix(parts.next()?, 16).ok()?).ok()?;
    let bluetooth = match bus {
        3 => false,
        5 => true,
        _ => return None,
    };
    Some((family(vendor, product)?, product, bluetooth))
}

/// The USB input report: id 1, 64 bytes, for every family.
pub const INPUT_LEN: usize = 64;

impl Layout {
    pub fn output_id(self) -> u8 {
        match self {
            Self::DualSense => 2,
            Self::DualShock4 => 5,
        }
    }
    pub fn output_lens(self) -> RangeInclusive<usize> {
        match self {
            Self::DualSense => 48..=64,
            Self::DualShock4 => 32..=32,
        }
    }
    /// The USB feature reports a host device answers with: (id, length). Calibration
    /// first (laid out alike in DualSense 0x05 and DualShock 4 USB 0x02), then the address.
    pub fn features(self) -> &'static [(u8, usize)] {
        match self {
            Self::DualSense => &[(5, 41), (9, 20), (0x20, 64)],
            Self::DualShock4 => &[(2, 37), (0x12, 16), (0xa3, 49)],
        }
    }
    pub fn calibration_id(self) -> u8 {
        self.features()[0].0
    }
    /// The feature whose bytes 1..7 hold the pad's address, least significant byte first.
    pub fn address_id(self) -> u8 {
        self.features()[1].0
    }
    pub fn address(self, features: &BTreeMap<u8, Vec<u8>>) -> Option<&[u8]> {
        let id = self.address_id();
        let report = features.get(&id)?;
        if report.first() != Some(&id) {
            return None;
        }
        report.get(1..7)
    }
    /// The feature reports read from a physical pad on this bus.
    pub fn physical_features(self, bluetooth: bool) -> &'static [(u8, usize)] {
        match (self, bluetooth) {
            // Over Bluetooth calibration is 0x05 with a CRC; the address is the link's.
            (Self::DualShock4, true) => &[(5, 41), (0xa3, 49)],
            _ => self.features(),
        }
    }
    /// A complete USB output report of this layout.
    pub fn validate_output(self, report: &[u8]) -> Result<()> {
        ensure!(
            self.output_lens().contains(&report.len()) && report.first() == Some(&self.output_id()),
            "not a bounded USB output report of this controller"
        );
        Ok(())
    }
    /// The layout a well-formed USB output report belongs to.
    pub fn of_output(report: &[u8]) -> Option<Self> {
        [Self::DualSense, Self::DualShock4]
            .into_iter()
            .find(|layout| layout.validate_output(report).is_ok())
    }
    /// The validity masks saying which fields a validated output report updates.
    pub fn output_masks(self, report: &[u8]) -> [u8; 3] {
        match self {
            Self::DualSense => [report[1], report[2], report[39]],
            Self::DualShock4 => [report[1], report[2], 0],
        }
    }
    /// The byte of the USB input report holding PS (bit 0) and touchpad click (bit 1).
    pub fn ps_byte(self) -> usize {
        match self {
            Self::DualSense => 10,
            Self::DualShock4 => 7,
        }
    }
    /// Release only motors and triggers; lights and audio are left as the game set them.
    pub fn neutral_output(self) -> Vec<u8> {
        match self {
            Self::DualSense => {
                let mut report = vec![0; 48];
                report[0] = 2;
                report[1] = 0x0f;
                report[11] = 5;
                report[22] = 5;
                report
            }
            Self::DualShock4 => {
                let mut report = vec![0; 32];
                report[0] = 5;
                report[1] = 0x01; // motors only
                report
            }
        }
    }
    /// Centred sticks, no buttons, the hat released and no touch.
    pub fn neutral_input(self) -> [u8; INPUT_LEN] {
        let mut report = [0; INPUT_LEN];
        report[0] = 1;
        report[1..5].fill(128);
        match self {
            Self::DualSense => {
                report[8] = 8;
                report[32..43].fill(0x80);
            }
            Self::DualShock4 => {
                report[5] = 8;
                // One touch sample whose contacts are inactive: the driver reads only the
                // samples counted here, so a count of 0 would leave a held touch down.
                report[33] = 1;
                for contact in TOUCH_CONTACTS {
                    report[contact] = 0x80;
                }
            }
        }
        report
    }
    /// What a host device is given from a USB input report: touch only when the device's
    /// own touchpad node is isolated, never microphone or headset state.
    pub fn relay_input(self, report: &[u8], touch_isolated: bool) -> Vec<u8> {
        let mut data = report.to_vec();
        match self {
            Self::DualSense => {
                if !touch_isolated {
                    // Inactive contacts have bit 7 set.
                    data[32..43].fill(0x80);
                    data[10] &= !2;
                }
                // Microphone/audio control is outside this HID-only transport's scope.
                data[10] &= !4;
                // Byte 53 is the battery level and charge state and is forwarded. The
                // headset and microphone status around it is not part of this profile:
                // keep the driver's global headset-switch interface disconnected.
                data[50..53].fill(0);
                data[54..64].fill(0);
            }
            Self::DualShock4 => {
                if !touch_isolated {
                    data[33] = 1; // one sample, every contact inactive
                    for contact in TOUCH_CONTACTS {
                        data[contact] = 0x80;
                    }
                    data[7] &= !2; // touchpad click
                }
            }
        }
        data
    }
    /// The report with its face and shoulder buttons where a DualSense has them (bytes 8
    /// and 9; the bits are alike), for reading the client's own button combinations.
    pub fn buttons_view(self, report: &[u8]) -> std::borrow::Cow<'_, [u8]> {
        match self {
            Self::DualSense => report.into(),
            Self::DualShock4 => {
                let mut view = report.to_vec();
                if view.len() >= 10 {
                    view[8] = report[5];
                    view[9] = report[6];
                }
                view.into()
            }
        }
    }
    /// A full, CRC-checked Bluetooth input as the USB input report. Short reports (the
    /// pad's reduced mode) and corrupt ones are None.
    pub fn bt_input_to_usb(self, report: &[u8]) -> Option<[u8; INPUT_LEN]> {
        match self {
            Self::DualSense => crate::dualsense_bt::input_to_usb(report),
            Self::DualShock4 => {
                if report.len() != 78 || report[0] != 0x11 || !valid_crc(0xa1, report) {
                    return None;
                }
                // Bluetooth: id, 2 reserved, 32 common, touch count, 4 touch reports.
                // USB: id, 32 common, touch count, 3 touch reports, 3 reserved.
                let mut usb = [0; INPUT_LEN];
                usb[0] = 1;
                usb[1..61].copy_from_slice(&report[3..63]);
                usb[33] = usb[33].min(3);
                Some(usb)
            }
        }
    }
    /// A USB output report framed for Bluetooth. `seq` is the DualSense's 4-bit sequence.
    pub fn usb_output_to_bt(self, report: &[u8], seq: u8) -> Result<Vec<u8>> {
        match self {
            Self::DualSense => Ok(crate::dualsense_bt::output_to_bt(report, seq)?.to_vec()),
            Self::DualShock4 => {
                self.validate_output(report)?;
                let mut bt = vec![0; 78];
                // A HID report with CRC (0x80 | 0x40), then the ten common bytes.
                bt[..3].copy_from_slice(&[0x11, 0xc0, 0]);
                bt[3..13].copy_from_slice(&report[1..11]);
                let end = bt.len() - 4;
                let checksum = crc(0xa2, &bt[..end]).to_le_bytes();
                bt[end..].copy_from_slice(&checksum);
                Ok(bt)
            }
        }
    }
    /// The physical features read on Bluetooth as the USB ones. `address` is the link's
    /// address, most significant byte first, for a layout without an address feature there.
    pub fn bt_features_to_usb(
        self,
        features: BTreeMap<u8, Vec<u8>>,
        address: Option<[u8; 6]>,
    ) -> Result<BTreeMap<u8, Vec<u8>>> {
        match self {
            Self::DualSense => features
                .into_iter()
                .map(|(id, report)| Ok((id, crate::dualsense_bt::feature_to_usb(id, &report)?)))
                .collect(),
            Self::DualShock4 => {
                let calibration = features.get(&5).context("missing calibration")?;
                ensure!(
                    calibration.len() == 41 && calibration[0] == 5 && valid_crc(0xa3, calibration),
                    "invalid DualShock 4 Bluetooth calibration"
                );
                let mut usb = vec![2u8];
                usb.extend_from_slice(&calibration[1..37]);
                // Bluetooth orders the gyro ranges pitch+, yaw+, roll+, pitch-, yaw-, roll-;
                // USB pairs them: pitch+, pitch-, yaw+, yaw-, roll+, roll-.
                for (at, n) in [0, 3, 1, 4, 2, 5].into_iter().enumerate() {
                    usb[7 + 2 * at..9 + 2 * at].copy_from_slice(&calibration[7 + 2 * n..9 + 2 * n]);
                }
                let firmware = features.get(&0xa3).context("missing firmware report")?;
                ensure!(
                    firmware.len() == 49 && firmware[0] == 0xa3,
                    "invalid DualShock 4 firmware report"
                );
                let address = address.context("missing Bluetooth address")?;
                let mut pairing = vec![0u8; 16];
                pairing[0] = 0x12;
                for (byte, value) in pairing[1..7].iter_mut().zip(address.iter().rev()) {
                    *byte = *value;
                }
                Ok(BTreeMap::from([
                    (2, usb),
                    (0x12, pairing),
                    (0xa3, firmware.clone()),
                ]))
            }
        }
    }
    /// The USB descriptor a host device is made with when the pad is on Bluetooth.
    pub fn usb_descriptor(self) -> &'static [u8] {
        match self {
            Self::DualSense => DUALSENSE_USB_DESCRIPTOR,
            Self::DualShock4 => DUALSHOCK4_USB_DESCRIPTOR,
        }
    }
}

/// The contact bytes of the DualShock 4 USB input's three touch reports.
const TOUCH_CONTACTS: [usize; 6] = [35, 39, 44, 48, 53, 57];

fn valid_crc(prefix: u8, report: &[u8]) -> bool {
    let Some(end) = report.len().checked_sub(4) else {
        return false;
    };
    report[end..] == crc(prefix, &report[..end]).to_le_bytes()
}

/// A link address as `uniq` gives it, `aa:bb:cc:dd:ee:ff`, most significant byte first.
pub fn parse_address(text: &str) -> Option<[u8; 6]> {
    let mut address = [0u8; 6];
    let mut parts = text.trim().split(':');
    for byte in &mut address {
        let part = parts.next()?;
        if part.len() != 2 {
            return None;
        }
        *byte = u8::from_str_radix(part, 16).ok()?;
    }
    parts.next().is_none().then_some(address)
}

const DUALSENSE_USB_DESCRIPTOR: &[u8] =
    include_bytes!("../tests/fixtures/dualsense/usb-descriptor.bin");

/// A DualShock 4 USB descriptor written for MyGS: a gamepad application whose numbered
/// reports have the pad's sizes (input 1, output 5, features 0x02, 0x12, 0xa3) under vendor
/// usages, as `virtual_dualsense::synthetic_offer` does for the DualSense. The kernel driver
/// and SDL read these reports by id and size, not by usage.
// shortcut: stage 2a builds a typed virtual DualShock 4 with its own descriptor; use that
// one here once both are merged.
const DUALSHOCK4_USB_DESCRIPTOR: &[u8] = &[
    0x05, 1, 0x09, 5, 0xa1, 1, 0x06, 0, 0xff, 0x75, 8, //
    0x85, 1, 0x95, 63, 0x09, 1, 0x81, 2, //
    0x85, 5, 0x95, 31, 0x09, 1, 0x91, 2, //
    0x85, 2, 0x95, 36, 0x09, 1, 0xb1, 2, //
    0x85, 0x12, 0x95, 15, 0x09, 1, 0xb1, 2, //
    0x85, 0xa3, 0x95, 48, 0x09, 1, 0xb1, 2, //
    0xc0,
];

/// A raw offer must resolve to its own kind under the same rules as typed input
/// A plan naming DualSense keeps a DualSense or Edge raw, while a
/// Generic or Switch Pro plan, or any plan for a DualShock 4, plays typed.
pub fn raw_refused(
    plan: &[String],
    forced: Option<crate::arrival::EmulatorKind>,
    supported: &[crate::arrival::EmulatorKind],
    offer: &crate::rawhid::DualSenseHidOffer,
) -> bool {
    use crate::output::emulator_for;
    let Ok(family) = offer.family() else {
        return true;
    };
    let own = emulator_for(&[], None, &[], family.kind, true).ok();
    emulator_for(plan, forced, supported, family.kind, true).ok() != own
}

#[cfg(test)]
#[path = "raw_family_tests.rs"]
mod tests;
