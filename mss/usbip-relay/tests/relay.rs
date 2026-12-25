use mss_usbip_relay::*;
use std::path::Path;
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::watch,
};

const STATUS: &str = "hub port sta spd dev      sockfd local_busid\n\
hs  0000 006 003 00010002 000007 1-1\n\
hs  0001 004 000 00000000 000000 0-0\n\
ss  0008 004 000 00000000 000000 0-0\n";

/// A wheel at `1-2` bound to usbip-host, and a host with one busy and one free port.
fn fake_sysfs(root: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let (devices, vhci) = (root.join("devices"), root.join("vhci"));
    let wheel = devices.join("1-2");
    std::fs::create_dir_all(&wheel).unwrap();
    std::fs::create_dir_all(&vhci).unwrap();
    for (name, value) in [
        ("busnum", "1\n"),
        ("devnum", "7\n"),
        ("idVendor", "046d\n"),
        ("idProduct", "c24f\n"),
        ("speed", "480\n"),
        ("bDeviceClass", "00\n"),
        ("product", "G29 Driving Force Racing Wheel\n"),
        ("usbip_status", "1\n"),
        ("usbip_sockfd", ""),
    ] {
        std::fs::write(wheel.join(name), value).unwrap();
    }
    for (name, value) in [("status", STATUS), ("attach", ""), ("detach", "")] {
        std::fs::write(vhci.join(name), value).unwrap();
    }
    (devices, vhci)
}
fn fake_kernel(socket: &std::os::unix::net::UnixStream) -> tokio::net::UnixStream {
    let socket = socket.try_clone().unwrap();
    socket.set_nonblocking(true).unwrap();
    tokio::net::UnixStream::from_std(socket).unwrap()
}
fn read(path: std::path::PathBuf) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn only_a_real_forwardable_device_is_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let (devices, _) = fake_sysfs(dir.path());
    let wheel = UsbDevice::read(&devices, "1-2").unwrap();
    wheel.validate().unwrap();
    assert_eq!(
        (wheel.vendor, wheel.product, wheel.speed, wheel.devid()),
        (0x046d, 0xc24f, UsbSpeed::High, 0x0001_0007)
    );
    assert_eq!(wheel.label(), "G29 Driving Force Racing Wheel");
    assert_eq!(UsbDevice::list(&devices), vec![wheel.clone()]);
    for bus in ["../1-2", "1-2;id", "1-2\n", "1-0", "0-1", "1-2..3", "usb1"] {
        assert!(UsbDevice::read(&devices, bus).is_err(), "{bus}");
    }
    // A hub, a natively mapped controller and a bus id that is not the device's own.
    let hub = UsbDevice {
        class: 9,
        ..wheel.clone()
    };
    let pad = UsbDevice {
        vendor: 0x054c,
        product: 0x0ce6,
        ..wheel.clone()
    };
    let moved = UsbDevice {
        busnum: 2,
        ..wheel.clone()
    };
    for refused in [hub, pad, moved] {
        assert!(refused.validate().is_err());
    }
    // An older peer's device without a name still reads.
    let mut json = serde_json::to_value(&wheel).unwrap();
    json.as_object_mut().unwrap().remove("name");
    let unnamed: UsbDevice = serde_json::from_value(json).unwrap();
    assert_eq!(unnamed.label(), "USB device");
}

/// What a kernel keeps in sysfs `descriptors`: the device, then one configuration with one
/// interface per `(class, protocol)`.
fn descriptors(vendor: u16, product: u16, class: u8, interfaces: &[(u8, u8)]) -> Vec<u8> {
    let (v, p) = (vendor.to_le_bytes(), product.to_le_bytes());
    let mut raw = vec![
        18, 1, 0, 2, class, 0, 0, 64, v[0], v[1], p[0], p[1], 0, 1, 1, 2, 0, 1,
    ];
    let total = 9 + 16 * interfaces.len() as u16;
    raw.extend([9, 2, total as u8, (total >> 8) as u8]);
    raw.extend([interfaces.len() as u8, 1, 0, 0x80, 50]);
    for (number, (class, protocol)) in interfaces.iter().enumerate() {
        raw.extend([9, 4, number as u8, 0, 1, *class, 0, *protocol, 0]);
        raw.extend([7, 5, 0x81, 3, 8, 0, 10]);
    }
    raw
}

#[test]
fn only_the_device_the_owner_allowed_stays_attached() {
    let dir = tempfile::tempdir().unwrap();
    let (devices, vhci) = fake_sysfs(dir.path());
    let wheel = UsbDevice::read(&devices, "1-2").unwrap();
    let hid = descriptors(0x046d, 0xc24f, 0, &[(3, 0)]);
    wheel.check_descriptors(&hid).unwrap();
    for (what, raw) in [
        ("another product", descriptors(0x046d, 0xc31c, 0, &[(3, 0)])),
        (
            "another class",
            descriptors(0x046d, 0xc24f, 0xef, &[(3, 0)]),
        ),
        (
            "a keyboard",
            descriptors(0x046d, 0xc24f, 0, &[(3, 0), (3, 1)]),
        ),
        ("a mouse", descriptors(0x046d, 0xc24f, 0, &[(3, 2)])),
        (
            "a disk",
            descriptors(0x046d, 0xc24f, 0, &[(3, 0), (8, 0x50)]),
        ),
        ("a hub", descriptors(0x046d, 0xc24f, 0, &[(9, 0)])),
        ("cut short", hid[..hid.len() - 3].to_vec()),
        ("nothing", Vec::new()),
    ] {
        assert!(wheel.check_descriptors(&raw).is_err(), "{what}");
    }
    // Joystick buttons and absolute axes pass; typing keys, mouse buttons, relative motion
    // and Power do not, and neither does a bitmap that cannot be read.
    const STICK: &str = "ffff00000000 0 0 0 0";
    assert!(!types_or_points(STICK, "0"));
    assert!(!types_or_points("e000000000000 0", "0"));
    for (key, rel) in [
        (
            "1000000000007 ff9f207ac14057ff febeffdfffefffff fffffffffffffffe",
            "0",
        ),
        ("10000000", "0"),
        ("1f0000 0 0 0 0", "0"),
        ("400 0 0 0 0 0", "0"),
        (STICK, "3"),
        ("10000000000000 0", "0"),
        ("zz", "0"),
    ] {
        assert!(types_or_points(key, rel), "{key} {rel}");
    }

    // The host: nothing enumerated, then the wheel with its joystick, then a keyboard that
    // its report descriptor adds behind the same interface.
    let kernel = std::os::unix::net::UnixStream::pair().unwrap().0;
    let mut imported = import(&vhci, &wheel, kernel).unwrap();
    let inputs = dir.path().join("inputs");
    std::fs::create_dir_all(&inputs).unwrap();
    imported.check(&devices, &inputs).unwrap();
    std::fs::write(
        vhci.join("status"),
        STATUS.replace(
            "0001 004 000 00000000 000000 0-0",
            "0001 006 003 00010007 000009 3-1",
        ),
    )
    .unwrap();
    assert_eq!(local_bus_id(&read(vhci.join("status")), 1), Some("3-1"));
    assert_eq!(local_bus_id(STATUS, 1), None);
    imported.check(&devices, &inputs).unwrap();
    let attached = devices.join("3-1");
    let input = |name: &str, key: &str| {
        let capabilities = attached
            .join("3-1:1.0/hid/input")
            .join(name)
            .join("capabilities");
        std::fs::create_dir_all(&capabilities).unwrap();
        std::fs::write(capabilities.join("key"), key).unwrap();
        std::fs::write(capabilities.join("rel"), "0\n").unwrap();
        std::os::unix::fs::symlink(capabilities.parent().unwrap(), inputs.join(name)).unwrap();
    };
    std::fs::create_dir_all(&attached).unwrap();
    std::fs::write(attached.join("descriptors"), &hid).unwrap();
    input("input40", STICK);
    imported.check(&devices, &inputs).unwrap();
    imported.check(&devices, &inputs).unwrap();
    input("input41", "10000000\n");
    assert!(imported.check(&devices, &inputs).is_err());
    // Another device's keyboard is not this attachment's, and changed descriptors are read again.
    std::fs::remove_file(inputs.join("input41")).unwrap();
    std::os::unix::fs::symlink(dir.path().join("devices/1-2"), inputs.join("input42")).unwrap();
    imported.check(&devices, &inputs).unwrap();
    std::fs::write(
        attached.join("descriptors"),
        descriptors(0x046d, 0xc24f, 0, &[(3, 1)]),
    )
    .unwrap();
    assert!(imported.check(&devices, &inputs).is_err());
}

#[test]
fn the_port_matches_the_speed_and_a_missing_setup_changes_nothing() {
    assert_eq!(free_port(STATUS, UsbSpeed::High), Some(1));
    assert_eq!(free_port(STATUS, UsbSpeed::Low), Some(1));
    assert_eq!(free_port(STATUS, UsbSpeed::Super), Some(8));
    assert_eq!(
        free_port("hs  0000 006 003 1 7 1-1\n", UsbSpeed::Full),
        None
    );
    let dir = tempfile::tempdir().unwrap();
    let (devices, vhci) = fake_sysfs(dir.path());
    let wheel = UsbDevice::read(&devices, "1-2").unwrap();
    let pair = || std::os::unix::net::UnixStream::pair().unwrap().0;
    // No vhci-hcd on the host.
    assert!(import(&dir.path().join("none"), &wheel, pair()).is_err());
    // Not bound to usbip-host, then already in use.
    std::fs::write(devices.join("1-2/usbip_status"), "2\n").unwrap();
    assert!(export(&devices, &wheel, pair()).is_err());
    std::fs::remove_file(devices.join("1-2/usbip_status")).unwrap();
    assert!(export(&devices, &wheel, pair()).is_err());
    assert_eq!(read(devices.join("1-2/usbip_sockfd")), "");
    assert_eq!(read(vhci.join("attach")), "");
}

#[tokio::test]
async fn a_fake_device_crosses_loopback_quic_and_teardown_releases_both_kernels()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (devices, vhci) = fake_sysfs(dir.path());
    let wheel = UsbDevice::read(&devices, "1-2")?;
    let identity = mss_transport::ServerIdentity::generate()?;
    let server = mss_transport::bind_server("127.0.0.1:0".parse()?, &identity)?;
    let address = server.local_addr()?;
    let (cancel, signal) = watch::channel(false);

    // The host: vhci takes one end, the relay the other.
    let (kernel, relay_host) = local_socket_pair()?;
    let mut vhci_kernel = fake_kernel(&kernel);
    let imported = import(&vhci, &wheel, kernel)?;
    let attach = read(vhci.join("attach"));
    let fields: Vec<_> = attach.split(' ').collect();
    assert_eq!((fields[0], fields[2], fields[3]), ("1", "65543", "3"));
    let host_signal = signal.clone();
    let host_task = tokio::spawn(async move {
        let connection = server.accept().await.unwrap().await.unwrap();
        // As in the session: the device's request opens the stream, then the bytes are opaque.
        let (send, mut recv) = connection.accept_bi().await.unwrap();
        let mut request = [0u8; 7];
        recv.read_exact(&mut request).await.unwrap();
        let result = relay(relay_host, send, recv, host_signal).await;
        connection.close(0u32.into(), b"done");
        result
    });

    // The device's machine: usbip-host takes one end.
    let (kernel, relay_device) = local_socket_pair()?;
    let mut stub_kernel = fake_kernel(&kernel);
    let exported = export(&devices, &wheel, kernel)?;
    assert!(read(devices.join("1-2/usbip_sockfd")).parse::<i32>()? > 2);
    let (_endpoint, connection) =
        mss_transport::connect(address, identity.certificate_der()).await?;
    let (mut send, recv) = connection.open_bi().await?;
    send.write_all(b"attach\n").await?;
    let device_task = tokio::spawn(relay(relay_device, send, recv, signal));

    // A USBIP_CMD_SUBMIT header one way, a large reply the other.
    let mut submit = vec![0, 0, 0, 1];
    submit.extend(wheel.devid().to_be_bytes());
    submit.resize(48, 0);
    let reply: Vec<u8> = (0..700_000).map(|i| (i % 251) as u8).collect();
    tokio::time::timeout(Duration::from_secs(10), async {
        vhci_kernel.write_all(&submit).await?;
        let mut got = vec![0; submit.len()];
        stub_kernel.read_exact(&mut got).await?;
        assert_eq!(got, submit);
        let mut got = vec![0; reply.len()];
        tokio::try_join!(
            stub_kernel.write_all(&reply),
            vhci_kernel.read_exact(&mut got)
        )?;
        assert_eq!(got, reply);
        Ok::<(), anyhow::Error>(())
    })
    .await??;

    // The session ends: both relays stop, and dropping the guards releases the kernels.
    cancel.send(true)?;
    let device = tokio::time::timeout(Duration::from_secs(2), device_task).await???;
    let host = tokio::time::timeout(Duration::from_secs(2), host_task).await???;
    assert_eq!(device.ended, RelayEnd::Cancelled);
    assert_eq!((host.to_peer, host.from_peer), (48, 700_000));
    assert_eq!((device.to_peer, device.from_peer), (700_000, 48));
    drop((imported, exported));
    assert_eq!(read(vhci.join("detach")), "1");
    assert_eq!(read(devices.join("1-2/usbip_sockfd")), "-1");
    Ok(())
}

#[tokio::test]
async fn a_lost_session_sender_stops_an_idle_relay_and_closes_the_kernel_socket()
-> anyhow::Result<()> {
    let identity = mss_transport::ServerIdentity::generate()?;
    let server = mss_transport::bind_server("127.0.0.1:0".parse()?, &identity)?;
    let address = server.local_addr()?;
    let serving = tokio::spawn(async move {
        let connection = server.accept().await.unwrap().await.unwrap();
        let (_send, mut recv) = connection.accept_bi().await.unwrap();
        let mut buf = [0u8; 8];
        let _ = recv.read(&mut buf).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
    });
    let (_endpoint, connection) =
        mss_transport::connect(address, identity.certificate_der()).await?;
    let (mut send, recv) = connection.open_bi().await?;
    send.write_all(b"fixture").await?;
    let (kernel, socket) = local_socket_pair()?;
    let mut kernel = fake_kernel(&kernel);
    let (cancel, signal) = watch::channel(false);
    let task = tokio::spawn(relay(socket, send, recv, signal));
    drop(cancel);
    let result = tokio::time::timeout(Duration::from_secs(1), task).await???;
    assert_eq!(result.ended, RelayEnd::Cancelled);
    let mut byte = [0];
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), kernel.read(&mut byte)).await??,
        0
    );
    serving.abort();
    Ok(())
}

#[tokio::test]
async fn wrong_host_certificate_is_rejected_before_relay() -> anyhow::Result<()> {
    let identity = mss_transport::ServerIdentity::generate()?;
    let wrong = mss_transport::ServerIdentity::generate()?;
    let server = mss_transport::bind_server("127.0.0.1:0".parse()?, &identity)?;
    let address = server.local_addr()?;
    let serving = tokio::spawn(async move {
        let _ = server.accept().await.unwrap().await;
    });
    assert!(
        mss_transport::connect(address, wrong.certificate_der())
            .await
            .is_err()
    );
    serving.abort();
    Ok(())
}

#[tokio::test]
async fn local_eof_preserves_bytes_already_accepted_by_the_relay() -> anyhow::Result<()> {
    let identity = mss_transport::ServerIdentity::generate()?;
    let server = mss_transport::bind_server("127.0.0.1:0".parse()?, &identity)?;
    let address = server.local_addr()?;
    let expected = vec![0x5a; 2 * 1024 * 1024];
    let serving = tokio::spawn(async move {
        let connection = server.accept().await.unwrap().await.unwrap();
        let (_send, mut recv) = connection.accept_bi().await.unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        recv.read_to_end(3 * 1024 * 1024).await
    });
    let (_endpoint, connection) =
        mss_transport::connect(address, identity.certificate_der()).await?;
    let (send, recv) = connection.open_bi().await?;
    let (kernel, socket) = local_socket_pair()?;
    let mut kernel = fake_kernel(&kernel);
    let (_cancel, signal) = watch::channel(false);
    let task = tokio::spawn(relay(socket, send, recv, signal));
    kernel.write_all(&expected).await?;
    kernel.shutdown().await?;
    let actual = tokio::time::timeout(Duration::from_secs(5), serving).await???;
    assert_eq!(actual, expected);
    assert_eq!(task.await??.ended, RelayEnd::LocalEof);
    Ok(())
}
