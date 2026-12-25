//! The device facts an extension gets in `hello`, `launch.plan` and `job.plan` (protocol 3),
//! so adapters never probe sysfs or run `nvidia-smi`. Computed once per host start.
use super::devices::Gpu;
use mygs_extension::protocol3::DeviceFacts;
use std::path::Path;

/// Pure: the GPU comes from `devices::gpus` (the same pick as the stream encoder), the rest
/// from a `/sys` root, `/proc/cpuinfo` and `/etc/os-release` text.
pub fn device_facts(sys: &Path, cpuinfo: &str, os_release: &str, gpu: Option<&Gpu>) -> DeviceFacts {
    let field = |text: &str, key: &str| {
        text.lines().find_map(|l| {
            let (k, v) = l.split_once([':', '='])?;
            (k.trim() == key).then(|| v.trim().trim_matches('"').to_owned())
        })
    };
    // The x86-64-v3 features `mygs_runners` checks for Proton-CachyOS; lzcnt shows as `abm`.
    let flags = field(cpuinfo, "flags").unwrap_or_default();
    let v3 = [
        "avx2", "bmi1", "bmi2", "fma", "f16c", "abm", "movbe", "xsave",
    ]
    .iter()
    .all(|f| flags.split_whitespace().any(|x| x == *f));
    let os = field(os_release, "PRETTY_NAME")
        .or_else(|| field(os_release, "NAME"))
        .filter(|n| !n.is_empty() && n.chars().count() <= 64 && !n.contains(char::is_control));
    DeviceFacts {
        gpu_vendor: match gpu.map(|g| g.vendor) {
            Some(0x10de) => "nvidia",
            Some(0x1002) => "amd",
            Some(0x8086) => "intel",
            _ => "other",
        }
        .into(),
        gpu_name: gpu
            .map(|g| g.name.clone())
            .filter(|n| n.chars().count() <= 128 && !n.contains(char::is_control))
            .unwrap_or_default(),
        vram_mib: gpu
            .and_then(|g| u32::try_from(g.vram >> 20).ok())
            .filter(|v| *v > 0),
        cpu_vendor: match field(cpuinfo, "vendor_id").as_deref() {
            Some("GenuineIntel") => "intel",
            Some("AuthenticAMD") => "amd",
            _ => "",
        }
        .into(),
        cpu_level: if v3 { "x86_64_v3" } else { "x86_64" }.into(),
        os: os.unwrap_or_else(|| "Linux".into()),
        screen: largest_screen(sys),
    }
}

/// The largest preferred mode of the connected outputs (`<sys>/class/drm/card*-*`).
fn largest_screen(sys: &Path) -> Option<(u32, u32)> {
    std::fs::read_dir(sys.join("class/drm"))
        .ok()?
        .filter_map(|e| {
            let dir = e.ok()?.path();
            let status = std::fs::read_to_string(dir.join("status")).ok()?;
            if status.trim() != "connected" {
                return None;
            }
            let modes = std::fs::read_to_string(dir.join("modes")).ok()?;
            let (w, h) = modes.lines().next()?.split_once('x')?;
            let h = h.trim_end_matches(|c: char| !c.is_ascii_digit());
            Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?))
        })
        .filter(|(w, h)| (1..=16384).contains(w) && (1..=16384).contains(h))
        .max_by_key(|(w, h)| u64::from(*w) * u64::from(*h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const INTEL_V3: &str = "processor\t: 0\nvendor_id\t: GenuineIntel\nflags\t\t: fpu sse4_2 avx avx2 bmi1 bmi2 fma f16c abm movbe xsave\n\nprocessor\t: 1\n";
    const AMD_OLD: &str =
        "processor\t: 0\nvendor_id\t: AuthenticAMD\nflags\t\t: fpu sse4_2 avx abm movbe xsave\n";

    fn gpu(vendor: u16, name: &str, vram: u64) -> Gpu {
        Gpu {
            node: "/dev/dri/renderD128".into(),
            name: name.into(),
            vendor,
            device: 0x2204,
            slot: "0000:01:00.0".into(),
            vram,
        }
    }

    fn connector(sys: &Path, name: &str, status: &str, modes: &str) {
        let dir = sys.join("class/drm").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("status"), format!("{status}\n")).unwrap();
        fs::write(dir.join("modes"), modes).unwrap();
    }

    #[test]
    fn nvidia_v3_facts() {
        let t = tempfile::tempdir().unwrap();
        connector(
            t.path(),
            "card1-DP-1",
            "connected",
            "2560x1440\n1920x1080\n",
        );
        connector(t.path(), "card1-HDMI-A-1", "connected", "3840x2160\n");
        connector(t.path(), "card1-DP-2", "disconnected", "7680x4320\n");
        let facts = device_facts(
            t.path(),
            INTEL_V3,
            "NAME=\"CachyOS Linux\"\nPRETTY_NAME=\"CachyOS\"\n",
            Some(&gpu(0x10de, "NVIDIA GeForce RTX 3090", 0)),
        );
        assert_eq!(
            facts,
            DeviceFacts {
                gpu_vendor: "nvidia".into(),
                gpu_name: "NVIDIA GeForce RTX 3090".into(),
                vram_mib: None,
                cpu_vendor: "intel".into(),
                cpu_level: "x86_64_v3".into(),
                os: "CachyOS".into(),
                screen: Some((3840, 2160)),
            }
        );
        facts.validate().unwrap();
    }

    #[test]
    fn amd_generic_facts() {
        let t = tempfile::tempdir().unwrap();
        connector(t.path(), "card0-eDP-1", "connected", "1920x1200\n");
        let facts = device_facts(
            t.path(),
            AMD_OLD,
            "NAME=Fedora\n",
            Some(&gpu(0x1002, "AMD Radeon 780M", 2 << 30)),
        );
        assert_eq!(
            (
                facts.gpu_vendor.as_str(),
                facts.vram_mib,
                facts.cpu_vendor.as_str()
            ),
            ("amd", Some(2048), "amd")
        );
        assert_eq!(facts.cpu_level, "x86_64");
        assert_eq!(facts.os, "Fedora");
        assert_eq!(facts.screen, Some((1920, 1200)));
        facts.validate().unwrap();
    }

    #[test]
    fn unknown_gpu_is_other() {
        let t = tempfile::tempdir().unwrap();
        let long = format!("PRETTY_NAME={}\n", "x".repeat(80));
        let facts = device_facts(t.path(), "", &long, None);
        assert_eq!(
            (
                facts.gpu_vendor.as_str(),
                facts.gpu_name.as_str(),
                facts.cpu_vendor.as_str()
            ),
            ("other", "", "")
        );
        assert_eq!(
            (facts.cpu_level.as_str(), facts.os.as_str()),
            ("x86_64", "Linux")
        );
        assert_eq!(facts.screen, None);
        let facts = device_facts(t.path(), "", "", Some(&gpu(0x1af4, "virtio graphics", 0)));
        assert_eq!(facts.gpu_vendor, "other");
        facts.validate().unwrap();
    }
}
