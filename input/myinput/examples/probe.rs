fn main() {
    println!("uinput_read_write={}", myinput::probe_uinput().is_ok());
    for (path, device) in evdev::enumerate() {
        let is_pad = device
            .supported_keys()
            .is_some_and(|keys| keys.contains(evdev::KeyCode::BTN_SOUTH));
        if is_pad {
            println!(
                "controller={} name={:?} rumble={}",
                path.display(),
                device.name(),
                device
                    .supported_ff()
                    .is_some_and(|ff| ff.contains(evdev::FFEffectCode::FF_RUMBLE))
            );
        }
    }
}
