//! `hosting.devices`: the graphics adapters (with the GPU choice for a stream) and audio outputs this host can offer for
//! `hosting.adapter` and `hosting.local_audio_sink`. Read-only; a source that fails gives an
//! empty list. An adapter id is its render node (the value the encoder takes); a sink id is
//! its PipeWire or Pulse name.
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
}

/// Where the adapters are read from; tests point these at a fake tree.
pub struct Roots {
    pub dev_dri: PathBuf,
    pub sys: PathBuf,
    pub proc: PathBuf,
}

impl Roots {
    pub fn system() -> Self {
        Self {
            dev_dri: "/dev/dri".into(),
            sys: "/sys".into(),
            proc: "/proc".into(),
        }
    }
}

fn read_trim(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
}

fn uevent(text: &str, key: &str) -> Option<String> {
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
        .map(str::to_owned)
}

/// `Model:` from `/proc/driver/nvidia/gpus/<pci>/information`.
fn nvidia_model(information: &str) -> Option<String> {
    information
        .lines()
        .find_map(|l| l.strip_prefix("Model:"))
        .map(|m| m.trim().to_owned())
        .filter(|m| !m.is_empty())
}

/// A render node with its PCI identity, for choosing the GPU a streamed game renders and
/// encodes on. `vendor`/`device` are 0 when the kernel does not say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gpu {
    pub node: String,
    pub name: String,
    pub vendor: u16,
    pub device: u16,
    /// PCI slot, `0000:01:00.0`.
    pub slot: String,
    /// amdgpu `mem_info_vram_total`, 0 elsewhere.
    pub vram: u64,
}

impl Gpu {
    pub fn is_nvidia(&self) -> bool {
        self.vendor == 0x10de
    }

    /// `vendor:device` for gamescope `--prefer-vk-device`.
    pub fn vk_device(&self) -> Option<String> {
        (self.vendor != 0).then(|| format!("{:04x}:{:04x}", self.vendor, self.device))
    }

    /// Discrete cards rank above integrated ones: NVIDIA, then AMD or an Intel card off the
    /// root bus (Arc), then the Intel iGPU on bus 00; more VRAM breaks an AMD APU plus dGPU tie.
    /// shortcut: vendor and bus heuristics, not a driver query; revisit with a two-GPU report.
    fn rank(&self) -> (u8, u64) {
        let root_bus = self.slot.split(':').nth(1) == Some("00");
        let class = match self.vendor {
            0x10de => 3,
            0x1002 => 2,
            0x8086 if !root_bus => 2,
            0x8086 => 1,
            _ => 0,
        };
        (class, self.vram)
    }
}

fn driver_name(driver: &str, vram: u64) -> String {
    const GIB: u64 = 1 << 30;
    match vram {
        0 => format!("{driver} graphics"),
        v if v >= GIB => format!("{driver} graphics, {} GB", (v + GIB / 2) / GIB),
        v => format!("{driver} graphics, {} MB", v >> 20),
    }
}

fn hex_id(path: &Path) -> u16 {
    read_trim(path)
        .and_then(|t| u16::from_str_radix(t.trim_start_matches("0x"), 16).ok())
        .unwrap_or(0)
}

/// One entry per render node, named from the card's product name, the NVIDIA driver's model,
/// or its kernel driver.
pub fn gpus(roots: &Roots) -> Vec<Gpu> {
    let Ok(entries) = std::fs::read_dir(&roots.dev_dri) else {
        return Vec::new();
    };
    let mut nodes: Vec<String> = entries
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| {
            n.strip_prefix("renderD")
                .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
        })
        .collect();
    nodes.sort();
    nodes
        .into_iter()
        .map(|node| {
            let dev = roots.sys.join("class/drm").join(&node).join("device");
            let events = read_trim(&dev.join("uevent")).unwrap_or_default();
            let slot = uevent(&events, "PCI_SLOT_NAME")
                .unwrap_or_default()
                .to_lowercase();
            let vram: u64 = read_trim(&dev.join("mem_info_vram_total"))
                .and_then(|t| t.parse().ok())
                .unwrap_or(0);
            let name = read_trim(&dev.join("product_name"))
                .or_else(|| {
                    nvidia_model(&read_trim(
                        &roots
                            .proc
                            .join("driver/nvidia/gpus")
                            .join(&slot)
                            .join("information"),
                    )?)
                })
                // amdgpu has no product name in sysfs: the memory size tells an APU from a card.
                .or_else(|| uevent(&events, "DRIVER").map(|d| driver_name(&d, vram)))
                .unwrap_or_else(|| node.clone());
            Gpu {
                node: roots.dev_dri.join(&node).to_string_lossy().into_owned(),
                name,
                vendor: hex_id(&dev.join("vendor")),
                device: hex_id(&dev.join("device")),
                slot,
                vram,
            }
        })
        .collect()
}

/// The GPU a streamed game renders and encodes on: the chosen `hosting.adapter`, or with
/// Automatic the highest ranked card. A single-GPU host (or an adapter no longer listed)
/// gets `None` and runs exactly as before this choice existed.
pub fn choose<'a>(gpus: &'a [Gpu], adapter: &str) -> Option<&'a Gpu> {
    if gpus.len() < 2 {
        return None;
    }
    if !adapter.is_empty() {
        return gpus.iter().find(|g| g.node == adapter);
    }
    // `max_by_key` keeps the last of equals; reversed, the first node wins a tie.
    gpus.iter().rev().max_by_key(|g| g.rank())
}

/// The sinks in `pactl -f json list sinks` output.
pub fn parse_sinks(output: &str) -> Vec<Device> {
    let Ok(Value::Array(sinks)) = serde_json::from_str::<Value>(output) else {
        return Vec::new();
    };
    sinks
        .iter()
        .filter_map(|s| {
            let id = s.get("name")?.as_str()?.trim();
            if id.is_empty() || id.contains(char::is_whitespace) {
                return None;
            }
            let name = s
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|d| !d.is_empty())
                .unwrap_or(id);
            Some(Device {
                id: id.to_owned(),
                name: name.to_owned(),
            })
        })
        .collect()
}

async fn pactl_sinks() -> Vec<Device> {
    let run = tokio::process::Command::new("pactl")
        .args(["-f", "json", "list", "sinks"])
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(Duration::from_secs(2), run).await {
        Ok(Ok(out)) if out.status.success() => parse_sinks(&String::from_utf8_lossy(&out.stdout)),
        _ => Vec::new(),
    }
}

/// `auto` names the card Automatic resolves to on a multi-GPU host (optional field).
pub fn reply(gpus: &[Gpu], sinks: &[Device]) -> Value {
    let adapters: Vec<Value> = gpus
        .iter()
        .map(|g| json!({"id": g.node, "name": g.name}))
        .collect();
    let sinks: Vec<Value> = sinks
        .iter()
        .map(|d| json!({"id": d.id, "name": d.name}))
        .collect();
    let mut v = json!({"ok": true, "adapters": adapters, "sinks": sinks});
    if let Some(auto) = choose(gpus, "") {
        v["auto_adapter"] = json!({"id": auto.node, "name": auto.name});
    }
    v
}

pub async fn handle() -> Value {
    let gpus = super::blocking(|| gpus(&Roots::system())).await;
    reply(&gpus, &pactl_sinks().await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn sinks_come_from_pactl_json_and_bad_output_is_empty() {
        let json = r#"[{"name":"alsa_output.pci-0000_01_00.1.hdmi-stereo","description":"HDMI Audio"},
            {"name":"bad name","description":"x"},{"name":"nodesc"},{"description":"no name"}]"#;
        assert_eq!(
            parse_sinks(json),
            vec![
                Device {
                    id: "alsa_output.pci-0000_01_00.1.hdmi-stereo".into(),
                    name: "HDMI Audio".into()
                },
                Device {
                    id: "nodesc".into(),
                    name: "nodesc".into()
                },
            ]
        );
        assert!(parse_sinks("not json").is_empty());
        assert!(parse_sinks("{}").is_empty());
    }

    #[test]
    fn adapters_are_named_from_the_fake_card_files() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        for n in [
            "renderD128",
            "renderD129",
            "renderD130",
            "card0",
            "renderDx",
        ] {
            put(r, &format!("dev/dri/{n}"), "");
        }
        put(
            r,
            "sys/class/drm/renderD128/device/product_name",
            "Radeon Test\n",
        );
        put(
            r,
            "sys/class/drm/renderD129/device/uevent",
            "DRIVER=nvidia\nPCI_SLOT_NAME=0000:01:00.0\n",
        );
        put(
            r,
            "proc/driver/nvidia/gpus/0000:01:00.0/information",
            "Model: \t NVIDIA GeForce RTX 3090\nIRQ: 1\n",
        );
        put(r, "sys/class/drm/renderD130/device/uevent", "DRIVER=i915\n");
        let roots = Roots {
            dev_dri: r.join("dev/dri"),
            sys: r.join("sys"),
            proc: r.join("proc"),
        };
        let names: Vec<_> = gpus(&roots).into_iter().map(|d| d.name).collect();
        assert_eq!(
            names,
            ["Radeon Test", "NVIDIA GeForce RTX 3090", "i915 graphics"]
        );
        assert!(
            gpus(&Roots {
                dev_dri: r.join("none"),
                ..roots
            })
            .is_empty()
        );
    }

    #[test]
    fn two_amd_gpus_without_product_names_are_told_apart_by_memory() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        for (node, vram) in [("renderD128", "8573157376"), ("renderD129", "536870912")] {
            put(r, &format!("dev/dri/{node}"), "");
            put(
                r,
                &format!("sys/class/drm/{node}/device/uevent"),
                "DRIVER=amdgpu\n",
            );
            put(
                r,
                &format!("sys/class/drm/{node}/device/mem_info_vram_total"),
                vram,
            );
        }
        let roots = Roots {
            dev_dri: r.join("dev/dri"),
            sys: r.join("sys"),
            proc: r.join("proc"),
        };
        let names: Vec<_> = gpus(&roots).into_iter().map(|d| d.name).collect();
        assert_eq!(names, ["amdgpu graphics, 8 GB", "amdgpu graphics, 512 MB"]);
    }

    fn gpu(node: u8, vendor: u16, slot: &str, vram: u64) -> Gpu {
        Gpu {
            node: format!("/dev/dri/renderD{node}"),
            name: format!("GPU {node}"),
            vendor,
            device: 0x2204,
            slot: slot.into(),
            vram,
        }
    }

    #[test]
    fn the_reply_lists_adapters_and_sinks() {
        let one = [gpu(128, 0x1002, "0000:03:00.0", 0)];
        let v = reply(&one, &[]);
        assert_eq!(v["adapters"][0]["id"], "/dev/dri/renderD128");
        assert_eq!(v["sinks"], json!([]));
        assert_eq!(v["ok"], true);
        assert!(v.get("auto_adapter").is_none());
        let two = [
            gpu(128, 0x8086, "0000:00:02.0", 0),
            gpu(129, 0x10de, "0000:01:00.0", 0),
        ];
        assert_eq!(reply(&two, &[])["auto_adapter"]["name"], "GPU 129");
    }

    #[test]
    fn gpus_read_vendor_device_slot_and_vram_from_the_fake_tree() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        for n in ["renderD128", "renderD129"] {
            put(r, &format!("dev/dri/{n}"), "");
        }
        let card = "sys/class/drm/renderD128/device";
        put(r, &format!("{card}/vendor"), "0x1002\n");
        put(r, &format!("{card}/device"), "0x73bf\n");
        put(r, &format!("{card}/mem_info_vram_total"), "17163091968\n");
        put(
            r,
            &format!("{card}/uevent"),
            "DRIVER=amdgpu\nPCI_SLOT_NAME=0000:03:00.0\n",
        );
        let roots = Roots {
            dev_dri: r.join("dev/dri"),
            sys: r.join("sys"),
            proc: r.join("proc"),
        };
        let found = gpus(&roots);
        let amd = &found[0];
        assert_eq!(amd.node, r.join("dev/dri/renderD128").to_string_lossy());
        assert_eq!((amd.vendor, amd.device), (0x1002, 0x73bf));
        assert_eq!(amd.slot, "0000:03:00.0");
        assert_eq!(amd.vram, 17163091968);
        assert_eq!(amd.vk_device().as_deref(), Some("1002:73bf"));
        assert_eq!((found[1].vendor, found[1].vk_device()), (0, None));
    }

    #[test]
    fn the_choice_table() {
        let intel = gpu(128, 0x8086, "0000:00:02.0", 0);
        let arc = gpu(129, 0x8086, "0000:03:00.0", 0);
        let nvidia = gpu(129, 0x10de, "0000:01:00.0", 0);
        let apu = gpu(128, 0x1002, "0000:c1:00.0", 512 << 20);
        let amd = gpu(129, 0x1002, "0000:03:00.0", 16 << 30);
        let name = |gpus: &[Gpu], adapter: &str| choose(gpus, adapter).map(|g| g.name.clone());
        // A single-GPU host (or none) resolves exactly as before: no choice is made.
        assert_eq!(name(&[], ""), None);
        assert_eq!(name(std::slice::from_ref(&intel), ""), None);
        assert_eq!(
            name(std::slice::from_ref(&nvidia), "/dev/dri/renderD129"),
            None
        );
        // Automatic takes the discrete card.
        assert_eq!(
            name(&[intel.clone(), nvidia.clone()], "").as_deref(),
            Some("GPU 129")
        );
        assert_eq!(
            name(&[apu.clone(), nvidia.clone()], "").as_deref(),
            Some("GPU 129")
        );
        assert_eq!(
            name(&[intel.clone(), amd.clone()], "").as_deref(),
            Some("GPU 129")
        );
        assert_eq!(
            name(&[apu.clone(), amd.clone()], "").as_deref(),
            Some("GPU 129")
        );
        assert_eq!(
            name(&[intel.clone(), arc.clone()], "").as_deref(),
            Some("GPU 129")
        );
        // An equal pair keeps the first node.
        assert_eq!(
            name(&[amd.clone(), apu.clone()], "").as_deref(),
            Some("GPU 129")
        );
        let twins = [gpu(128, 0x10de, "0000:01:00.0", 0), nvidia.clone()];
        assert_eq!(name(&twins, "").as_deref(), Some("GPU 128"));
        // A chosen adapter wins; one no longer listed falls back to today's behaviour.
        let hybrid = [intel.clone(), nvidia.clone()];
        assert_eq!(
            name(&hybrid, "/dev/dri/renderD128").as_deref(),
            Some("GPU 128")
        );
        assert_eq!(name(&hybrid, "/dev/dri/renderD140"), None);
    }
}
