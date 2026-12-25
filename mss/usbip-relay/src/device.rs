use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsbSpeed {
    Low,
    Full,
    High,
    Super,
}
impl UsbSpeed {
    /// The kernel's `enum usb_device_speed`.
    pub fn kernel_value(self) -> u32 {
        match self {
            Self::Low => 1,
            Self::Full => 2,
            Self::High => 3,
            // shortcut: SuperSpeed Plus is imported as SuperSpeed (older vhci refuses 6);
            // add a variant when a 10 Gbit device needs its full rate.
            Self::Super => 5,
        }
    }
    /// sysfs `speed`, in Mbit/s.
    fn from_sysfs(value: &str) -> Option<Self> {
        Some(match value {
            "1.5" => Self::Low,
            "12" => Self::Full,
            "480" => Self::High,
            "5000" | "10000" | "20000" => Self::Super,
            _ => return None,
        })
    }
}

/// Gamepads MyGS maps natively; they never go through USB forwarding.
// shortcut: a fixed list of the common pads, extend it when another natively mapped pad
// should be refused here too.
const CONTROLLERS: &[(u16, u16)] = &[
    (0x054c, 0x0ce6),
    (0x054c, 0x0df2),
    (0x054c, 0x05c4),
    (0x054c, 0x09cc),
    (0x045e, 0x028e),
    (0x045e, 0x02d1),
    (0x045e, 0x02dd),
    (0x045e, 0x02e3),
    (0x045e, 0x02ea),
    (0x045e, 0x0b00),
    (0x045e, 0x0b12),
    (0x057e, 0x2009),
];

/// One USB device as its own machine's sysfs describes it. The host treats these fields as
/// the device's claim: its owner decides from the name, and the kernels check the rest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbDevice {
    /// The kernel's bus id, `<bus>-<port>[.<port>...]`.
    pub bus_id: String,
    pub busnum: u16,
    pub devnum: u8,
    pub vendor: u16,
    pub product: u16,
    pub speed: UsbSpeed,
    /// `bDeviceClass`.
    pub class: u8,
    /// The product string, empty when the device has none.
    #[serde(default)]
    pub name: String,
}

pub(crate) fn bus_of(bus_id: &str) -> Result<u16> {
    let (bus, ports) = bus_id.split_once('-').context("invalid USB bus id")?;
    let number = |part: &str, max: usize| {
        !part.is_empty() && part.len() <= max && part.bytes().all(|b| b.is_ascii_digit())
    };
    ensure!(number(bus, 5), "invalid USB bus number");
    let bus: u16 = bus.parse()?;
    let ports: Vec<_> = ports.split('.').collect();
    ensure!(bus > 0 && ports.len() <= 7, "invalid USB bus id");
    for port in ports {
        ensure!(
            number(port, 3) && port.parse::<u8>()? > 0,
            "invalid USB port"
        );
    }
    Ok(bus)
}

impl UsbDevice {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            bus_of(&self.bus_id)? == self.busnum && (1..=127).contains(&self.devnum),
            "invalid USB device address"
        );
        ensure!(self.class != 9, "a USB hub cannot be forwarded");
        ensure!(
            !self.is_controller(),
            "controllers use the native controller path"
        );
        ensure!(
            self.name.chars().count() <= 64 && !self.name.chars().any(char::is_control),
            "invalid USB device name"
        );
        Ok(())
    }
    /// Checks what the host's kernel read from the attached device (sysfs `descriptors`: the
    /// device descriptor, then every configuration) against this claim, the one the owner
    /// allowed. A keyboard, mouse, disk or hub reaches the whole host and not only the game,
    /// so those are refused whatever was claimed.
    pub fn check_descriptors(&self, raw: &[u8]) -> Result<()> {
        ensure!(
            raw.len() >= 18 && raw[0] == 18 && raw[1] == 1,
            "malformed USB descriptors"
        );
        let id = |at: usize| u16::from_le_bytes([raw[at], raw[at + 1]]);
        ensure!(
            (id(8), id(10), raw[4]) == (self.vendor, self.product, self.class),
            "not the USB device the owner allowed"
        );
        let mut rest = &raw[18..];
        while !rest.is_empty() {
            let length = usize::from(rest[0]);
            ensure!(
                length >= 2 && length <= rest.len(),
                "malformed USB descriptors"
            );
            // An interface descriptor: its class at 5, its protocol at 7.
            if rest[1] == 4 {
                ensure!(length >= 9, "malformed USB descriptors");
                ensure!(rest[5] != 9, "a USB hub cannot be forwarded");
                ensure!(rest[5] != 8, "USB storage cannot be forwarded");
                ensure!(
                    !(rest[5] == 3 && matches!(rest[7], 1 | 2)),
                    "a keyboard or mouse cannot be forwarded"
                );
            }
            rest = &rest[length..];
        }
        Ok(())
    }
    pub fn is_controller(&self) -> bool {
        CONTROLLERS.contains(&(self.vendor, self.product))
    }
    /// What a person calls it.
    pub fn label(&self) -> &str {
        if self.name.is_empty() {
            "USB device"
        } else {
            &self.name
        }
    }
    /// The id both kernels use for it on the wire.
    pub fn devid(&self) -> u32 {
        (u32::from(self.busnum) << 16) | u32::from(self.devnum)
    }
    /// Reads `<devices>/<bus_id>` (`/sys/bus/usb/devices`).
    pub fn read(devices: &Path, bus_id: &str) -> Result<Self> {
        bus_of(bus_id)?;
        let dir = devices.join(bus_id);
        let text = |name: &str| -> Result<String> {
            Ok(std::fs::read_to_string(dir.join(name))
                .with_context(|| format!("USB device {bus_id} has no {name}"))?
                .trim()
                .to_owned())
        };
        let hex = |name: &str| -> Result<u16> { Ok(u16::from_str_radix(&text(name)?, 16)?) };
        let device = Self {
            bus_id: bus_id.to_owned(),
            busnum: text("busnum")?.parse()?,
            devnum: text("devnum")?.parse()?,
            vendor: hex("idVendor")?,
            product: hex("idProduct")?,
            speed: UsbSpeed::from_sysfs(&text("speed")?).context("unknown USB speed")?,
            class: hex("bDeviceClass")? as u8,
            name: text("product")
                .unwrap_or_default()
                .chars()
                .filter(|c| !c.is_control())
                .take(64)
                .collect(),
        };
        Ok(device)
    }
    /// Every device under `devices` that could be forwarded, by bus id.
    pub fn list(devices: &Path) -> Vec<Self> {
        let mut found: Vec<Self> = std::fs::read_dir(devices)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| Self::read(devices, entry.file_name().to_str()?).ok())
            .filter(|device| device.validate().is_ok())
            .collect();
        found.sort_by(|a, b| a.bus_id.cmp(&b.bus_id));
        found
    }
}

/// Whether an input device with these sysfs `capabilities/key` and `capabilities/rel` bitmaps
/// types or points on the host's desktop: a key below KEY_MACRO (letters, digits, Enter,
/// modifiers), Power or Sleep, a mouse or pen button, or relative X and Y motion. A HID
/// device declares these in its report descriptor, whatever its interface protocol says.
pub fn types_or_points(key: &str, rel: &str) -> bool {
    const WORD: usize = usize::BITS as usize;
    // The kernel prints the highest word first; an unreadable word counts as all set.
    let words = |map: &str| -> Vec<usize> {
        map.split_whitespace()
            .rev()
            .map(|word| usize::from_str_radix(word, 16).unwrap_or(usize::MAX))
            .collect()
    };
    let (key, rel) = (words(key), words(rel));
    let on = |map: &[usize], bit: usize| {
        map.get(bit / WORD)
            .is_some_and(|w| w >> (bit % WORD) & 1 == 1)
    };
    (1..112)
        .chain([116, 142])
        .chain(0x110..0x118)
        .chain(0x140..0x150)
        .any(|bit| on(&key, bit))
        || (on(&rel, 0) && on(&rel, 1))
}
