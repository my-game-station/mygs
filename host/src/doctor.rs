//! Read-only runtime diagnostics. Availability is distinct from an encode test.
use anyhow::Result;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
/// Whether `program` is an executable on `PATH`.
pub fn available(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|p| {
            let path = p.join(program);
            path.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    })
}
/// The last streamed session's drop incidents (`runtime_incidents`), or `null` before any.
pub fn incidents(profile: &std::path::Path) -> Result<Value> {
    use std::io::Read;
    let path = profile.join(crate::runtime::incidents::FILE);
    let file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Value::Null),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = vec![];
    file.take(1 << 20).read_to_end(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}
pub async fn report(verify: bool) -> Result<Value> {
    let tools = [
        "gamescope",
        "bwrap",
        "pipewire",
        "wireplumber",
        "pactl",
        "ffmpeg",
        "ffplay",
        "gst-launch-1.0",
    ];
    let runtime: serde_json::Map<String, Value> = tools
        .into_iter()
        .map(|name| (name.into(), Value::Bool(available(name))))
        .collect();
    let capabilities = match mss_media::probe() {
        Ok(c) => json!({"available":c}),
        Err(e) => json!({"error":e.to_string()}),
    };
    let uinput = match myinput::probe_uinput() {
        Ok(()) => json!({"read_write":true}),
        Err(e) => json!({"read_write":false,"error":e.to_string()}),
    };
    let sandbox = mss_media::verify_audio_isolation()
        .map(|_| json!({"usable":true}))
        .unwrap_or_else(|e| json!({"usable":false,"error":e.to_string()}));
    let mut verified = vec![];
    if verify {
        let mut backends = vec![mss_media::Encoder::Nvenc, mss_media::Encoder::Software];
        if let Ok(entries) = std::fs::read_dir("/dev/dri") {
            for entry in entries.flatten() {
                if entry.file_name().to_string_lossy().starts_with("renderD") {
                    backends.push(mss_media::Encoder::Vaapi {
                        device: entry.path().to_string_lossy().into_owned(),
                    });
                }
            }
        }
        for backend in backends {
            let codecs = mss_media::probe_encoder_codecs(&backend).await;
            verified.push(json!({"encoder":backend,"codecs":codecs}));
        }
    }
    // Merely reads tool metadata; does not connect to or change physical devices.
    let gamescope_version = if available("gamescope") {
        Command::new("gamescope")
            .arg("--version")
            .stdin(Stdio::null())
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    } else {
        None
    };
    Ok(
        json!({"version":1,"platform":"linux","runtime_tools":runtime,"encoders":capabilities,"uinput":uinput,"private_audio_sandbox":sandbox,"gamescope_version":gamescope_version,"verified_encode_probes":verified,"note":"Runtime availability and tiny-frame encode probes do not certify game compatibility, attached controller features, decoder support, or real-time performance."}),
    )
}
