fn main() -> anyhow::Result<()> {
    let mut pad = myinput::LinuxInjector::new()?;
    std::thread::sleep(std::time::Duration::from_millis(500));
    for path in pad.event_nodes()? {
        println!(
            "owned node {} open={:?}",
            path.display(),
            evdev::Device::open(&path).map(|_| ())
        );
        let output = std::process::Command::new("udevadm")
            .args(["info", "--query=property", "--name"])
            .arg(&path)
            .output()?;
        println!("{}", String::from_utf8_lossy(&output.stdout));
    }
    Ok(())
}
