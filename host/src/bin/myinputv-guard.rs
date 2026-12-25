//! Independent owner of a physical output fd; producer death closes only its pipe.
use anyhow::{Context, Result, ensure};
use std::{
    fs::{File, OpenOptions},
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
    time::Duration,
};
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().collect();
    ensure!(
        args.len() == 3,
        "usage: myinputv-guard /dev/hidrawN EXPECTED_IDENTITY"
    );
    let identity = args[2].to_str().context("invalid controller identity")?;
    ensure!(
        identity.len() == 64 && identity.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid controller identity"
    );
    let root = std::env::var_os("XDG_RUNTIME_DIR").context("private runtime directory required")?;
    let root = Path::new(&root);
    let metadata = std::fs::symlink_metadata(root)?;
    ensure!(
        metadata.is_dir() && !metadata.file_type().is_symlink() && metadata.mode() & 0o077 == 0,
        "runtime directory is not private"
    );
    let ownership: File = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(root.join(format!("mygs-controller-{identity}.lock")))?;
    let lock_metadata = ownership.metadata()?;
    ensure!(
        lock_metadata.is_file() && lock_metadata.permissions().mode() & 0o077 == 0,
        "controller ownership file must be private and regular"
    );
    ownership
        .try_lock()
        .context("native controller already owned by another MyGS process")?;
    let mut sink = myinput::rawhid::VerifiedUsbOutput::open(Path::new(&args[1]), identity)?;
    // No motor command can arrive before the parent sees this readiness reply.
    std::io::stdout().write_all(b"READY\n")?;
    std::io::stdout().flush()?;
    let result = myinput::report_guard::run_report_guard(
        myinput::report_guard::stdin_file()?,
        &mut sink,
        Duration::from_millis(250),
    );
    drop(sink);
    drop(ownership);
    result
}
