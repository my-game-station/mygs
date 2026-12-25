//! Real encoder capability, probed once per GPU and driver. Each
//! hardware encoder x codec x 8/10-bit is test-encoded at the largest stream size. Only a
//! definite "unsupported" error rules a combination out; a timeout, a busy encoder or a
//! missing cache is unknown and leaves the launch's own probe to decide.
use crate::{Encoder, VideoCodec, VideoConfig, VideoContainer};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Instant;

// 2: Quick Sync and AMF are probed too. 3: Vulkan Video when nothing else encoded.
pub const VERSION: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Supported,
    Unsupported,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Probe {
    pub encoder: Encoder,
    pub codec: VideoCodec,
    pub ten_bit: bool,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncoderCache {
    pub version: u32,
    /// GPU ids, kernel and driver versions: any change probes again.
    pub fingerprint: String,
    pub probes: Vec<Probe>,
}

impl EncoderCache {
    pub fn valid_for(&self, fingerprint: &str) -> bool {
        self.version == VERSION && self.fingerprint == fingerprint
    }

    /// True only for a recorded definite failure of this exact combination.
    pub fn unsupported(&self, video: &VideoConfig) -> bool {
        self.probes.iter().any(|p| {
            p.encoder == video.encoder
                && p.codec == video.codec
                && p.ten_bit == video.is_ten_bit()
                && p.outcome == Outcome::Unsupported
        })
    }
}

/// Whether the probe encoded anything with NVENC, Quick Sync or VA-API.
fn main_backend_encoded(probes: &[Probe]) -> bool {
    probes.iter().any(|p| {
        p.outcome == Outcome::Supported
            && matches!(
                p.encoder,
                Encoder::Nvenc | Encoder::Qsv | Encoder::Vaapi { .. }
            )
    })
}

/// Automatic's backend order. Quick Sync goes ahead of VA-API only when the probe encoded
/// with it on this GPU and driver; AMF is never automatic. Vulkan Video goes ahead of
/// software only when the probe encoded with it and with none of NVENC, Quick Sync and
/// VA-API. Without a cache the order is unchanged.
pub fn auto_order(mut candidates: Vec<Encoder>, cache: Option<&EncoderCache>) -> Vec<Encoder> {
    let encoded = |encoder: Encoder| {
        cache.is_some_and(|c| {
            c.probes
                .iter()
                .any(|p| p.encoder == encoder && p.outcome == Outcome::Supported)
        })
    };
    let vulkan =
        encoded(Encoder::Vulkan) && !cache.is_some_and(|c| main_backend_encoded(&c.probes));
    candidates.retain(|e| !matches!(e, Encoder::Qsv | Encoder::Amf | Encoder::Vulkan));
    let vaapi = candidates
        .iter()
        .position(|e| matches!(e, Encoder::Vaapi { .. }));
    if let (true, Some(at)) = (encoded(Encoder::Qsv), vaapi) {
        candidates.insert(at, Encoder::Qsv);
    }
    if vulkan {
        let at = candidates
            .iter()
            .position(|e| *e == Encoder::Software)
            .unwrap_or(candidates.len());
        candidates.insert(at, Encoder::Vulkan);
    }
    candidates
}

/// Errors a busy GPU gives, which say nothing about the next try. "encoder stopped" is an
/// error of the running encoder: it can come from this size alone, so it rules nothing out.
pub fn is_transient(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    [
        "busy",
        "timed out",
        "timeout",
        "out of memory",
        "sustained",
        "encoder stopped",
    ]
    .iter()
    .any(|m| e.contains(m))
}

/// Errors that say the hardware or driver cannot do this codec or depth. Anything else,
/// including a slow, busy or timed-out encoder, is unknown.
pub fn classify(error: &str) -> Outcome {
    let e = error.to_ascii_lowercase();
    let definite = [
        "encoding entrypoint",
        "no nvidia encoder device",
        "no capable devices",
        "no usable encoding",
        "not supported",
        "unsupported",
        "did not signal 10-bit",
    ];
    if is_transient(error) {
        Outcome::Unknown
    } else if definite.iter().any(|m| e.contains(m)) {
        Outcome::Unsupported
    } else {
        Outcome::Unknown
    }
}

/// The GPUs under `root` (`/` in production), the kernel release, the NVIDIA module
/// version and each VA driver's version line from `va_driver`.
pub fn fingerprint(root: &Path, va_driver: impl Fn(&str) -> Option<String>) -> String {
    machine(root, va_driver).0
}

/// The PCI vendor of an NVIDIA GPU.
const NVIDIA: &str = "0x10de";

/// [`fingerprint`] with NVIDIA's decoder library, or nothing when the kernel, the GPUs or a
/// driver version is unknown.
pub fn known_fingerprint(
    root: &Path,
    va_driver: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    // `va_driver` starts a program, slow on NVIDIA, whose version is its module's.
    let (fingerprint, known) = machine(root, |node| {
        let name = node.trim_start_matches("/dev/dri/");
        let vendor = root.join(format!("sys/class/drm/{name}/device/vendor"));
        let nvidia = std::fs::read_to_string(vendor).is_ok_and(|v| v.trim() == NVIDIA);
        if nvidia { None } else { va_driver(node) }
    });
    if !known || !fingerprint.contains(&format!("={NVIDIA}:")) {
        return known.then_some(fingerprint);
    }
    // An update without a restart changes NVIDIA's decoder library, not the loaded module.
    let library = [
        "lib64",
        "lib",
        "lib/x86_64-linux-gnu",
        "lib/aarch64-linux-gnu",
    ]
    .iter()
    .find_map(|dir| {
        let link = root.join("usr").join(dir).join("libnvcuvid.so.1");
        std::fs::canonicalize(link).ok()
    })?;
    let version = library.file_name()?.to_string_lossy().into_owned();
    Some(format!("{fingerprint}|{version}"))
}

fn machine(root: &Path, va_driver: impl Fn(&str) -> Option<String>) -> (String, bool) {
    let read = |p: &str| {
        std::fs::read_to_string(root.join(p))
            .map(|s| s.trim().to_owned())
            .unwrap_or_default()
    };
    let mut parts = vec![
        read("proc/sys/kernel/osrelease"),
        read("sys/module/nvidia/version"),
    ];
    let mut known = !parts[0].is_empty();
    let mut nodes: Vec<String> = std::fs::read_dir(root.join("sys/class/drm"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("renderD"))
        .collect();
    nodes.sort();
    known &= !nodes.is_empty();
    for node in nodes {
        let device = format!("sys/class/drm/{node}/device");
        let vendor = read(&format!("{device}/vendor"));
        let model = read(&format!("{device}/device"));
        let driver = va_driver(&format!("/dev/dri/{node}")).unwrap_or_default();
        let version = match vendor.as_str() {
            NVIDIA => &parts[1],
            _ => &driver,
        };
        known &= !vendor.is_empty() && !model.is_empty() && !version.is_empty();
        parts.push(format!("{node}={vendor}:{model} {driver}"));
    }
    (parts.join("|"), known)
}

/// Probe every hardware encoder x codec x 8/10-bit at 4K60 until `deadline`. Combinations
/// left when time runs out are not recorded, so they stay unknown. Vulkan Video is tried
/// only when NVENC, Quick Sync and VA-API encoded nothing before it.
pub fn run(
    fingerprint: String,
    encoders: &[Encoder],
    deadline: Instant,
    probe: impl Fn(&VideoConfig, bool) -> Result<Encoder>,
) -> EncoderCache {
    let mut probes = Vec::new();
    'all: for encoder in encoders.iter().filter(|e| **e != Encoder::Software) {
        if *encoder == Encoder::Vulkan && main_backend_encoded(&probes) {
            continue;
        }
        for codec in [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1] {
            for ten_bit in [false, true] {
                if ten_bit && codec == VideoCodec::H264 {
                    continue;
                }
                if Instant::now() >= deadline {
                    break 'all;
                }
                let video = VideoConfig {
                    width: 3840,
                    height: 2160,
                    fps: 60,
                    bitrate_kbps: 50_000,
                    encoder: encoder.clone(),
                    codec,
                    container: if codec == VideoCodec::Av1 {
                        VideoContainer::Obu
                    } else {
                        VideoContainer::AnnexB
                    },
                    hdr: ten_bit,
                    ..Default::default()
                };
                let outcome = match probe(&video, false) {
                    Ok(_) => Outcome::Supported,
                    Err(error) => classify(&format!("{error:#}")),
                };
                probes.push(Probe {
                    encoder: encoder.clone(),
                    codec,
                    ten_bit,
                    outcome,
                });
            }
        }
    }
    EncoderCache {
        version: VERSION,
        fingerprint,
        probes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;
    use std::time::Duration;

    #[test]
    fn probe_errors_are_unsupported_only_when_definite() {
        for definite in [
            "VA driver has no Av1 encoding entrypoint",
            "no NVIDIA encoder device",
            "OpenEncodeSessionEx failed: unsupported device (2)",
            "[hevc_nvenc] 10 bit encode not supported",
            "No usable encoding profile found",
            "encoder did not signal 10-bit BT.2020 PQ: caps",
        ] {
            assert_eq!(classify(definite), Outcome::Unsupported, "{definite}");
        }
        for unknown in [
            "encoder probe did not produce the requested frames",
            "external encoder probe timed out",
            "OpenEncodeSessionEx failed: out of memory (10)",
            "Device or resource busy",
            "encoder sustained 41.0 fps at 3840x2160",
            "",
        ] {
            assert_eq!(classify(unknown), Outcome::Unknown, "{unknown}");
        }
    }

    #[test]
    fn automatic_selection_table() {
        let vaapi = || Encoder::Vaapi {
            device: "/dev/dri/renderD128".into(),
        };
        let cache = |encoder: Encoder, outcome| EncoderCache {
            version: VERSION,
            fingerprint: String::new(),
            probes: vec![Probe {
                encoder,
                codec: VideoCodec::Hevc,
                ten_bit: false,
                outcome,
            }],
        };
        let intel = vec![vaapi(), Encoder::Software];
        let hybrid = vec![Encoder::Nvenc, vaapi(), Encoder::Software];
        let qsv_first = vec![Encoder::Qsv, vaapi(), Encoder::Software];
        let works = cache(Encoder::Qsv, Outcome::Supported);
        for (candidates, known, expected) in [
            // No cache, or a probe that did not succeed: VA-API as before.
            (intel.clone(), None, intel.clone()),
            (
                intel.clone(),
                Some(cache(Encoder::Qsv, Outcome::Unknown)),
                intel.clone(),
            ),
            (
                intel.clone(),
                Some(cache(Encoder::Qsv, Outcome::Unsupported)),
                intel.clone(),
            ),
            (intel.clone(), Some(works.clone()), qsv_first),
            // NVIDIA stays first.
            (
                hybrid.clone(),
                Some(works.clone()),
                vec![Encoder::Nvenc, Encoder::Qsv, vaapi(), Encoder::Software],
            ),
            // AMF is never automatic, even when its probe passed.
            (
                intel.clone(),
                Some(cache(Encoder::Amf, Outcome::Supported)),
                intel.clone(),
            ),
            (
                vec![Encoder::Amf, vaapi(), Encoder::Software],
                Some(works.clone()),
                vec![Encoder::Qsv, vaapi(), Encoder::Software],
            ),
            // Without a VA-API device there is no Intel GPU to prefer it on.
            (
                vec![Encoder::Nvenc, Encoder::Software],
                Some(works),
                vec![Encoder::Nvenc, Encoder::Software],
            ),
            // Vulkan Video: only its own passed probe, and never listed by a caller.
            (
                intel.clone(),
                Some(cache(Encoder::Vulkan, Outcome::Supported)),
                vec![vaapi(), Encoder::Vulkan, Encoder::Software],
            ),
            (
                intel.clone(),
                Some(cache(Encoder::Vulkan, Outcome::Unknown)),
                intel.clone(),
            ),
            (
                vec![Encoder::Vulkan, vaapi(), Encoder::Software],
                None,
                intel.clone(),
            ),
        ] {
            assert_eq!(auto_order(candidates, known.as_ref()), expected);
        }
        // Any of NVENC, Quick Sync or VA-API encoding keeps Vulkan Video out.
        for other in [Encoder::Nvenc, Encoder::Qsv, vaapi()] {
            let mut both = cache(Encoder::Vulkan, Outcome::Supported);
            both.probes.extend(cache(other, Outcome::Supported).probes);
            assert!(!auto_order(hybrid.clone(), Some(&both)).contains(&Encoder::Vulkan));
        }
    }

    #[test]
    fn vulkan_is_probed_only_after_every_main_backend_failed() {
        let encoders = [Encoder::Nvenc, Encoder::Vulkan];
        let run_with = |nvenc_works: bool| {
            run(
                "gpu".into(),
                &encoders,
                Instant::now() + Duration::from_secs(60),
                move |v, _| match v.encoder {
                    Encoder::Nvenc if !nvenc_works => bail!("no NVIDIA encoder device"),
                    _ => Ok(v.encoder.clone()),
                },
            )
        };
        let vulkan = |c: &EncoderCache| {
            c.probes
                .iter()
                .filter(|p| p.encoder == Encoder::Vulkan)
                .count()
        };
        assert_eq!(vulkan(&run_with(true)), 0);
        assert_eq!(vulkan(&run_with(false)), 5);
    }

    #[test]
    fn run_records_outcomes_and_stops_at_the_deadline() {
        let encoders = [Encoder::Nvenc, Encoder::Software];
        let cache = run(
            "gpu".into(),
            &encoders,
            Instant::now() + Duration::from_secs(60),
            |v, _| match (v.codec, v.hdr) {
                (VideoCodec::Av1, _) => bail!("av1_nvenc: Codec not supported"),
                (VideoCodec::Hevc, true) => bail!("encoder probe timed out"),
                _ => Ok(v.encoder.clone()),
            },
        );
        // Software is never probed; H.264 has no 10-bit row.
        assert_eq!(cache.probes.len(), 5);
        let video = |codec, hdr| VideoConfig {
            encoder: Encoder::Nvenc,
            codec,
            hdr,
            ..Default::default()
        };
        assert!(cache.unsupported(&video(VideoCodec::Av1, false)));
        assert!(cache.unsupported(&video(VideoCodec::Av1, true)));
        // A timeout is unknown: HEVC Main10 stays offered.
        assert!(!cache.unsupported(&video(VideoCodec::Hevc, true)));
        assert!(!cache.unsupported(&video(VideoCodec::H264, false)));
        let late = run("gpu".into(), &encoders, Instant::now(), |_, _| {
            bail!("unsupported")
        });
        assert!(late.probes.is_empty());
    }

    #[test]
    fn a_known_fingerprint_needs_the_kernel_and_every_gpus_driver() {
        let root = tempfile::tempdir().unwrap();
        let write = |p: &str, s: &str| {
            let path = root.path().join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, s).unwrap();
        };
        let mesa = |_: &str| Some("Driver version: Mesa 25.0".to_owned());
        assert_eq!(known_fingerprint(root.path(), mesa), None, "no kernel");
        write("proc/sys/kernel/osrelease", "6.1\n");
        assert_eq!(known_fingerprint(root.path(), mesa), None, "no GPU");
        write("sys/class/drm/renderD128/device/vendor", "0x1002\n");
        assert_eq!(known_fingerprint(root.path(), mesa), None, "no model");
        write("sys/class/drm/renderD128/device/device", "0x1681\n");
        let known = known_fingerprint(root.path(), mesa);
        assert_eq!(known, Some(fingerprint(root.path(), mesa)));
        assert_eq!(known_fingerprint(root.path(), |_| None), None, "no driver");

        write("sys/class/drm/renderD129/device/vendor", "0x10de\n");
        write("sys/class/drm/renderD129/device/device", "0x2684\n");
        let amd = |node: &str| {
            assert_eq!(node, "/dev/dri/renderD128", "NVIDIA's is not asked");
            Some("Mesa 25.0".to_owned())
        };
        assert_eq!(
            known_fingerprint(root.path(), amd),
            None,
            "NVIDIA's is missing"
        );
        write("sys/module/nvidia/version", "580.1\n");
        assert_eq!(known_fingerprint(root.path(), amd), None, "no library");
        write("usr/lib/libnvcuvid.so.580.1", "");
        let link = root.path().join("usr/lib/libnvcuvid.so.1");
        std::os::unix::fs::symlink("libnvcuvid.so.580.1", &link).unwrap();
        let known = known_fingerprint(root.path(), amd).unwrap();
        assert!(known.ends_with("|libnvcuvid.so.580.1"));
        write("usr/lib/libnvcuvid.so.585.2", "");
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("libnvcuvid.so.585.2", &link).unwrap();
        assert_ne!(known_fingerprint(root.path(), amd), Some(known), "updated");
    }

    #[test]
    fn cache_round_trips_and_is_invalidated_by_a_driver_change() {
        let root = tempfile::tempdir().unwrap();
        let write = |p: &str, s: &str| {
            let path = root.path().join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, s).unwrap();
        };
        write("proc/sys/kernel/osrelease", "6.1\n");
        write("sys/module/nvidia/version", "580.1\n");
        write("sys/class/drm/renderD128/device/vendor", "0x10de\n");
        write("sys/class/drm/renderD128/device/device", "0x2684\n");
        let va = |_: &str| Some("Driver version: Mesa 25.0".to_owned());
        let before = fingerprint(root.path(), va);
        assert!(before.contains("renderD128=0x10de:0x2684 Driver version: Mesa 25.0"));
        let cache = EncoderCache {
            version: VERSION,
            fingerprint: before.clone(),
            probes: vec![Probe {
                encoder: Encoder::Vaapi {
                    device: "/dev/dri/renderD128".into(),
                },
                codec: VideoCodec::Av1,
                ten_bit: true,
                outcome: Outcome::Unsupported,
            }],
        };
        let back: EncoderCache =
            serde_json::from_str(&serde_json::to_string(&cache).unwrap()).unwrap();
        assert_eq!(back, cache);
        assert!(back.valid_for(&before));
        write("sys/module/nvidia/version", "585.2\n");
        assert!(!back.valid_for(&fingerprint(root.path(), va)));
        let newer = |_: &str| Some("Driver version: Mesa 25.1".to_owned());
        write("sys/module/nvidia/version", "580.1\n");
        assert!(!back.valid_for(&fingerprint(root.path(), newer)));
        assert!(
            !EncoderCache {
                version: VERSION + 1,
                ..back
            }
            .valid_for(&before)
        );
    }
}
