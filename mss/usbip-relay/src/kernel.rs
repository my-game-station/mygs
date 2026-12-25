//! The two sysfs handovers. Both write a descriptor number of this process, so the caller
//! must be the process that owns the socket. Dropping a guard ends the kernel's use of it.
use crate::{UsbDevice, UsbSpeed};
use anyhow::{Context, Result, ensure};
use std::collections::HashSet;
use std::ffi::OsString;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

/// The host's virtual USB controller.
pub const VHCI: &str = "/sys/devices/platform/vhci_hcd.0";
/// Where both machines list their USB devices.
pub const USB_DEVICES: &str = "/sys/bus/usb/devices";
/// Where the host lists its input devices.
pub const INPUT_DEVICES: &str = "/sys/class/input";

fn write(path: &Path, value: &str) -> Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .and_then(|mut file| file.write_all(value.as_bytes()))
        .with_context(|| format!("cannot write {}", path.display()))
}

/// The first free port of the hub that takes `speed`, from vhci's `status`
/// (`hub port sta spd dev sockfd local_busid`; `sta` 004 is free).
pub fn free_port(status: &str, speed: UsbSpeed) -> Option<u16> {
    let hub = if speed == UsbSpeed::Super { "ss" } else { "hs" };
    status.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        let (name, port, state) = (fields.next()?, fields.next()?, fields.next()?);
        (name == hub && state == "004")
            .then(|| port.parse().ok())
            .flatten()
    })
}

/// The bus id of the device the host's kernel enumerated on `port` (`sta` 006 is in use).
pub fn local_bus_id(status: &str, port: u16) -> Option<&str> {
    status.lines().find_map(|line| {
        let fields: Vec<_> = line.split_whitespace().collect();
        (fields.len() == 7 && fields[1].parse() == Ok(port) && fields[2] == "006")
            .then(|| fields[6])
            .filter(|bus_id| crate::device::bus_of(bus_id).is_ok())
    })
}

/// A device attached to the host's vhci port; dropping it detaches.
#[derive(Debug)]
pub struct Imported {
    status: PathBuf,
    detach: PathBuf,
    pub port: u16,
    claim: UsbDevice,
    /// The descriptors `check` last accepted, and the input devices it has looked at.
    accepted: Vec<u8>,
    seen: HashSet<OsString>,
    _kernel: UnixStream,
}
impl Imported {
    /// Compares what the host's kernel made of the attachment with the device its owner
    /// allowed: the descriptors under `devices` and its input devices under `inputs`
    /// (`USB_DEVICES`, `INPUT_DEVICES`). The remote side chooses both, and may change them
    /// after a reset, so the caller repeats this for as long as the device is attached and
    /// drops the attachment on an error. Nothing is enumerated yet: `Ok`.
    // shortcut: the kernel binds its drivers before this can look, so a forbidden device
    // exists for one check interval; hold the vhci bus unauthorized
    // (`authorized_default` 0, needs root setup) when that window must be zero.
    pub fn check(&mut self, devices: &Path, inputs: &Path) -> Result<()> {
        let status = std::fs::read_to_string(&self.status).unwrap_or_default();
        let Some(bus_id) = local_bus_id(&status, self.port) else {
            return Ok(());
        };
        let Ok(raw) = std::fs::read(devices.join(bus_id).join("descriptors")) else {
            return Ok(());
        };
        if raw.is_empty() || raw != self.accepted {
            self.claim.check_descriptors(&raw)?;
            self.accepted = raw;
        }
        let under = format!("/{bus_id}/");
        for entry in std::fs::read_dir(inputs).into_iter().flatten().flatten() {
            let name = entry.file_name();
            // `inputN` names are never reused, so each is read once.
            if !name.to_string_lossy().starts_with("input") || self.seen.contains(&name) {
                continue;
            }
            let Ok(target) = std::fs::read_link(entry.path()) else {
                continue;
            };
            if target.to_string_lossy().contains(&under) {
                let capability = |name: &str| {
                    std::fs::read_to_string(entry.path().join("capabilities").join(name))
                };
                let (Ok(key), Ok(rel)) = (capability("key"), capability("rel")) else {
                    continue;
                };
                ensure!(
                    !crate::types_or_points(&key, &rel),
                    "a keyboard or mouse cannot be forwarded"
                );
            }
            self.seen.insert(name);
        }
        Ok(())
    }
}
/// Attaches `device` to a free port of `vhci`, the kernel speaking USB/IP on `kernel`.
pub fn import(vhci: &Path, device: &UsbDevice, kernel: UnixStream) -> Result<Imported> {
    device.validate()?;
    let status = std::fs::read_to_string(vhci.join("status"))
        .context("vhci-hcd is not loaded on this host")?;
    let port = free_port(&status, device.speed).context("no free virtual USB port")?;
    write(
        &vhci.join("attach"),
        &format!(
            "{port} {} {} {}",
            kernel.as_raw_fd(),
            device.devid(),
            device.speed.kernel_value()
        ),
    )?;
    Ok(Imported {
        status: vhci.join("status"),
        detach: vhci.join("detach"),
        port,
        claim: device.clone(),
        accepted: Vec::new(),
        seen: HashSet::new(),
        _kernel: kernel,
    })
}
impl Drop for Imported {
    fn drop(&mut self) {
        // The kernel also frees the port when the socket closes right after this.
        let _ = write(&self.detach, &self.port.to_string());
    }
}

/// A device whose `usbip-host` driver serves `kernel`; dropping it stops that.
#[derive(Debug)]
pub struct Exported {
    sockfd: PathBuf,
    _kernel: UnixStream,
}
/// Starts the export of a device the owner already bound to `usbip-host`.
pub fn export(devices: &Path, device: &UsbDevice, kernel: UnixStream) -> Result<Exported> {
    device.validate()?;
    let dir = devices.join(&device.bus_id);
    let status = std::fs::read_to_string(dir.join("usbip_status"))
        .context("the device is not bound to usbip-host")?;
    ensure!(status.trim() == "1", "the device is already forwarded");
    let sockfd = dir.join("usbip_sockfd");
    write(&sockfd, &kernel.as_raw_fd().to_string())?;
    Ok(Exported {
        sockfd,
        _kernel: kernel,
    })
}
impl Drop for Exported {
    fn drop(&mut self) {
        let _ = write(&self.sockfd, "-1");
    }
}
