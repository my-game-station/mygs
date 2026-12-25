//! Safe guard test helper: writes only a newly-created regular log file, never HID.
use anyhow::{Result, ensure};
use myinput::report_guard::{HidReportSink, run_report_guard, stdin_file};
use std::{
    fs::{File, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    time::Duration,
};
struct LogSink(File);
impl HidReportSink for LogSink {
    fn write_report(&mut self, report: &[u8]) -> Result<()> {
        serde_json::to_writer(&mut self.0, report)?;
        self.0.write_all(b"\n")?;
        self.0.flush()?;
        Ok(())
    }
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().collect();
    ensure!(args.len() == 3, "fixture needs regular sink and lock paths");
    let mut options = OpenOptions::new();
    options
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW);
    let file = options.open(&args[1])?;
    ensure!(
        file.metadata()?.is_file(),
        "fixture accepts regular output only"
    );
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(&args[2])?;
    ensure!(lock.metadata()?.is_file(), "fixture lock must be regular");
    lock.try_lock()?;
    std::io::stdout().write_all(b"READY\n")?;
    std::io::stdout().flush()?;
    let result = run_report_guard(
        stdin_file()?,
        &mut LogSink(file),
        Duration::from_millis(250),
    );
    drop(lock);
    result
}
