//! Owned synthetic UHID pads against the real kernel drivers. Not hardware dumps.
use anyhow::{Context, Result, ensure};
use myinput::{rawhid::DualSenseHidOffer, uhid::UhidDualSense};
use std::time::Duration;
fn synthetic_offer() -> DualSenseHidOffer {
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    myinput::virtual_dualsense::synthetic_offer(
        format!("{time:016x}").repeat(4),
        [2, 0, 0, 0, 0, 42],
    )
}
#[tokio::test]
#[ignore = "creates only an owned synthetic Sony UHID device; requires existing hid_playstation module and /dev/uhid ACL"]
async fn kernel_native_usb_hid_enumerates_gamepad_sensors_touch_and_raw_output() -> Result<()> {
    ensure!(
        std::path::Path::new("/sys/module/hid_playstation").exists(),
        "fixture requires the native driver to be already loaded; it will not load modules"
    );
    let offer = synthetic_offer();
    offer.validate()?;
    // Declared before the pad, so a failing test drops the pad first and its releases stay held too.
    let mut held;
    let mut device = UhidDualSense::create(offer)?;
    let ready = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let _ = device.poll_outputs()?;
            let ready = device.readiness()?;
            if ready.driver.as_deref() == Some("playstation")
                && ready.event_nodes.len() >= 3
                && !ready.hidraw_nodes.is_empty()
            {
                return Ok::<_, anyhow::Error>(ready);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .context("kernel driver did not enumerate native USB HID interfaces")??;
    eprintln!("native fixture readiness: {ready:?}");
    let sys = ready
        .sysfs_path
        .as_ref()
        .context("owned hid path missing")?;
    let names = std::fs::read_dir(sys.join("input"))?
        .flatten()
        .filter_map(|entry| std::fs::read_to_string(entry.path().join("name")).ok())
        .collect::<Vec<_>>();
    eprintln!("native input names: {names:?}");
    ensure!(
        names.iter().any(|n| n.contains("Motion Sensors"))
            && names.iter().any(|n| n.contains("Touchpad")),
        "native sensor/touch interfaces missing"
    );
    let mut report = [0u8; 64];
    report[0] = 1;
    report[1..5].fill(128);
    report[1] = 192;
    report[8] = 0x28;
    report[32..43].fill(0x80);
    report[15..17].copy_from_slice(&500i16.to_le_bytes());
    report[25..27].copy_from_slice(&8192i16.to_le_bytes());
    let mut gamepad = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            for path in &ready.event_nodes {
                if let Ok(device) = evdev::Device::open(path)
                    && device
                        .supported_keys()
                        .is_some_and(|keys| keys.contains(evdev::KeyCode::BTN_SOUTH))
                    && device
                        .supported_ff()
                        .is_some_and(|ff| ff.contains(evdev::FFEffectCode::FF_RUMBLE))
                {
                    return Ok::<_, anyhow::Error>(device);
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .context("owned native gamepad/FF node inaccessible after udev grace")??;
    // Ours alone until the end: a desktop takes a pad's buttons as keys (KWin does).
    let path = ready
        .event_nodes
        .iter()
        .find(|path| {
            evdev::Device::open(path).is_ok_and(|d| {
                d.unique_name() == gamepad.unique_name() && d.name() == gamepad.name()
            })
        })
        .context("owned gamepad node missing")?;
    held = evdev::Device::open(path)?;
    held.grab()?;
    device.send_input(&report)?;
    ensure!(
        gamepad.get_key_state()?.contains(evdev::KeyCode::BTN_SOUTH),
        "native USB input report did not reach gamepad"
    );
    ensure!(
        gamepad
            .get_absinfo()?
            .any(|(code, info)| code == evdev::AbsoluteAxisCode::ABS_X && info.value() == 192),
        "native USB stick report did not reach kernel"
    );
    let effect = tokio::task::spawn_blocking(move || -> Result<evdev::FFEffect> {
        let mut effect = gamepad.upload_ff_effect(evdev::FFEffectData {
            direction: 0,
            trigger: evdev::FFTrigger {
                button: 0,
                interval: 0,
            },
            replay: evdev::FFReplay {
                length: 150,
                delay: 0,
            },
            kind: evdev::FFEffectKind::Rumble {
                strong_magnitude: 40000,
                weak_magnitude: 15000,
            },
        })?;
        effect.play(1)?;
        Ok(effect)
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            for report in device.poll_outputs()? {
                if report[0] == 2 && (report[3] > 0 || report[4] > 0) {
                    return Ok::<_, anyhow::Error>(());
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .context("native kernel rumble output was not forwarded")??;
    let mut effect = effect.await??;
    effect.stop()?;
    drop(effect);
    let api = hidapi::HidApi::new()?;
    let mut opened = None;
    for path in &ready.hidraw_nodes {
        if let Ok(handle) = api.open_path(&std::ffi::CString::new(
            path.as_os_str().as_encoded_bytes(),
        )?) {
            opened = Some(handle);
            break;
        }
    }
    let raw = opened.context("owned native hidraw node is not accessible")?;
    let mut output = [0u8; 48];
    output[0] = 2;
    output[1] = 0x0c;
    output[11] = 5;
    output[22] = 5;
    output[2] = 4;
    output[45..48].copy_from_slice(&[10, 20, 30]);
    let expected = output;
    let mut foreign = [0u8; 32];
    foreign[0] = 5; // a DualShock 4's report: ignored, and the device stays
    let writing = tokio::task::spawn_blocking(move || {
        raw.write(&foreign)?;
        raw.write(&output)
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            for output in device.poll_outputs()? {
                ensure!(output[0] == 2, "a foreign output report was forwarded");
                if output == expected {
                    return Ok::<_, anyhow::Error>(());
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .context("native output report did not cross kernel UHID")??;
    writing.await??;
    device.neutralize()?;
    Ok(())
}

fn stage_two_identity(index: u8) -> (String, [u8; 6]) {
    let session = format!(
        "{:016x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64
    )
    .repeat(4);
    myinput::virtual_dualsense::emulator_identity(&session, index)
}

fn gamepad(ready: &myinput::uhid::NativeHidReadiness) -> Result<evdev::Device> {
    ready
        .event_nodes
        .iter()
        .filter_map(|p| evdev::Device::open(p).ok())
        .find(|d| {
            d.supported_keys()
                .is_some_and(|keys| keys.contains(evdev::KeyCode::BTN_SOUTH))
        })
        .context("owned kernel gamepad is missing")
}

fn owned_hidraw(ready: &myinput::uhid::NativeHidReadiness) -> Result<hidapi::HidDevice> {
    let api = hidapi::HidApi::new()?;
    let path = ready
        .hidraw_nodes
        .first()
        .context("owned hidraw is missing")?;
    Ok(api.open_path(&std::ffi::CString::new(
        path.as_os_str().as_encoded_bytes(),
    )?)?)
}

#[test]
#[ignore = "creates an owned virtual DualShock 4; needs /dev/uhid and native Sony driver"]
fn stage_two_dualshock4_usb_round_trip() -> Result<()> {
    use evdev::{AbsoluteAxisCode as Abs, KeyCode as Key};
    use myinput::virtual_dualshock4::{DUALSHOCK4_ID, VirtualDualShock4};
    use myinput::{ControllerBattery, ControllerState, Feedback, TouchContact};
    let (session, mac) = stage_two_identity(0x4d);
    let mut pad = VirtualDualShock4::create(session, mac)?;
    let ready = pad.readiness()?;
    let gamepad = gamepad(&ready)?;
    let id = gamepad.input_id();
    assert_eq!((id.vendor(), id.product()), DUALSHOCK4_ID);
    assert_eq!(id.bus_type(), evdev::BusType::BUS_USB);
    let sys = ready
        .sysfs_path
        .as_ref()
        .context("owned HID path missing")?;
    let inputs = std::fs::read_dir(sys.join("input"))?
        .flatten()
        .filter_map(|node| {
            let name = std::fs::read_to_string(node.path().join("name")).ok()?;
            Some((node.path(), name))
        })
        .collect::<Vec<_>>();
    assert!(
        inputs
            .iter()
            .any(|(_, name)| name.contains("Motion Sensors"))
    );
    let (touch, name) = inputs
        .iter()
        .find(|(_, name)| name.trim().ends_with("Touchpad"))
        .context("virtual DualShock 4 touchpad input missing")?;
    // The packaged udev rule matches this name and its virtual UHID path.
    assert_eq!(name.trim(), "MyGS Remote DualShock 4 USB Touchpad");
    assert!(
        touch
            .canonicalize()?
            .starts_with("/sys/devices/virtual/misc/uhid")
    );
    let event = std::fs::read_dir(touch)?
        .flatten()
        .map(|node| node.file_name())
        .find(|name| name.to_string_lossy().starts_with("event"))
        .context("virtual DualShock 4 touchpad event node missing")?;
    let touch_isolated = match evdev::Device::open(std::path::Path::new("/dev/input").join(event)) {
        Ok(mut device) => {
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while !pad.readiness()?.touch_isolated {
                ensure!(
                    std::time::Instant::now() < deadline,
                    "virtual DualShock 4 touchpad was not grabbed"
                );
                pad.feedback()?;
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(
                device
                    .grab()
                    .expect_err("touchpad grab must be exclusive")
                    .kind(),
                std::io::ErrorKind::ResourceBusy
            );
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            eprintln!("virtual DualShock 4 touchpad node lacks access; checking suppression");
            assert!(!pad.readiness()?.touch_isolated);
            false
        }
        Err(error) => return Err(error).context("opening the virtual DualShock 4 touchpad"),
    };

    let raw = owned_hidraw(&ready)?;
    pad.apply(&ControllerState {
        buttons: 1 | 1 << 13,
        left_stick: [1., 0.],
        gyro: Some([1f32.to_radians(), 0., 0.]),
        battery: Some(ControllerBattery {
            percent: 85,
            charging: true,
        }),
        touchpad: vec![
            TouchContact {
                id: 0,
                x: 0.25,
                y: 0.25,
                pressure: 1.,
            },
            TouchContact {
                id: 1,
                x: 0.75,
                y: 0.75,
                pressure: 1.,
            },
        ],
        ..Default::default()
    })?;
    let mut report = [0u8; 64];
    assert_eq!(raw.read_timeout(&mut report, 1000)?, 64);
    assert_eq!(report[30], 0x18);
    assert_eq!(report[7] & 2 != 0, touch_isolated);
    assert_eq!(
        (report[35], report[39]),
        if touch_isolated { (0, 1) } else { (0x80, 0x81) }
    );
    assert_eq!(i16::from_le_bytes([report[13], report[14]]), 16);
    assert!(gamepad.get_key_state()?.contains(Key::BTN_SOUTH));
    assert!(
        gamepad
            .get_absinfo()?
            .any(|(code, info)| code == Abs::ABS_X && info.value() == 255)
    );

    let mut output = [0; 32];
    output[..9].copy_from_slice(&[5, 3, 0, 0, 20, 40, 31, 63, 95]);
    assert_eq!(raw.write(&output)?, output.len());
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut rumble = false;
    let mut light = false;
    while !(rumble && light) {
        for feedback in pad.feedback()? {
            rumble |= matches!(
                feedback,
                Feedback::Rumble {
                    strong: 10280,
                    weak: 5140,
                    ..
                }
            );
            light |= matches!(feedback, Feedback::Light { rgb: [31, 63, 95] });
        }
        ensure!(
            std::time::Instant::now() < deadline,
            "virtual DualShock 4 USB feedback timed out"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    pad.release()?;
    assert!(!gamepad.get_key_state()?.contains(Key::BTN_SOUTH));
    Ok(())
}

#[test]
#[ignore = "creates an owned virtual DualSense Edge; requires hid_playstation with Edge extra keys"]
fn stage_two_dualsense_edge_usb_round_trip() -> Result<()> {
    use evdev::KeyCode as Key;
    use myinput::ControllerState;
    use myinput::virtual_dualsense::{DUALSENSE_EDGE_ID, TypedDualSense, create_device_for};
    let (session, mac) = stage_two_identity(0x5e);
    let mut pad = create_device_for(session, mac, true)?;
    let gamepad = gamepad(&pad.readiness()?)?;
    let id = gamepad.input_id();
    assert_eq!((id.vendor(), id.product()), DUALSENSE_EDGE_ID);
    let mut encoder = TypedDualSense::new(Default::default());
    for (bit, key) in [
        (16, Key::BTN_TRIGGER_HAPPY4),
        (17, Key::BTN_TRIGGER_HAPPY3),
        (18, Key::BTN_TRIGGER_HAPPY2),
        (19, Key::BTN_TRIGGER_HAPPY1),
    ] {
        let state = ControllerState {
            buttons: 1 << bit,
            ..Default::default()
        };
        pad.send_input(&encoder.input_for(&state, true)?)?;
        assert!(gamepad.get_key_state()?.contains(key), "Edge key {key:?}");
    }
    pad.neutralize()?;
    assert!(!gamepad.get_key_state()?.contains(Key::BTN_TRIGGER_HAPPY1));
    Ok(())
}

#[test]
#[ignore = "creates a virtual Switch Pro; needs /dev/uhid and the native hid-nintendo driver"]
fn switch_pro_usb_round_trip() -> Result<()> {
    use evdev::{AbsoluteAxisCode as Abs, BusType, Device, KeyCode as Key};
    use myinput::virtual_switch_pro::{SWITCH_PRO_ID, SWITCH_PRO_NAME, VirtualSwitchPro};
    use myinput::{ControllerState, Feedback};

    let session = synthetic_offer().session_id;
    let mut pad = VirtualSwitchPro::create(session, [2, 0, 0, 0, 0, 9])?;
    let ready = pad.readiness()?;
    assert_eq!(ready.driver.as_deref(), Some("nintendo"));
    let node = |name: &str| {
        ready.event_nodes.iter().find(|path| {
            std::fs::read_to_string(
                std::path::Path::new("/sys/class/input")
                    .join(path.file_name().unwrap())
                    .join("device/name"),
            )
            .is_ok_and(|actual| actual.trim() == name)
        })
    };
    let mut gamepad =
        Device::open(node(SWITCH_PRO_NAME).context("missing Switch Pro gamepad node")?)?;
    let imu = node(&format!("{SWITCH_PRO_NAME} (IMU)")).context("missing Switch Pro IMU node")?;
    let id = gamepad.input_id();
    assert_eq!(id.bus_type(), BusType::BUS_USB);
    assert_eq!((id.vendor(), id.product()), SWITCH_PRO_ID);
    let raw = owned_hidraw(&ready)?;

    pad.apply(&ControllerState {
        buttons: (1 << 1) | (1 << 8) | (1 << 14),
        left_stick: [1., -1.],
        dpad: [-1, 0],
        gyro: Some([0., 1., 0.]),
        acceleration: Some([0., 9.80665, 0.]),
        ..Default::default()
    })?;
    let mut report = [0u8; 64];
    assert_eq!(raw.read_timeout(&mut report, 1000)?, 64);
    assert_eq!(report[0], 0x30);
    let keys = gamepad.get_key_state()?;
    for key in [Key::BTN_EAST, Key::BTN_MODE, Key::BTN_Z] {
        assert!(keys.contains(key), "missing {key:?}");
    }
    assert!(!keys.contains(Key::BTN_SOUTH));
    let axes: std::collections::BTreeMap<_, _> = gamepad
        .get_absinfo()?
        .map(|(code, info)| (code.0, info))
        .collect();
    assert_eq!(axes[&Abs::ABS_X.0].value(), axes[&Abs::ABS_X.0].maximum());
    assert_eq!(axes[&Abs::ABS_Y.0].value(), axes[&Abs::ABS_Y.0].minimum());
    assert_eq!(axes[&Abs::ABS_HAT0X.0].value(), -1);
    assert_eq!(&report[17..19], &4096i16.to_le_bytes());
    assert_eq!(&report[23..25], &818i16.to_le_bytes());
    match Device::open(imu) {
        Ok(imu) => {
            let sensors: std::collections::BTreeMap<_, _> = imu
                .get_absinfo()?
                .map(|(code, info)| (code.0, info))
                .collect();
            assert_eq!(sensors[&Abs::ABS_Z.0].value(), 4096);
            assert_eq!(sensors[&Abs::ABS_RZ.0].value(), 818_000);
        }
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            eprintln!("Switch Pro IMU node exists; installed permissions deny evdev access");
        }
        Err(error) => return Err(error).context("opening the Switch Pro IMU"),
    }
    pad.release()?;
    assert!(!gamepad.get_key_state()?.contains(Key::BTN_EAST));

    // The kernel's FF worker is paced by input reports, even while the pad is idle.
    if gamepad
        .supported_ff()
        .is_some_and(|ff| ff.contains(evdev::FFEffectCode::FF_RUMBLE))
    {
        let mut effect = gamepad.upload_ff_effect(evdev::FFEffectData {
            direction: 0,
            trigger: evdev::FFTrigger {
                button: 0,
                interval: 0,
            },
            replay: evdev::FFReplay {
                length: 500,
                delay: 0,
            },
            kind: evdev::FFEffectKind::Rumble {
                strong_magnitude: u16::MAX,
                weak_magnitude: 0,
            },
        })?;
        let mut wait_for_motor =
            |strong| -> Result<()> {
                let deadline = std::time::Instant::now() + Duration::from_secs(2);
                loop {
                    if pad.feedback()?.iter().any(|item| matches!(
                    item, Feedback::Rumble { strong: actual, weak: 0, .. } if *actual == strong
                )) {
                    return Ok(());
                }
                    ensure!(
                        std::time::Instant::now() < deadline,
                        "Switch Pro evdev rumble did not reach UHID ({strong})"
                    );
                    std::thread::sleep(Duration::from_millis(2));
                }
            };
        effect.play(1)?;
        wait_for_motor(u16::MAX)?;
        effect.stop()?;
        wait_for_motor(0)?;
    }

    // A game using hidraw can write rumble and LEDs directly.
    assert_eq!(
        raw.write(&[0x01, 0, 0, 1, 0x40, 0x40, 0, 0xc9, 0x40, 0x72, 0x30, 5])?,
        12
    );
    let feedback = pad.feedback()?;
    assert!(feedback.contains(&Feedback::PlayerLeds { mask: 5 }));
    assert!(feedback.iter().any(|item| matches!(
        item,
        Feedback::Rumble {
            strong: 0,
            weak: u16::MAX,
            ..
        }
    )));
    Ok(())
}
