//! Independent guardian process; not a network service.
use anyhow::{Result, bail};
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.first().is_some_and(|a| a == mygs_host::mynav::FLAG) {
        std::process::exit(mygs_host::mynav::run(&args[1..])?);
    }
    // A streamed game's device view (`mygs_host::stream_controller_devices`), or a local
    // takeover's, which falls back to playing without it.
    use mygs_host::stream_controller_devices::{FLAG, LOCAL_FLAG, run_view, run_view_or_native};
    if let Some(flag) = args.first().filter(|a| *a == FLAG || *a == LOCAL_FLAG) {
        if args.len() < 4 || args[2] != "--" {
            bail!("usage: myguardian --device-view SOCKET -- PROGRAM [ARGS]")
        }
        let run = if flag == LOCAL_FLAG {
            run_view_or_native
        } else {
            run_view
        };
        let code = run(
            std::path::Path::new(&args[1]),
            std::path::Path::new(&args[3]),
            &args[4..],
        )?;
        std::process::exit(code);
    }
    if args.first().is_some_and(|a| {
        a == "--job" || a == "--job-cleanup" || a == "--job-lines" || a == "--job-cleanup-lines"
    }) {
        if args.len() < 9
            || args[1] != "--monitor-fd"
            || args[3] != "--progress-fd"
            || args[5] != "--resource-root"
            || args[7] != "--"
        {
            bail!(
                "usage: myguardian --job --monitor-fd FD --progress-fd FD --resource-root NEW_PATH -- PROGRAM [ARGS]"
            )
        }
        let mode = args[0].to_str();
        // A cleanup job has its own deadline even when the controlling task goes away.
        let cleanup = matches!(mode, Some("--job-cleanup" | "--job-cleanup-lines"));
        // A lines job's worker reports plain stdout lines and its exit code is returned.
        let lines = matches!(mode, Some("--job-lines" | "--job-cleanup-lines"));
        let code = mygs_host::guardian::run_job(
            descriptor(&args[2])?,
            descriptor(&args[4])?,
            std::path::Path::new(&args[6]),
            std::path::Path::new(&args[8]),
            &args[9..],
            cleanup,
            lines,
        )?;
        std::process::exit(code);
    }
    if args.len() < 6
        || args[0] != "--monitor-fd"
        || args[2] != "--resource-root"
        || args[4] != "--"
    {
        bail!("usage: myguardian --monitor-fd FD --resource-root NEW_PATH -- PROGRAM [ARGS]")
    }
    let code = mygs_host::guardian::run(
        descriptor(&args[1])?,
        std::path::Path::new(&args[3]),
        std::path::Path::new(&args[5]),
        &args[6..],
    )?;
    std::process::exit(code);
}

fn descriptor(arg: &std::ffi::OsStr) -> Result<i32> {
    Ok(arg
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("invalid descriptor"))?
        .parse()?)
}
