//! Bounded USB-shaped raw pad metadata and physical USB/Bluetooth hidraw I/O, for every
//! family of `raw_family`.
use crate::raw_family::{Layout, RawFamily};
use crate::*;
use anyhow::Context;
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::{Duration, Instant},
};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DualSenseHidOffer {
    pub session_id: String,
    pub vendor: u16,
    pub product: u16,
    pub usb_version: u16,
    pub descriptor: Vec<u8>,
    #[serde(deserialize_with = "deserialize_features")]
    pub features: BTreeMap<u8, Vec<u8>>,
}

// Internally tagged Action deserialization buffers JSON map keys as strings,
// bypassing serde_json's usual numeric-key conversion. Decode the existing
// string-key wire shape explicitly, without accepting aliases or duplicates.
fn deserialize_features<'de, D>(
    deserializer: D,
) -> std::result::Result<BTreeMap<u8, Vec<u8>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct Report(Vec<u8>);
    impl<'de> Deserialize<'de> for Report {
        fn deserialize<D: serde::Deserializer<'de>>(
            deserializer: D,
        ) -> std::result::Result<Self, D::Error> {
            struct Bytes;
            impl<'de> Visitor<'de> for Bytes {
                type Value = Report;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("a feature report of at most 64 bytes")
                }
                fn visit_seq<A: SeqAccess<'de>>(
                    self,
                    mut seq: A,
                ) -> std::result::Result<Report, A::Error> {
                    let mut bytes = Vec::new();
                    while let Some(byte) = seq.next_element::<u8>()? {
                        if bytes.len() == 64 {
                            return Err(de::Error::custom("feature report exceeds 64 bytes"));
                        }
                        bytes.push(byte);
                    }
                    Ok(Report(bytes))
                }
            }
            deserializer.deserialize_seq(Bytes)
        }
    }
    struct Features;
    impl<'de> Visitor<'de> for Features {
        type Value = BTreeMap<u8, Vec<u8>>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("at most three feature reports keyed by canonical decimal IDs 1..255")
        }
        fn visit_map<A: MapAccess<'de>>(
            self,
            mut map: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut features = BTreeMap::new();
            while let Some(key) = map.next_key::<String>()? {
                if features.len() == 3 {
                    return Err(de::Error::custom("too many cached feature reports"));
                }
                let id = key
                    .parse::<u8>()
                    .ok()
                    .filter(|id| {
                        *id != 0
                            && key.len() <= 3
                            && key.bytes().all(|b| b.is_ascii_digit())
                            && !key.starts_with('0')
                    })
                    .ok_or_else(|| de::Error::custom("invalid feature report ID"))?;
                if features.contains_key(&id) {
                    return Err(de::Error::custom("duplicate feature report ID"));
                }
                features.insert(id, map.next_value::<Report>()?.0);
            }
            Ok(features)
        }
    }
    deserializer.deserialize_map(Features)
}

impl std::fmt::Debug for DualSenseHidOffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let features: Vec<_> = self
            .features
            .iter()
            .map(|(id, data)| (*id, data.len()))
            .collect();
        f.debug_struct("DualSenseHidOffer")
            .field("vendor", &self.vendor)
            .field("product", &self.product)
            .field("descriptor_bytes", &self.descriptor.len())
            .field("feature_ids_and_lengths", &features)
            .finish()
    }
}
#[derive(Clone, Debug, Default)]
pub struct HidDescriptorSummary {
    pub input_bytes: usize,
    pub output_bytes: usize,
    pub feature_bytes: BTreeMap<u8, usize>,
}
#[derive(Clone, Copy, Default)]
struct Globals {
    page: u32,
    size: u32,
    count: u32,
    id: u8,
}
fn profile_page(page: u32) -> bool {
    matches!(page, 1 | 9 | 0xff00)
}
fn profile_usage(page: u32, id: u32) -> bool {
    match page {
        1 => matches!(id, 5 | 0x30..=0x35 | 0x39),
        9 => (1..=15).contains(&id),
        0xff00 => true,
        _ => false,
    }
}
fn profile_range(page: u32, min: u32, max: u32) -> bool {
    min <= max
        && match page {
            1 => {
                (min == 5 && max == 5)
                    || (min >= 0x30 && max <= 0x35)
                    || (min == 0x39 && max == 0x39)
            }
            9 => min >= 1 && max <= 15,
            0xff00 => true,
            _ => false,
        }
}
fn local_usage(value: u32, size: usize, page: u32) -> (u32, u32) {
    // Four-byte local usages carry their own page, including an explicit zero.
    (if size == 4 { value >> 16 } else { page }, value & 65535)
}
/// `validate_descriptor_for` a DualSense.
pub fn validate_descriptor(bytes: &[u8]) -> Result<HidDescriptorSummary> {
    validate_descriptor_for(bytes, Layout::DualSense)
}
/// Parse HID short items and accept the supported USB gamepad shape of `layout`.
/// Consumer/system controls, non-profile buttons and relative pointer fields are
/// forbidden even inside nested collections or extended/ranged local usages.
pub fn validate_descriptor_for(bytes: &[u8], layout: Layout) -> Result<HidDescriptorSummary> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= 4096,
        "HID descriptor exceeds budget"
    );
    let mut at = 0;
    let mut global = Globals::default();
    let mut stack = vec![];
    let mut usage = None;
    let mut usage_min = None;
    let mut depth = 0usize;
    let mut gamepad = false;
    let mut bits: BTreeMap<(u8, u8), usize> = BTreeMap::new();
    while at < bytes.len() {
        let prefix = bytes[at];
        at += 1;
        ensure!(prefix != 0xfe, "long HID items are not accepted");
        let size = match prefix & 3 {
            3 => 4,
            n => usize::from(n),
        };
        ensure!(at + size <= bytes.len(), "truncated HID item");
        let mut raw = [0u8; 4];
        raw[..size].copy_from_slice(&bytes[at..at + size]);
        at += size;
        let value = u32::from_le_bytes(raw);
        let kind = (prefix >> 2) & 3;
        let tag = prefix >> 4;
        match (kind, tag) {
            (1, 0) => {
                ensure!(
                    profile_page(value),
                    "HID usage page outside supported gamepad/vendor profile"
                );
                global.page = value;
            }
            (1, 7) => {
                ensure!(value <= 32, "HID report field too wide");
                global.size = value;
            }
            (1, 8) => {
                ensure!((1..=255).contains(&value), "invalid report ID");
                global.id = value as u8;
            }
            (1, 9) => {
                ensure!(value <= 4096, "HID report count too large");
                global.count = value;
            }
            (1, 10) => {
                ensure!(stack.len() < 8, "HID global stack too deep");
                stack.push(global);
            }
            (1, 11) => {
                global = stack.pop().context("HID global stack underflow")?;
            }
            (2, 0) => {
                let (page, id) = local_usage(value, size, global.page);
                ensure!(
                    profile_usage(page, id),
                    "HID usage outside supported gamepad/vendor profile"
                );
                usage = Some((page, id));
            }
            (2, 1) => {
                let (page, id) = local_usage(value, size, global.page);
                ensure!(
                    profile_usage(page, id),
                    "HID usage minimum outside supported profile"
                );
                usage_min = Some((page, id));
            }
            (2, 2) => {
                let (page, max) = local_usage(value, size, global.page);
                let (min_page, min) = usage_min
                    .take()
                    .context("HID usage maximum without minimum")?;
                ensure!(
                    page == min_page && profile_range(page, min, max),
                    "HID usage range outside supported profile"
                );
            }
            (0, 10) => {
                ensure!(depth < 16, "HID collection nesting too deep");
                if depth == 0 {
                    ensure!(
                        value == 1,
                        "top-level HID collection must be an application"
                    );
                    let (page, id) = usage.context("missing application usage")?;
                    ensure!(
                        (page == 1 && id == 5) || page == 0xff00,
                        "only gamepad/vendor applications accepted"
                    );
                    gamepad |= page == 1 && id == 5;
                }
                depth += 1;
                usage = None;
                usage_min = None;
            }
            (0, 12) => {
                ensure!(depth > 0, "HID collection underflow");
                depth -= 1;
                usage = None;
                usage_min = None;
            }
            (0, 8 | 9 | 11) => {
                ensure!(
                    profile_page(global.page),
                    "HID report has unsupported usage page"
                );
                ensure!(
                    tag != 8 || value & 4 == 0,
                    "USB gamepad input must be absolute, not a relative pointer"
                );
                ensure!(
                    depth > 0 && global.id != 0,
                    "report outside numbered collection"
                );
                let length = (global.size as usize)
                    .checked_mul(global.count as usize)
                    .context("HID report size overflow")?;
                let total = bits.entry((tag, global.id)).or_default();
                *total = total
                    .checked_add(length)
                    .context("HID report total overflow")?;
                ensure!(
                    *total <= 504,
                    "HID report exceeds64byte numbered report budget"
                );
                usage = None;
                usage_min = None;
            }
            _ => {}
        }
    }
    ensure!(
        depth == 0 && stack.is_empty() && gamepad,
        "unbalanced or missing gamepad descriptor"
    );
    let output_id = layout.output_id();
    ensure!(
        bits.keys().all(|&(kind, id)| kind == 11
            || (kind == 8 && id == 1)
            || (kind == 9 && id == output_id)),
        "unexpected input/output report ID"
    );
    let input = bits.get(&(8, 1)).copied().unwrap_or(0).div_ceil(8) + 1;
    let output = bits.get(&(9, output_id)).copied().unwrap_or(0).div_ceil(8) + 1;
    ensure!(
        input == raw_family::INPUT_LEN && layout.output_lens().contains(&output),
        "descriptor is not the supported USB report shape"
    );
    let feature_bytes = bits
        .into_iter()
        .filter_map(|((kind, id), bits)| (kind == 11).then_some((id, bits.div_ceil(8) + 1)))
        .collect();
    Ok(HidDescriptorSummary {
        input_bytes: input,
        output_bytes: output,
        feature_bytes,
    })
}
impl DualSenseHidOffer {
    /// The raw lane's family of this offer's identity.
    pub fn family(&self) -> Result<&'static RawFamily> {
        raw_family::family(self.vendor, self.product)
            .context("only a DualSense, DualSense Edge or DualShock 4 takes the raw lane")
    }
    pub fn layout(&self) -> Result<Layout> {
        Ok(self.family()?.layout)
    }
    /// The pad's address (least significant byte first), which identifies it on both buses.
    pub fn address(&self) -> Option<&[u8]> {
        self.layout().ok()?.address(&self.features)
    }
    pub fn identity_fingerprint(&self) -> Result<String> {
        use sha2::{Digest, Sha256};
        self.validate()?;
        let mut hash = Sha256::new();
        hash.update(self.vendor.to_be_bytes());
        hash.update(self.product.to_be_bytes());
        hash.update(self.usb_version.to_be_bytes());
        hash.update((self.descriptor.len() as u32).to_be_bytes());
        hash.update(&self.descriptor);
        for (id, data) in &self.features {
            hash.update([*id]);
            hash.update((data.len() as u32).to_be_bytes());
            hash.update(data);
        }
        Ok(hash
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    }
    pub fn validate(&self) -> Result<HidDescriptorSummary> {
        let layout = self.layout()?;
        ensure!(
            self.session_id.len() == 64 && self.session_id.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid native controller session"
        );
        let summary = validate_descriptor_for(&self.descriptor, layout)?;
        ensure!(
            self.features.len() == layout.features().len(),
            "exactly the calibrated cached feature reports required"
        );
        for &(id, length) in layout.features() {
            let report = self
                .features
                .get(&id)
                .context("required controller feature report missing")?;
            ensure!(
                report.len() == length
                    && report.first() == Some(&id)
                    && summary.feature_bytes.get(&id) == Some(&length),
                "feature report ID/length disagrees with descriptor"
            );
        }
        let calibration = &self.features[&layout.calibration_id()];
        let word =
            |at: usize| i32::from(i16::from_le_bytes([calibration[at], calibration[at + 1]]));
        ensure!(
            word(19) + word(21) > 0,
            "gyro calibration speed denominator is invalid"
        );
        for (plus, minus) in [(7, 9), (11, 13), (15, 17), (23, 25), (27, 29), (31, 33)] {
            ensure!(
                word(plus) > word(minus),
                "calibration range is empty or inverted"
            );
        }
        let mac = layout
            .address(&self.features)
            .context("controller address missing")?;
        ensure!(
            mac.iter().any(|&b| b != 0) && mac.iter().any(|&b| b != 255),
            "controller pairing identity is invalid"
        );
        Ok(summary)
    }
}
pub fn validate_raw_input(report: &[u8]) -> Result<()> {
    ensure!(
        report.len() == 64 && report[0] == 1,
        "only complete USB input report01 is accepted"
    );
    Ok(())
}
/// A bounded USB output report of any raw family (DualSense 02, DualShock 4 05).
pub fn validate_raw_output(report: &[u8]) -> Result<()> {
    ensure!(
        Layout::of_output(report).is_some(),
        "only bounded USB output reports accepted"
    );
    Ok(())
}
/// The validity masks of a validated output report say which fields it updates.
fn output_masks(report: &[u8]) -> [u8; 3] {
    Layout::of_output(report).map_or([0; 3], |layout| layout.output_masks(report))
}
/// `newer` updates every field `older` does, so `older` no longer matters.
pub fn output_covers(newer: &[u8], older: &[u8]) -> bool {
    std::iter::zip(output_masks(newer), output_masks(older)).all(|(n, o)| n & o == o)
}
/// The two reports update at least one common field.
pub fn output_overlaps(a: &[u8], b: &[u8]) -> bool {
    std::iter::zip(output_masks(a), output_masks(b)).any(|(a, b)| a & b != 0)
}
/// Physical transport only; relayed reports always use the USB report layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DualSenseBus {
    Usb,
    Bluetooth,
}

/// A physical pad of the raw lane: its family, product and bus.
pub type PhysicalPad = (&'static RawFamily, u16, DualSenseBus);

fn physical_pad(sys: &Path, uevent: &str) -> Result<PhysicalPad> {
    ensure!(
        !sys.to_string_lossy().contains("/virtual/"),
        "physical capture cannot select a virtual relay device"
    );
    let (family, product, bluetooth) =
        raw_family::uevent_pad(uevent).context("not a physical USB/Bluetooth raw-lane pad")?;
    let bus = if bluetooth {
        DualSenseBus::Bluetooth
    } else {
        DualSenseBus::Usb
    };
    Ok((family, product, bus))
}

const USB_VERSION: u16 = 0x0100;

/// The offer of a physical pad; one on Bluetooth is converted to its USB form. `address`
/// is the Bluetooth link's address, for a family that has no address feature there.
fn offer_from_physical(
    session_id: String,
    (family, product, bus): PhysicalPad,
    mut usb_version: u16,
    mut descriptor: Vec<u8>,
    mut features: BTreeMap<u8, Vec<u8>>,
    address: Option<[u8; 6]>,
) -> Result<DualSenseHidOffer> {
    if bus == DualSenseBus::Bluetooth {
        features = family.layout.bt_features_to_usb(features, address)?;
    }
    // shortcut: a DualShock 4's own USB descriptor was never captured here and may use
    // vendor pages the validator refuses, so it always gets the MyGS-written one; check a
    // recorded descriptor once a pad is at hand.
    if bus == DualSenseBus::Bluetooth || family.layout == Layout::DualShock4 {
        descriptor = family.layout.usb_descriptor().to_vec();
        usb_version = USB_VERSION;
    }
    let offer = DualSenseHidOffer {
        session_id,
        vendor: family.vendor,
        product,
        usb_version,
        descriptor,
        features,
    };
    offer.validate()?;
    Ok(offer)
}

/// Refuse virtual nodes and identify an explicit physical raw-lane pad's hidraw path.
pub fn physical_pad_path(path: &Path) -> Result<PhysicalPad> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("invalid hidraw path")?;
    ensure!(
        path.parent() == Some(Path::new("/dev"))
            && name
                .strip_prefix("hidraw")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())),
        "explicit/dev/hidrawN required"
    );
    let sys = std::fs::canonicalize(format!("/sys/class/hidraw/{name}/device"))?;
    let uevent = std::fs::read_to_string(sys.join("uevent"))?;
    physical_pad(&sys, &uevent)
}
pub const MAX_USB_INPUT_DRAIN: usize = 256;
/// Bounded full-report queue for hidraw. Callers supply a nonblocking reader.
/// A saturated backlog is discarded until drained, never forwarded as current input.
pub struct UsbInputQueue<R> {
    reader: R,
    discarding: bool,
    bus: DualSenseBus,
    layout: Layout,
    invalid_reports: u64,
    invalid_since: Option<Instant>,
}
type TimedReport = (Vec<u8>, Instant);

impl<R: Read> UsbInputQueue<R> {
    pub fn new(reader: R) -> Self {
        Self::for_bus(reader, DualSenseBus::Usb)
    }
    /// Bluetooth packets are verified and normalized before entering the queue.
    pub fn for_bus(reader: R, bus: DualSenseBus) -> Self {
        Self::for_pad(reader, bus, Layout::DualSense)
    }
    pub fn for_pad(reader: R, bus: DualSenseBus, layout: Layout) -> Self {
        Self {
            reader,
            discarding: false,
            bus,
            layout,
            invalid_reports: 0,
            invalid_since: None,
        }
    }
    /// Cumulative malformed Bluetooth packet count, including short/CRC failures.
    pub fn invalid_reports(&self) -> u64 {
        self.invalid_reports
    }
    fn check_invalid_run(&self, now: Instant) -> Result<()> {
        ensure!(
            !self.invalid_since.is_some_and(|since| now.saturating_duration_since(since) >= Duration::from_secs(1)),
            "native controller lost link: no valid Bluetooth input for one second"
        );
        Ok(())
    }
    fn drain(&mut self, mut now: impl FnMut() -> Instant) -> Result<(Option<TimedReport>, bool)> {
        let mut latest: Option<TimedReport> = None;
        for _ in 0..MAX_USB_INPUT_DRAIN {
            // One extra Bluetooth byte distinguishes an oversized packet from a
            // valid 78-byte prefix. USB retains its existing 64-byte read shape.
            let mut report = [0u8; 79];
            let capacity = if self.bus == DualSenseBus::Usb {
                64
            } else {
                79
            };
            let count = match self.reader.read(&mut report[..capacity]) {
                Ok(0) => bail!("native controller disconnected"),
                Ok(count) => count,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    self.check_invalid_run(now())?;
                    return Ok((latest, false));
                }
                Err(error) => return Err(error.into()),
            };
            let read_at = now();
            let usb = match self.bus {
                DualSenseBus::Usb => {
                    validate_raw_input(&report[..count])?;
                    report[..64].try_into().expect("validated input length")
                }
                DualSenseBus::Bluetooth => {
                    let Some(usb) = self.layout.bt_input_to_usb(&report[..count]) else {
                        self.invalid_reports = self.invalid_reports.saturating_add(1);
                        let time = now();
                        self.invalid_since.get_or_insert(time);
                        self.check_invalid_run(time)?;
                        continue;
                    };
                    validate_raw_input(&usb)?;
                    self.invalid_since = None;
                    usb
                }
            };
            if let Some((latest, at)) = &mut latest {
                latest.copy_from_slice(&usb);
                *at = read_at;
            } else {
                latest = Some((usb.to_vec(), read_at));
            }
        }
        Ok((None, true))
    }
    pub fn discard_pending(&mut self) -> Result<()> {
        let (_, saturated) = self.drain(Instant::now)?;
        self.discarding = saturated;
        Ok(())
    }
    pub fn latest(&mut self) -> Result<Option<Vec<u8>>> {
        Ok(self
            .latest_with_clock(Instant::now)?
            .map(|(bytes, _)| bytes))
    }
    fn latest_with_clock(&mut self, now: impl FnMut() -> Instant) -> Result<Option<TimedReport>> {
        let (latest, saturated) = self.drain(now)?;
        if saturated {
            self.discarding = true;
            return Ok(None);
        }
        if self.discarding {
            self.discarding = false;
            return Ok(None);
        }
        Ok(latest)
    }
}
pub struct RawDualSenseReader {
    queue: UsbInputQueue<File>,
    pub offer: DualSenseHidOffer,
}
impl RawDualSenseReader {
    pub fn open(path: &Path, session_id: String) -> Result<Self> {
        let pad @ (family, product, bus) = physical_pad_path(path)?;
        let api = hidapi::HidApi::new()?;
        let device = api.open_path(&std::ffi::CString::new(
            path.as_os_str().as_encoded_bytes(),
        )?)?;
        let info = device.get_device_info()?;
        ensure!(
            info.vendor_id() == family.vendor
                && info.product_id() == product
                && matches!(
                    (bus, info.bus_type()),
                    (DualSenseBus::Usb, hidapi::BusType::Usb)
                        | (DualSenseBus::Bluetooth, hidapi::BusType::Bluetooth)
                ),
            "hidraw identity changed"
        );
        let mut descriptor = vec![0u8; 4096];
        let count = device.get_report_descriptor(&mut descriptor)?;
        ensure!(
            count > 0 && count <= descriptor.len(),
            "invalid physical descriptor length"
        );
        descriptor.truncate(count);
        let mut features = BTreeMap::new();
        let bluetooth = bus == DualSenseBus::Bluetooth;
        for &(id, length) in family.layout.physical_features(bluetooth) {
            let mut data = vec![0; length];
            data[0] = id;
            let count = device.get_feature_report(&mut data)?;
            ensure!(count == length, "incomplete physical feature report");
            features.insert(id, data);
        }
        let address = info.serial_number().and_then(raw_family::parse_address);
        let offer = offer_from_physical(
            session_id,
            pad,
            info.release_number(),
            descriptor,
            features,
            address,
        )?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NONBLOCK)
            .open(path)?;
        Ok(Self {
            queue: UsbInputQueue::for_pad(file, bus, family.layout),
            offer,
        })
    }
    pub fn bus(&self) -> DualSenseBus {
        self.queue.bus
    }
    pub fn invalid_reports(&self) -> u64 {
        self.queue.invalid_reports()
    }
    pub fn discard_pending_input(&mut self) -> Result<()> {
        self.queue.discard_pending()
    }
    pub fn drain_latest_input(&mut self) -> Result<Option<Vec<u8>>> {
        self.queue.latest()
    }
    pub fn drain_latest_timed_input(&mut self) -> Result<Option<(Vec<u8>, Instant)>> {
        self.queue.latest_with_clock(Instant::now)
    }
}

/// A DualSense's neutral output (`Layout::neutral_output`).
pub fn neutral_output_report() -> Vec<u8> {
    Layout::DualSense.neutral_output()
}

/// A DualSense's neutral input (`Layout::neutral_input`).
pub fn neutral_input_report() -> [u8; 64] {
    Layout::DualSense.neutral_input()
}

/// State framing and sequencing belong to the writer that owns the physical fd.
struct PhysicalOutput<W> {
    writer: W,
    bus: DualSenseBus,
    layout: Layout,
    sequence: u8,
}

impl<W: Write> PhysicalOutput<W> {
    #[cfg(test)]
    fn new(writer: W, bus: DualSenseBus) -> Self {
        Self::for_pad(writer, bus, Layout::DualSense)
    }
    fn for_pad(writer: W, bus: DualSenseBus, layout: Layout) -> Self {
        Self {
            writer,
            bus,
            layout,
            sequence: 0,
        }
    }

    fn write_packet(&mut self, packet: &[u8]) -> Result<()> {
        // hidraw interprets each write as a new report, including its first byte.
        loop {
            match self.writer.write(packet) {
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                result => ensure!(result? == packet.len(), "short physical HID report write"),
            }
            return Ok(());
        }
    }

    fn write_report(&mut self, report: &[u8]) -> Result<()> {
        if self.bus == DualSenseBus::Usb {
            self.layout.validate_output(report)?;
            return self.write_packet(report);
        }

        if report.first() == Some(&self.layout.output_id()) {
            let packet = self.layout.usb_output_to_bt(report, self.sequence)?;
            self.write_packet(&packet)?;
        } else {
            ensure!(
                self.layout == Layout::DualSense,
                "audio is only for a DualSense"
            );
            crate::dualsense_bt::validate_audio_report(report)?;
            let mut packet = report.to_vec();
            packet[1] = self.sequence << 4;
            let end = packet.len() - 4;
            let checksum = crate::dualsense_bt::crc(0xa2, &packet[..end]).to_le_bytes();
            packet[end..].copy_from_slice(&checksum);
            self.write_packet(&packet)?;
        }
        self.sequence = (self.sequence + 1) & 15;
        Ok(())
    }
}

/// The family and bus of the pad whose whole offer matched `expected_identity`, taken from
/// that verified probe, never from the sysfs read before the open (`sysfs`), which must agree.
fn verified_pad(
    expected_identity: &str,
    offer: &DualSenseHidOffer,
    bus: DualSenseBus,
    sysfs: (&'static RawFamily, DualSenseBus),
) -> Result<(&'static RawFamily, DualSenseBus)> {
    ensure!(
        offer.identity_fingerprint()? == expected_identity,
        "physical controller identity changed"
    );
    let family = offer.family()?;
    ensure!(
        sysfs == (family, bus),
        "physical controller changed during verification"
    );
    Ok((family, bus))
}

/// One verified physical fd, never reopened after activation. Metadata checks ensure
/// feature verification did not race a different node being recreated at the path.
pub struct VerifiedUsbOutput {
    output: PhysicalOutput<File>,
    audio: bool,
}
impl VerifiedUsbOutput {
    /// The pad at `path`, whatever its family, only while its whole offer still has
    /// `expected_identity` (`identity_fingerprint`).
    pub fn open(path: &Path, expected_identity: &str) -> Result<Self> {
        let (family, _, bus) = physical_pad_path(path)?;
        ensure!(
            expected_identity.len() == 64
                && expected_identity.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid expected controller identity"
        );
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(nix::libc::O_NONBLOCK | nix::libc::O_NOFOLLOW)
            .open(path)?;
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        let opened = file.metadata()?;
        ensure!(
            opened.file_type().is_char_device(),
            "controller fd is not a character device"
        );
        let probe = RawDualSenseReader::open(path, "ab".repeat(32))?;
        let (family, bus) =
            verified_pad(expected_identity, &probe.offer, probe.bus(), (family, bus))?;
        let current = std::fs::symlink_metadata(path)?;
        ensure!(
            current.ino() == opened.ino()
                && current.dev() == opened.dev()
                && current.rdev() == opened.rdev(),
            "physical device node changed during verification"
        );
        drop(probe);
        Ok(Self {
            output: PhysicalOutput::for_pad(file, bus, family.layout),
            audio: family.audio() && bus == DualSenseBus::Bluetooth,
        })
    }
}
impl crate::report_guard::HidReportSink for VerifiedUsbOutput {
    fn supports_audio(&self) -> bool {
        self.audio
    }
    fn layout(&self) -> Layout {
        self.output.layout
    }
    fn write_report(&mut self, report: &[u8]) -> Result<()> {
        self.output.write_report(report)
    }
}

#[cfg(test)]
#[path = "rawhid_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "raw_output_tests.rs"]
mod raw_output_tests;
