//! Internal native capture process; no source-selection command-line interface.
fn main() -> anyhow::Result<()> {
    mss_capture::run_capture_worker()
}
