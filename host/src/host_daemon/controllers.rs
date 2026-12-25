//! `GET /mygs/v1/controllers`: the physical game controllers connected to this host, for its
//! own app and for paired devices. Read from sysfs only, so listing opens no controller and
//! a controller sends nothing. A device gets a name, a family, the connection and the
//! battery; never a path, a serial or a kernel node. Controllers MyGS or another program
//! emulates (uhid, uinput) are left out.
use super::wire::WireReply;
use super::{Shared, blocking};
use crate::feature::TrustedClient;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const PATH: &str = "/mygs/v1/controllers";

const BUS_USB: u16 = 0x03;
const BUS_BLUETOOTH: u16 = 0x05;
/// `BTN_JOYSTICK` and `BTN_SOUTH`: an input device with either is a game controller.
const BTN_JOYSTICK: usize = 0x120;
const BTN_SOUTH: usize = 0x130;

/// One connected controller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pad {
    /// Its input device number: stable while it stays connected.
    pub id: String,
    pub name: String,
    pub family: &'static str,
    pub bluetooth: bool,
    pub battery: Option<u8>,
    pub charging: bool,
    /// Its evdev node name (`event12`), for the test helper; never sent to a device.
    pub event: Option<String>,
    /// Its hidraw node name (`hidraw3`) when it is a HID device; never sent to a device.
    pub hidraw: Option<String>,
}

/// The drawing and button names the app uses for a controller (`PadFamily` in the app).
pub fn family(vendor: u16, product: u16, name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    match (vendor, product) {
        (0x054c, 0x0df2) => "dualsense_edge",
        (0x054c, 0x0ce6) => "dualsense",
        (0x054c, 0x05c4 | 0x09cc | 0x0ba0) => "dualshock4",
        (0x057e, 0x2009) => "switch_pro",
        (0x28de, _) => "steam",
        (0x045e, 0x028e | 0x028f | 0x0291 | 0x02a1 | 0x0719) => "xbox_360",
        (0x045e, 0x02d1 | 0x02dd | 0x02e0 | 0x02e3 | 0x02ea | 0x02fd | 0x0b00 | 0x0b05) => {
            "xbox_one"
        }
        (0x045e, _) => "xbox_series",
        // The Saitake STK-7011 phone controller reports as "Gamepad GC-Pad".
        _ if lower.contains("gc-pad") => "saitake_7011",
        _ if lower.contains("360") => "xbox_360",
        _ if lower.contains("xbox") || lower.contains("x-box") => "xbox_series",
        _ => "generic",
    }
}

fn read_trim(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
}
fn hex(path: &Path) -> Option<u16> {
    u16::from_str_radix(&read_trim(path)?, 16).ok()
}
/// Whether `bit` is set in a sysfs capability bitmap (64-bit hex words, highest first).
fn has_bit(bitmap: &str, bit: usize) -> bool {
    let words: Vec<&str> = bitmap.split_whitespace().collect();
    let Some(index) = words.len().checked_sub(1 + bit / 64) else {
        return false;
    };
    u64::from_str_radix(words[index], 16).is_ok_and(|word| word >> (bit % 64) & 1 == 1)
}

/// Battery percent and charging from the controller's own power supply, if it has one.
fn battery(device: &Path) -> (Option<u8>, bool) {
    let Ok(entries) = std::fs::read_dir(device.join("device/power_supply")) else {
        return (None, false);
    };
    for entry in entries.flatten() {
        let supply = entry.path();
        let Some(capacity) = read_trim(&supply.join("capacity")).and_then(|c| c.parse::<u8>().ok())
        else {
            continue;
        };
        let charging = read_trim(&supply.join("status")).is_some_and(|s| s == "Charging");
        return (Some(capacity.min(100)), charging);
    }
    (None, false)
}

/// The controllers under `sys` (`/sys`), in input-number order.
pub fn pads(sys: &Path) -> Vec<Pad> {
    let Ok(entries) = std::fs::read_dir(sys.join("class/input")) else {
        return Vec::new();
    };
    let mut found: Vec<(u32, Pad)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let number: u32 = name.strip_prefix("input")?.parse().ok()?;
            let device = entry.path();
            // An emulated controller lives under /sys/devices/virtual.
            let real = std::fs::canonicalize(&device).ok()?;
            if real.components().any(|c| c.as_os_str() == "virtual") {
                return None;
            }
            let keys = read_trim(&device.join("capabilities/key"))?;
            if !has_bit(&keys, BTN_SOUTH) && !has_bit(&keys, BTN_JOYSTICK) {
                return None;
            }
            // Sticks or a D-pad: a keyboard with a stray button bit is not a controller.
            let abs = read_trim(&device.join("capabilities/abs"))?;
            if !has_bit(&abs, 0) {
                return None;
            }
            let label = read_trim(&device.join("name"))?;
            let vendor = hex(&device.join("id/vendor")).unwrap_or(0);
            let product = hex(&device.join("id/product")).unwrap_or(0);
            let bus = hex(&device.join("id/bustype")).unwrap_or(BUS_USB);
            let event = std::fs::read_dir(&device).ok()?.flatten().find_map(|e| {
                e.file_name()
                    .into_string()
                    .ok()
                    .filter(|n| n.starts_with("event"))
            });
            let hidraw = std::fs::read_dir(device.join("device/hidraw"))
                .ok()
                .and_then(|entries| {
                    entries.flatten().find_map(|e| {
                        e.file_name()
                            .into_string()
                            .ok()
                            .filter(|n| n.starts_with("hidraw"))
                    })
                });
            let (battery, charging) = battery(&device);
            Some((
                number,
                Pad {
                    id: number.to_string(),
                    family: family(vendor, product, &label),
                    name: label.chars().take(96).collect(),
                    bluetooth: bus == BUS_BLUETOOTH,
                    battery,
                    charging,
                    event,
                    hidraw,
                },
            ))
        })
        .collect();
    found.sort_by_key(|(number, _)| *number);
    found.into_iter().map(|(_, pad)| pad).collect()
}

/// What the app and a paired device read. `playing` names what holds the controllers now.
pub fn present(pads: &[Pad], playing: Option<&str>) -> Value {
    json!({
        "pads": pads.iter().map(|pad| json!({
            "id": pad.id,
            "name": pad.name,
            "family": pad.family,
            "connection": if pad.bluetooth { "bluetooth" } else { "usb" },
            "battery": pad.battery,
            "charging": pad.charging,
            "playing": playing,
        })).collect::<Vec<_>>(),
    })
}

/// The game this host runs now, or that this device's controllers have joined elsewhere:
/// while either holds, every controller here is in play.
pub(super) async fn playing(shared: &Arc<Shared>) -> Option<String> {
    let roster = shared.hosting.view().native["controller_roster"].clone();
    if roster["instance"].is_string() {
        let title = match roster["game"].as_str() {
            Some(id) => shared.library.metrics_game(id).await.map(|(_, name)| name),
            None => None,
        };
        return Some(title.unwrap_or_else(|| "a game".into()));
    }
    // Joined to a game elsewhere: the join names that host by the app's profile id, which
    // is never shown or sent to a paired device.
    (shared.controller_join.status().state != super::controller_join::Phase::Idle)
        .then(|| "a game".into())
}

/// Whether the caller may read: this host's own app (no client) or a device still paired.
pub(super) async fn paired(shared: &Arc<Shared>, client: Option<&TrustedClient>) -> bool {
    let Some(client) = client else {
        return true;
    };
    let native = shared.paths.native.clone();
    let id = client.id.to_ascii_lowercase();
    blocking(move || super::client_updates::paired(&native, &id)).await
}

pub(super) fn sys_root() -> PathBuf {
    "/sys".into()
}

pub(super) async fn route(
    shared: &Arc<Shared>,
    method: &str,
    client: Option<&TrustedClient>,
) -> WireReply {
    if method != "GET" {
        return WireReply::error(405, "method-not-allowed");
    }
    if !paired(shared, client).await {
        return WireReply::error(403, "not-paired");
    }
    let list = blocking(|| pads(&sys_root())).await;
    let playing = playing(shared).await;
    WireReply::json(200, &present(&list, playing.as_deref()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A fake `/sys` with one input device under `devices/<bus>` linked from `class/input`.
    fn device(sys: &Path, number: u32, bus: &str, files: &[(&str, &str)]) -> PathBuf {
        let real = sys.join(format!("devices/{bus}/hid{number}/input/input{number}"));
        fs::create_dir_all(real.join("capabilities")).unwrap();
        fs::create_dir_all(real.join("id")).unwrap();
        fs::create_dir_all(real.join(format!("event{}", number + 1))).unwrap();
        for (name, text) in files {
            fs::write(real.join(name), text).unwrap();
        }
        fs::create_dir_all(sys.join("class/input")).unwrap();
        std::os::unix::fs::symlink(&real, sys.join(format!("class/input/input{number}"))).unwrap();
        // `device` points at the HID device, where the power supply hangs.
        std::os::unix::fs::symlink(real.join("../.."), real.join("device")).unwrap();
        real
    }
    const PAD_KEYS: &str = "7fdb000000000000 0 0 0 0";

    #[test]
    fn lists_a_real_controller_with_its_battery_and_skips_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let sys = dir.path();
        let pad = device(
            sys,
            7,
            "pci/usb1",
            &[
                (
                    "name",
                    "Sony Interactive Entertainment DualSense Wireless Controller\n",
                ),
                ("capabilities/key", PAD_KEYS),
                ("capabilities/abs", "3003f"),
                ("id/vendor", "054c"),
                ("id/product", "0ce6"),
                ("id/bustype", "0003"),
            ],
        );
        let supply = pad.join("../../power_supply/ps-controller-battery");
        fs::create_dir_all(&supply).unwrap();
        fs::write(supply.join("capacity"), "85\n").unwrap();
        fs::write(supply.join("status"), "Charging\n").unwrap();
        fs::create_dir_all(pad.join("../../hidraw/hidraw3")).unwrap();
        // Its motion sensors: no buttons.
        device(
            sys,
            8,
            "pci/usb1",
            &[
                ("name", "Motion Sensors"),
                ("capabilities/key", "0"),
                ("capabilities/abs", "3f"),
            ],
        );
        // An emulated controller.
        device(
            sys,
            9,
            "virtual/misc/uhid",
            &[
                ("name", "Xbox Wireless Controller"),
                ("capabilities/key", PAD_KEYS),
                ("capabilities/abs", "3003f"),
                ("id/vendor", "045e"),
                ("id/product", "0b13"),
                ("id/bustype", "0005"),
            ],
        );
        let list = pads(sys);
        assert_eq!(
            list,
            vec![Pad {
                id: "7".into(),
                name: "Sony Interactive Entertainment DualSense Wireless Controller".into(),
                family: "dualsense",
                bluetooth: false,
                battery: Some(85),
                charging: true,
                event: Some("event8".into()),
                hidraw: Some("hidraw3".into()),
            }]
        );
        let shown = present(&list, Some("Tricky Towers"));
        assert_eq!(shown["pads"][0]["connection"], "usb");
        assert_eq!(shown["pads"][0]["playing"], "Tricky Towers");
        // No path, node or serial reaches a device.
        assert!(!shown.to_string().contains("event"));
        assert!(!shown.to_string().contains("hidraw"));
    }

    #[test]
    fn families_follow_vendor_product_and_name() {
        assert_eq!(family(0x054c, 0x0df2, ""), "dualsense_edge");
        assert_eq!(family(0x054c, 0x09cc, "Wireless Controller"), "dualshock4");
        assert_eq!(
            family(0x057e, 0x2009, "Nintendo Switch Pro Controller"),
            "switch_pro"
        );
        assert_eq!(
            family(0x045e, 0x028e, "Microsoft X-Box 360 pad"),
            "xbox_360"
        );
        assert_eq!(family(0x045e, 0x02ea, ""), "xbox_one");
        assert_eq!(family(0x045e, 0x0b13, ""), "xbox_series");
        assert_eq!(family(0x057e, 0x2009, "Pro Controller"), "switch_pro");
        assert_eq!(family(0x1234, 0x0001, "Gamepad GC-Pad"), "saitake_7011");
        assert_eq!(family(0x1234, 0x0001, "Some Pad"), "generic");
    }

    #[test]
    fn capability_bits_read_from_the_highest_word_first() {
        assert!(has_bit(PAD_KEYS, BTN_SOUTH));
        assert!(!has_bit(PAD_KEYS, BTN_JOYSTICK));
        assert!(!has_bit("0", BTN_SOUTH));
        assert!(has_bit("3003f", 0));
    }
}
