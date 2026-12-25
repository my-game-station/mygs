//! Explicit UDisks read-only image mounts. Only this operation's recorded loop
//! device and exact mount identity may be unmounted. Existing mounts are untouched.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    ffi::OsString,
    fs,
    io::{Read, Seek},
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Image {
    path: PathBuf,
    device: u64,
    inode: u64,
    bytes: u64,
    modified: i64,
    modified_ns: i64,
}
impl Image {
    fn read(path: &Path) -> Result<Self> {
        let path = path.canonicalize()?;
        let meta = fs::metadata(&path)?;
        ensure!(meta.is_file(), "Choose a regular disc image");
        Ok(Self {
            path,
            device: meta.dev(),
            inode: meta.ino(),
            bytes: meta.len(),
            modified: meta.mtime(),
            modified_ns: meta.mtime_nsec(),
        })
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Device {
    path: PathBuf,
    number: u64,
    readonly: bool,
    /// Kernel allocation generation, distinct even for the same loop and ISO.
    #[serde(default)]
    disk_sequence: u64,
    backing: Image,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Mount {
    id: u64,
    device: u64,
    path: PathBuf,
    readonly: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    mount_id: String,
    boot: String,
    image: Image,
    state: String,
    device: Option<Device>,
    mount: Option<Mount>,
}
trait System {
    fn run(&self, args: &[OsString]) -> Result<String>;
    fn device(&self, path: &Path) -> Result<Device>;
    fn mounts(&self) -> Result<Vec<Mount>>;
    fn boot(&self) -> Result<String>;
}
struct UDisks;
/// udisksctl ran to its end and reported failure, so it created nothing.
#[derive(Debug)]
struct Refused;
impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("UDisks could not complete the disc operation; check device access and whether it is in use")
    }
}
impl std::error::Error for Refused {}
struct OwnedCli(std::process::Child);
impl Drop for OwnedCli {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl System for UDisks {
    fn run(&self, args: &[OsString]) -> Result<String> {
        let mut output = tempfile::tempfile()?;
        let error = tempfile::tempfile()?;
        let mut child = OwnedCli(
            Command::new("udisksctl")
                .args(args)
                .arg("--no-user-interaction")
                .env("LC_ALL", "C")
                .stdin(Stdio::null())
                .stdout(output.try_clone()?)
                .stderr(error.try_clone()?)
                .spawn()
                .context("UDisks2 is required for read-only disc mounts")?,
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            if let Some(status) = child.0.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline
                || output.metadata()?.len() > 16384
                || error.metadata()?.len() > 16384
            {
                let _ = child.0.kill();
                let _ = child.0.wait();
                bail!("Disc operation did not finish; review its mount before retrying");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        if !status.success() {
            return Err(Refused.into());
        }
        output.rewind()?;
        let mut text = String::new();
        output.take(16385).read_to_string(&mut text)?;
        ensure!(text.len() <= 16384, "Disc operation response is too large");
        Ok(text)
    }
    fn device(&self, path: &Path) -> Result<Device> {
        let name = loop_name(path)?;
        // Allocation identity follows Linux's documented diskseq ABI:
        // https://www.kernel.org/doc/Documentation/ABI/stable/sysfs-block
        let sequence_path = Path::new("/sys/block").join(name).join("diskseq");
        let sequence: u64 = fs::read_to_string(&sequence_path)
            .context("Kernel loop allocation identity is unavailable")?
            .trim()
            .parse()?;
        ensure!(
            sequence > 0,
            "Kernel loop allocation identity is unavailable"
        );
        let meta = fs::metadata(path)?;
        ensure!(
            meta.file_type().is_block_device(),
            "Disc device is not a loop block device"
        );
        let backing =
            fs::read_to_string(Path::new("/sys/block").join(name).join("loop/backing_file"))?;
        let device = Device {
            path: path.into(),
            number: meta.rdev(),
            readonly: fs::read_to_string(Path::new("/sys/block").join(name).join("ro"))?.trim()
                == "1",
            disk_sequence: sequence,
            backing: Image::read(Path::new(backing.trim_end()))?,
        };
        ensure!(
            fs::read_to_string(sequence_path)?.trim().parse::<u64>()? == sequence,
            "Loop allocation changed while checking ownership"
        );
        Ok(device)
    }
    fn mounts(&self) -> Result<Vec<Mount>> {
        parse_mounts(&fs::read_to_string("/proc/self/mountinfo")?)
    }
    fn boot(&self) -> Result<String> {
        Ok(fs::read_to_string("/proc/sys/kernel/random/boot_id")?
            .trim()
            .into())
    }
}
fn loop_name(path: &Path) -> Result<&str> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .context("Invalid loop device")?;
    ensure!(
        path.parent() == Some(Path::new("/dev"))
            && name
                .strip_prefix("loop")
                .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())),
        "Invalid loop device"
    );
    Ok(name)
}
fn loop_from_response(text: &str) -> Result<PathBuf> {
    let paths: Vec<_> = text
        .split_whitespace()
        .filter_map(|word| {
            let path = PathBuf::from(word.trim_end_matches('.'));
            if loop_name(&path).is_ok() {
                Some(path)
            } else {
                None
            }
        })
        .collect();
    ensure!(paths.len() == 1, "UDisks returned an unknown loop device");
    Ok(paths[0].clone())
}
fn unescape(text: &str) -> Result<PathBuf> {
    let mut result = vec![];
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            ensure!(
                index + 3 < bytes.len()
                    && bytes[index + 1..index + 4]
                        .iter()
                        .all(|b| (b'0'..=b'7').contains(b)),
                "Invalid mount path"
            );
            let value = u16::from(bytes[index + 1] - b'0') * 64
                + u16::from(bytes[index + 2] - b'0') * 8
                + u16::from(bytes[index + 3] - b'0');
            ensure!(value > 0 && value <= 255, "Invalid mount path");
            result.push(value as u8);
            index += 4;
        } else {
            result.push(bytes[index]);
            index += 1;
        }
    }
    Ok(PathBuf::from(String::from_utf8(result)?))
}
fn parse_mounts(text: &str) -> Result<Vec<Mount>> {
    ensure!(
        text.len() <= 4 * 1024 * 1024,
        "Mount inventory is too large"
    );
    let mut mounts = vec![];
    for line in text.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        ensure!(fields.len() >= 10, "Invalid mount inventory");
        let (major, minor) = fields[2].split_once(':').context("Invalid mount device")?;
        let major: u32 = major.parse()?;
        let minor: u32 = minor.parse()?;
        mounts.push(Mount {
            id: fields[0].parse()?,
            device: libc::makedev(major, minor),
            path: unescape(fields[4])?,
            readonly: fields[5].split(',').any(|v| v == "ro"),
        });
    }
    Ok(mounts)
}
fn safe_id(id: &str) -> Result<()> {
    ensure!(
        id.strip_prefix("disc-")
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()),
        "Invalid disc mount identity"
    );
    Ok(())
}
fn record_path(root: &Path, id: &str) -> Result<PathBuf> {
    safe_id(id)?;
    Ok(root.join("disc-mounts").join(format!("{id}.json")))
}
fn save(root: &Path, record: &Record) -> Result<()> {
    super::jobs::persist(&record_path(root, &record.mount_id)?, record)
}
fn load(root: &Path, id: &str) -> Result<Record> {
    let value = super::jobs::read(&record_path(root, id)?)?.context("Disc mount is unavailable")?;
    let record: Record = serde_json::from_value(value)?;
    ensure!(record.mount_id == id, "Disc mount record changed");
    Ok(record)
}
/// The installers on a disc, the top folder read whole and first: the depth and entry limits
/// and unreadable folders only end the search below it.
fn installers(path: &Path) -> Vec<PathBuf> {
    let mut result = vec![];
    let mut count = 0;
    let mut folders = VecDeque::from([(path.to_path_buf(), 0)]);
    while let Some((folder, depth)) = folders.pop_front() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            count += 1;
            if depth > 0 && count > 10000 {
                folders.clear();
                break;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() && depth < 8 {
                folders.push_back((entry.path(), depth + 1));
            } else if kind.is_file()
                && entry
                    .path()
                    .extension()
                    .and_then(|v| v.to_str())
                    .is_some_and(|v| v.eq_ignore_ascii_case("exe") || v.eq_ignore_ascii_case("msi"))
            {
                result.push(entry.path());
            }
        }
    }
    result.sort();
    result
}
fn view(record: &Record, system: &dyn System) -> serde_json::Value {
    let matching = record.boot == system.boot().unwrap_or_default()
        && record.device.as_ref().is_some_and(|device| {
            system
                .device(&device.path)
                .is_ok_and(|current| current == *device)
        });
    let mount_matches = match &record.mount {
        Some(mount) => system.mounts().is_ok_and(|mounts| mounts.contains(mount)),
        None => record.device.as_ref().is_some_and(|device| {
            system
                .mounts()
                .is_ok_and(|mounts| !mounts.iter().any(|mount| mount.device == device.number))
        }),
    };
    let readonly = record.device.as_ref().is_some_and(|device| device.readonly)
        && record.mount.as_ref().is_none_or(|mount| mount.readonly);
    serde_json::json!({"mountId":record.mount_id,"image":record.image.path,"state":record.state,"mountPath":record.mount.as_ref().map(|m|&m.path),"readonly":readonly,"canUnmount":matching&&mount_matches&&matches!(record.state.as_str(),"mounted"|"loopReady"),"installers":record.mount.as_ref().and_then(|m|if matching&&mount_matches{Some(installers(&m.path))}else{None}).unwrap_or_default()})
}
fn mount_with(root: &Path, image: &Path, system: &dyn System) -> Result<serde_json::Value> {
    ensure!(
        image.is_absolute()
            && !image
                .as_os_str()
                .as_encoded_bytes()
                .iter()
                .any(|b| b.is_ascii_control()),
        "Choose an absolute disc image path"
    );
    ensure!(
        image
            .extension()
            .and_then(|v| v.to_str())
            .is_some_and(|v| v.eq_ignore_ascii_case("iso") || v.eq_ignore_ascii_case("img")),
        "Choose an ISO or IMG disc image"
    );
    let image = Image::read(image)?;
    let _pinned = fs::File::open(&image.path)?;
    let mut record = Record {
        mount_id: format!("disc-{}", uuid::Uuid::new_v4()),
        boot: system.boot()?,
        image: image.clone(),
        state: "creating".into(),
        device: None,
        mount: None,
    };
    save(root, &record)?;
    let result = attach(root, &mut record, system);
    // Only a loop-setup that UDisks refused made no device. After a setup that succeeded or did
    // not finish, a loop device may exist, so the record stays listed for the owner to review.
    if let Err(error) = &result
        && record.device.is_none()
        && error.is::<Refused>()
    {
        let _ = fs::remove_file(record_path(root, &record.mount_id)?);
    }
    result
}
fn attach(root: &Path, record: &mut Record, system: &dyn System) -> Result<serde_json::Value> {
    let image = record.image.clone();
    let response = system.run(&[
        "loop-setup".into(),
        "--read-only".into(),
        "--file".into(),
        image.path.as_os_str().to_owned(),
    ])?;
    let device = system.device(&loop_from_response(&response)?)?;
    ensure!(
        device.readonly && device.backing == image && Image::read(&image.path)? == image,
        "Disc image changed while mounting"
    );
    record.device = Some(device.clone());
    record.state = "loopReady".into();
    save(root, record)?;
    ensure!(
        !system
            .mounts()?
            .iter()
            .any(|mount| mount.device == device.number),
        "The new loop device was mounted outside this operation; review it before continuing"
    );
    system.run(&[
        "mount".into(),
        "--block-device".into(),
        device.path.as_os_str().to_owned(),
        "--options".into(),
        "ro,nosuid,nodev,noexec".into(),
    ])?;
    let mounts: Vec<_> = system
        .mounts()?
        .into_iter()
        .filter(|mount| mount.device == device.number)
        .collect();
    ensure!(
        mounts.len() == 1 && mounts[0].readonly && mounts[0].path.is_absolute(),
        "Read-only disc mount could not be verified"
    );
    record.mount = Some(mounts[0].clone());
    record.state = "mounted".into();
    save(root, record)?;
    Ok(view(record, system))
}
fn unmount_with(root: &Path, id: &str, system: &dyn System) -> Result<serde_json::Value> {
    let mut record = load(root, id)?;
    ensure!(
        matches!(record.state.as_str(), "mounted" | "loopReady"),
        "This disc operation has already finished"
    );
    ensure!(
        record.boot == system.boot()?,
        "Disc mount belongs to another host boot; inspect it in the system disk utility"
    );
    let device = record
        .device
        .clone()
        .context("Disc creation was interrupted before its device was recorded")?;
    ensure!(
        device.disk_sequence > 0,
        "This record has no verified loop allocation identity; use the system disk utility"
    );
    ensure!(
        system.device(&device.path)? == device,
        "Disc device changed; its current owner was preserved"
    );
    if let Some(mount) = &record.mount {
        ensure!(
            system.mounts()?.iter().any(|current| current == mount),
            "Disc mount changed; its current owner was preserved"
        );
        system.run(&[
            "unmount".into(),
            "--block-device".into(),
            device.path.as_os_str().to_owned(),
        ])?;
        ensure!(
            !system
                .mounts()?
                .iter()
                .any(|mount| mount.device == device.number),
            "Disc is still mounted"
        );
        record.mount = None;
        record.state = "loopReady".into();
        save(root, &record)?;
    }
    ensure!(
        system.device(&device.path)? == device
            && !system
                .mounts()?
                .iter()
                .any(|mount| mount.device == device.number),
        "Disc device is in use or changed"
    );
    system.run(&[
        "loop-delete".into(),
        "--block-device".into(),
        device.path.as_os_str().to_owned(),
    ])?;
    record.state = "unmounted".into();
    save(root, &record)?;
    Ok(view(&record, system))
}
pub fn mount(root: &Path, image: &Path) -> Result<serde_json::Value> {
    mount_with(root, image, &UDisks)
}
pub fn unmount(root: &Path, id: &str) -> Result<serde_json::Value> {
    unmount_with(root, id, &UDisks)
}
pub fn list(root: &Path) -> Result<Vec<serde_json::Value>> {
    list_with(root, &UDisks)
}
/// Drops records that can no longer own anything: finished ones, and any from another boot,
/// since loop devices and mounts never outlive a boot. Files that are not records are skipped.
fn list_with(root: &Path, system: &dyn System) -> Result<Vec<serde_json::Value>> {
    let path = root.join("disc-mounts");
    if !path.try_exists()? {
        return Ok(vec![]);
    }
    let boot = system.boot().ok();
    let mut records = vec![];
    for entry in fs::read_dir(path)? {
        let path = entry?.path();
        let Some(id) = path
            .file_stem()
            .and_then(|v| v.to_str())
            .filter(|id| safe_id(id).is_ok())
        else {
            continue;
        };
        let record = match load(root, id) {
            Ok(record) => record,
            Err(error) => {
                mygs_library::log::line(
                    "discs",
                    &format!("MyGS discs: skipped an unreadable mount record: {error:#}"),
                );
                continue;
            }
        };
        if record.state == "unmounted" || boot.as_ref().is_some_and(|boot| *boot != record.boot) {
            let _ = fs::remove_file(&path);
            continue;
        }
        records.push(view(&record, system));
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    struct Fake {
        image: Image,
        mount: PathBuf,
        phase: Cell<u8>,
        mount_id: Cell<u64>,
        sequence: Cell<u64>,
        commands: RefCell<Vec<Vec<OsString>>>,
    }
    impl System for Fake {
        fn run(&self, args: &[OsString]) -> Result<String> {
            self.commands.borrow_mut().push(args.to_vec());
            match args[0].to_str().unwrap() {
                "loop-setup"
                    if args
                        .iter()
                        .any(|arg| arg.to_string_lossy().ends_with("refused.iso")) =>
                {
                    Err(Refused.into())
                }
                "loop-setup" => {
                    self.phase.set(1);
                    Ok("Mapped image as /dev/loop42.\n".into())
                }
                "mount" => {
                    self.phase.set(2);
                    Ok("mounted".into())
                }
                "unmount" => {
                    self.phase.set(1);
                    Ok("unmounted".into())
                }
                "loop-delete" => {
                    self.phase.set(0);
                    Ok("deleted".into())
                }
                _ => bail!("unexpected command"),
            }
        }
        fn device(&self, path: &Path) -> Result<Device> {
            ensure!(self.phase.get() > 0, "Device is absent");
            Ok(Device {
                path: path.into(),
                number: libc::makedev(7, 42),
                readonly: true,
                disk_sequence: self.sequence.get(),
                backing: self.image.clone(),
            })
        }
        fn mounts(&self) -> Result<Vec<Mount>> {
            Ok(if self.phase.get() == 2 {
                vec![Mount {
                    id: self.mount_id.get(),
                    device: libc::makedev(7, 42),
                    path: self.mount.clone(),
                    readonly: true,
                }]
            } else {
                vec![]
            })
        }
        fn boot(&self) -> Result<String> {
            Ok("fixture-boot".into())
        }
    }
    fn fixture() -> (tempfile::TempDir, PathBuf, Fake) {
        let temp = tempfile::tempdir().unwrap();
        let image = temp.path().join("disc with spaces.iso");
        fs::write(&image, b"original ISO bytes").unwrap();
        let mount = temp.path().join("read only disc");
        fs::create_dir(&mount).unwrap();
        fs::write(mount.join("setup.exe"), b"fixture installer").unwrap();
        let fake = Fake {
            image: Image::read(&image).unwrap(),
            mount,
            phase: Cell::new(0),
            mount_id: Cell::new(91),
            sequence: Cell::new(100),
            commands: RefCell::new(vec![]),
        };
        (temp, image, fake)
    }
    #[test]
    fn readonly_mount_journals_ownership_and_unmounts_only_its_recorded_device() {
        let (temp, image, system) = fixture();
        let root = temp.path().join("config");
        let result = mount_with(&root, &image, &system).unwrap();
        assert_eq!(result["readonly"], true);
        assert_eq!(result["installers"].as_array().unwrap().len(), 1);
        let commands = system.commands.borrow();
        assert!(commands[0].contains(&OsString::from("--read-only")));
        assert!(commands[1].contains(&OsString::from("ro,nosuid,nodev,noexec")));
        drop(commands);
        let id = result["mountId"].as_str().unwrap();
        assert_eq!(load(&root, id).unwrap().state, "mounted");
        unmount_with(&root, id, &system).unwrap();
        assert_eq!(load(&root, id).unwrap().state, "unmounted");
        assert_eq!(system.phase.get(), 0);
        assert_eq!(fs::read(image).unwrap(), b"original ISO bytes");
    }
    #[test]
    fn a_deep_or_very_full_disc_still_lists_its_installers() {
        let (temp, image, system) = fixture();
        let deep = system.mount.join("1/2/3/4/5/6/7/8/9");
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("too-deep.exe"), b"").unwrap();
        fs::write(system.mount.join("1/tool.msi"), b"").unwrap();
        let installers = || {
            let listed = mount_with(&temp.path().join("config"), &image, &system).unwrap();
            system.phase.set(0);
            serde_json::from_value::<Vec<PathBuf>>(listed["installers"].clone()).unwrap()
        };
        assert_eq!(
            installers(),
            [
                system.mount.join("1/tool.msi"),
                system.mount.join("setup.exe")
            ]
        );
        let full = system.mount.join("1/2/data");
        fs::create_dir(&full).unwrap();
        for file in 0..10_001 {
            fs::write(full.join(file.to_string()), b"").unwrap();
        }
        assert!(installers().contains(&system.mount.join("setup.exe")));
    }
    #[test]
    fn changed_mount_identity_is_retained_without_an_unmount_command() {
        let (temp, image, system) = fixture();
        let root = temp.path().join("config");
        let mounted = mount_with(&root, &image, &system).unwrap();
        let count = system.commands.borrow().len();
        system.mount_id.set(92);
        assert!(unmount_with(&root, mounted["mountId"].as_str().unwrap(), &system).is_err());
        assert_eq!(system.commands.borrow().len(), count);
        assert_eq!(system.phase.get(), 2);
    }
    #[test]
    fn mountinfo_paths_are_decoded_without_shell_parsing() {
        let rows = parse_mounts(
            "91 1 7:42 / /run/media/Disc\\040One ro,nosuid,nodev,noexec - iso9660 /dev/loop42 ro\n",
        )
        .unwrap();
        assert_eq!(rows[0].path, Path::new("/run/media/Disc One"));
        assert!(rows[0].readonly);
        assert!(loop_from_response("/dev/sda").is_err());
        assert!(unescape("/bad\\777").is_err());
    }
    #[test]
    fn completed_mount_id_cannot_delete_another_apps_reallocated_loop() {
        let (temp, image, system) = fixture();
        let root = temp.path().join("config");
        let mounted = mount_with(&root, &image, &system).unwrap();
        let id = mounted["mountId"].as_str().unwrap();
        unmount_with(&root, id, &system).unwrap();
        system.phase.set(1);
        let commands = system.commands.borrow().len();
        assert!(unmount_with(&root, id, &system).is_err());
        assert_eq!(system.commands.borrow().len(), commands);
        assert_eq!(system.phase.get(), 1);
    }

    #[test]
    fn listing_prunes_finished_and_other_boot_records_and_skips_stray_files() {
        let (temp, image, system) = fixture();
        let root = temp.path().join("config");
        let live = mount_with(&root, &image, &system).unwrap();
        let live_id = live["mountId"].as_str().unwrap();
        let mut old = load(&root, live_id).unwrap();
        let dir = root.join("disc-mounts");
        for (state, boot) in [("mounted", "earlier-boot"), ("unmounted", "fixture-boot")] {
            old.mount_id = format!("disc-{}", uuid::Uuid::new_v4());
            old.state = state.into();
            old.boot = boot.into();
            save(&root, &old).unwrap();
        }
        fs::write(dir.join(".tmpabc"), b"partial").unwrap();
        let listed = list_with(&root, &system).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["mountId"], live_id);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    }
    #[test]
    fn a_refused_loop_setup_leaves_no_record() {
        let (temp, _, system) = fixture();
        let root = temp.path().join("config");
        let refused = temp.path().join("refused.iso");
        fs::write(&refused, b"refused ISO bytes").unwrap();
        assert!(mount_with(&root, &refused, &system).is_err());
        assert!(list_with(&root, &system).unwrap().is_empty());
        assert_eq!(fs::read_dir(root.join("disc-mounts")).unwrap().count(), 0);
    }
    #[test]
    fn a_mount_that_fails_after_loop_setup_stays_listed() {
        let (temp, _, system) = fixture();
        let root = temp.path().join("config");
        let other = temp.path().join("other.iso");
        fs::write(&other, b"other ISO bytes").unwrap();
        // The fake maps the fixture image, so the new device does not back this one: a loop
        // device exists that MyGS cannot prove it owns.
        assert!(mount_with(&root, &other, &system).is_err());
        let listed = list_with(&root, &system).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["state"], "creating");
        assert_eq!(listed[0]["canUnmount"], false);
    }
    #[test]
    fn interrupted_loop_cleanup_rejects_a_new_allocation_of_the_same_image() {
        let (temp, image, system) = fixture();
        let root = temp.path().join("config");
        let mounted = mount_with(&root, &image, &system).unwrap();
        let id = mounted["mountId"].as_str().unwrap();
        let mut record = load(&root, id).unwrap();
        record.mount = None;
        record.state = "loopReady".into();
        save(&root, &record).unwrap();
        system.phase.set(1);
        system.sequence.set(101);
        let commands = system.commands.borrow().len();
        assert!(unmount_with(&root, id, &system).is_err());
        assert_eq!(system.commands.borrow().len(), commands);
        assert_eq!(system.phase.get(), 1);
    }
}
