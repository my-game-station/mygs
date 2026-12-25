use super::*;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

/// A fake `/dev`: the real nodes' numbers and the nodes the game sees.
#[derive(Clone, Default)]
struct FakeDev {
    real: Rc<RefCell<BTreeMap<String, u64>>>,
    shown: Rc<RefCell<BTreeSet<String>>>,
}
impl Nodes for FakeDev {
    fn real(&self, node: &str) -> Option<u64> {
        self.real.borrow().get(node).copied()
    }
    fn expose(&mut self, node: &str, number: u64) -> Result<()> {
        ensure!(self.real(node) == Some(number), "changed");
        ensure!(self.shown.borrow_mut().insert(node.into()), "shown twice");
        Ok(())
    }
    fn withdraw(&mut self, node: &str) -> Result<()> {
        ensure!(self.shown.borrow_mut().remove(node), "not shown");
        Ok(())
    }
}
impl FakeDev {
    fn plug(&self, node: &str, number: u64) {
        self.real.borrow_mut().insert(node.into(), number);
    }
    fn shown(&self) -> Vec<String> {
        self.shown.borrow().iter().cloned().collect()
    }
}

fn dev(major: u32, minor: u32) -> u64 {
    libc::makedev(major, minor)
}
/// A sysfs node directory with its `dev` file.
fn node(dir: &Path, major: u32, minor: u32) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("dev"), format!("{major}:{minor}\n")).unwrap();
}
const UHID: &str = "devices/virtual/misc/uhid/0003:054C:0CE6.0007";
const REAL_PAD: &str = "devices/pci0000:00/0000:00:14.0/usb1/1-2/1-2:1.3/0003:054C:0CE6.0002";

const BLUEZ_PAD: &str = "devices/virtual/misc/uhid/0005:054C:0CE6.0003";

/// A virtual DualSense and real ones with the same vendor and product, plus a uinput pad.
fn sysfs() -> (tempfile::TempDir, FakeDev) {
    let temp = tempfile::tempdir().unwrap();
    let sys = temp.path();
    let fake = FakeDev::default();
    node(&sys.join(UHID).join("hidraw/hidraw5"), 243, 5);
    node(&sys.join(UHID).join("input/input30/event20"), 13, 84);
    node(&sys.join(UHID).join("input/input31/event21"), 13, 85);
    node(&sys.join(REAL_PAD).join("hidraw/hidraw1"), 243, 1);
    node(&sys.join(REAL_PAD).join("input/input9/event10"), 13, 74);
    node(&sys.join(REAL_PAD).join("input/input9/js0"), 13, 0);
    node(&sys.join("devices/virtual/input/input40/event22"), 13, 86);
    std::fs::write(
        sys.join(UHID).join("uevent"),
        "HID_PHYS=mygs-ds-0123456789abcdef\n",
    )
    .unwrap();
    // A real Bluetooth DualSense that BlueZ created through UHID.
    node(&sys.join(BLUEZ_PAD).join("hidraw/hidraw2"), 243, 2);
    std::fs::write(
        sys.join(BLUEZ_PAD).join("uevent"),
        "HID_PHYS=aa:bb:cc:dd:ee:ff\n",
    )
    .unwrap();
    fake.plug("hidraw2", dev(243, 2));
    for (n, d) in [
        ("hidraw5", dev(243, 5)),
        ("input/event20", dev(13, 84)),
        ("input/event21", dev(13, 85)),
        ("hidraw1", dev(243, 1)),
        ("input/event10", dev(13, 74)),
        ("input/js0", dev(13, 0)),
        ("input/event22", dev(13, 86)),
    ] {
        fake.plug(n, d);
    }
    (temp, fake)
}

#[test]
fn the_game_keeps_gpu_udmabuf_audio_and_terminals_and_never_input_entries() {
    for name in [
        "dri",
        "snd",
        "shm",
        "pts",
        "mqueue",
        "null",
        "zero",
        "full",
        "random",
        "urandom",
        "tty",
        "ptmx",
        "fuse",
        "ntsync",
        "udmabuf",
        "nvidia0",
        "nvidiactl",
        "nvidia-caps",
        "nvidia-uvm",
    ] {
        assert!(kept(name), "{name}");
    }
    for name in [
        "uinput", "uhid", "input", "hidraw0", "hidraw12", "char", "disk", "tty0x", "kvm", "sda",
    ] {
        assert!(!kept(name), "{name}");
    }
    for node in ["input/event3", "input/js0", "hidraw11"] {
        assert!(emulator_node(node), "{node}");
    }
    for node in [
        "input/event",
        "input/mice",
        "input/../uinput",
        "hidraw",
        "event3",
        "input/by-id/x",
        "hidraw1/../../uinput",
    ] {
        assert!(!emulator_node(node), "{node}");
    }
}

#[test]
fn a_granted_emulator_shows_only_its_own_nodes_and_a_real_pad_never_shows() {
    let (temp, fake) = sysfs();
    let sys = temp.path();
    let mut view = View::new(sys, fake.clone());
    view.grant(1, sys.join(UHID)).unwrap();
    assert_eq!(fake.shown(), ["hidraw5", "input/event20", "input/event21"]);
    view.grant(2, sys.join("devices/virtual/input/input40"))
        .unwrap();
    assert_eq!(fake.shown().len(), 4);
    // The real DualSense has the emulator's vendor and product: refused by kernel ancestry,
    // also through a link that looks like an emulator.
    assert!(view.grant(3, sys.join(REAL_PAD)).is_err());
    let link = sys.join("devices/virtual/misc/uhid/0003:054C:0CE6.0099");
    std::os::unix::fs::symlink(sys.join(REAL_PAD), &link).unwrap();
    assert!(view.grant(4, link).is_err());
    // A BlueZ pad sits under UHID like an emulator, but has no MyGS phys; nor does a child.
    assert!(view.grant(6, sys.join(BLUEZ_PAD)).is_err());
    assert!(view.grant(7, sys.join(UHID).join("input/input30")).is_err());
    assert!(
        view.grant(5, sys.join("devices/virtual/misc/uhid"))
            .is_err()
    );
    assert_eq!(fake.shown().len(), 4);
    assert!(
        !fake
            .shown()
            .iter()
            .any(|n| n == "hidraw1" || n == "input/event10")
    );
}

/// The real pad reports `BTN_GAMEPAD` (key 0x130: word 4, bit 48 of 64-bit words).
fn gamepad_caps(sys: &Path) {
    let caps = sys.join(REAL_PAD).join("input/input9/capabilities");
    std::fs::create_dir_all(&caps).unwrap();
    std::fs::write(caps.join("key"), "1000000000000 0 0 0 0\n").unwrap();
}

/// A local takeover's view may show a physical game controller the host leaves native;
/// a device that is no game controller, or a path out of the kernel's devices, is refused. A
/// stream's view refuses physical pads (above).
#[test]
fn a_local_view_shows_a_granted_physical_pad() {
    let (temp, fake) = sysfs();
    let sys = temp.path();
    let mut view = View::new(sys, fake.clone()).local();
    assert!(
        view.grant(1, sys.join(REAL_PAD)).is_err(),
        "no BTN_GAMEPAD yet"
    );
    gamepad_caps(sys);
    view.grant(1, sys.join(REAL_PAD)).unwrap();
    assert_eq!(fake.shown(), ["hidraw1", "input/event10", "input/js0"]);
    assert!(view.grant(2, temp.path().to_path_buf()).is_err());
    view.grant(3, sys.join(UHID)).unwrap();
    assert_eq!(fake.shown().len(), 6, "emulators too");
}

/// The host gone, the view shows the physical pads and nothing else: the emulators' grants
/// go, so no pad is seen twice.
#[test]
fn a_host_gone_view_shows_only_the_physical_pads() {
    let (temp, fake) = sysfs();
    let sys = temp.path();
    gamepad_caps(sys);
    let mut view = View::new(sys, fake.clone()).local();
    view.grant(1, sys.join(UHID)).unwrap();
    let pad = super::PhysicalPad {
        event: 10,
        device: sys.join(REAL_PAD),
        vendor: 0x054c,
        product: 0x0ce6,
    };
    super::local::show_only(&mut view, &[pad]);
    assert_eq!(fake.shown(), ["hidraw1", "input/event10", "input/js0"]);
}

/// A generic or arcade pad with joystick-range buttons only (`BTN_TRIGGER`, 0x120: word 4,
/// bit 32) is a game controller too; a device with no controller key is not shown.
#[test]
fn a_host_gone_view_shows_a_joystick_button_pad_and_skips_others() {
    let (temp, fake) = sysfs();
    let sys = temp.path();
    let caps = sys.join(REAL_PAD).join("input/input9/capabilities");
    std::fs::create_dir_all(&caps).unwrap();
    std::fs::write(caps.join("key"), "100000000 0 0 0 0\n").unwrap();
    let mut view = View::new(sys, fake.clone()).local();
    let pad = |device: PathBuf| super::PhysicalPad {
        event: 10,
        device,
        vendor: 0x0079,
        product: 0x0006,
    };
    let keyboard = sys.join("devices/pci0000:00/kbd");
    node(&keyboard.join("input/input2/event2"), 13, 66);
    super::local::show_only(&mut view, &[pad(sys.join(REAL_PAD)), pad(keyboard)]);
    assert_eq!(fake.shown(), ["hidraw1", "input/event10", "input/js0"]);
}

/// A refused revoke keeps the view's channel (the helper is alive and syncs itself); only a
/// closed line loses it, which the guardian reads as the host gone.
#[test]
fn a_refused_revoke_keeps_the_view() {
    #[derive(Clone, Default)]
    struct Refusing(Arc<Mutex<Vec<String>>>);
    impl Channel for Refusing {
        fn call(&mut self, line: &str) -> Result<()> {
            self.0.lock().unwrap().push(line.to_owned());
            if line.starts_with("revoke") {
                return Err(super::Refused("no grant".into()).into());
            }
            Ok(())
        }
    }
    let devices = SessionDevices::default();
    let channel = Refusing::default();
    devices.attach(Box::new(channel.clone())).unwrap();
    drop(devices.authorize("/sys/one".into()).unwrap());
    let _two = devices.authorize("/sys/two".into()).unwrap();
    assert_eq!(
        *channel.0.lock().unwrap(),
        ["start", "grant 1 /sys/one", "revoke 1", "grant 2 /sys/two"],
        "still attached after the refusal"
    );
}

/// `close`: the attached view is let go and a late one is refused, with its channel back.
#[test]
fn a_closed_allow_list_takes_no_view() {
    let devices = SessionDevices::default();
    let channel = FakeChannel::default();
    devices.attach(Box::new(channel.clone())).unwrap();
    devices.close();
    let _late = devices.authorize("/sys/late".into()).unwrap();
    assert_eq!(*channel.lines.lock().unwrap(), ["start"], "let go");
    assert!(
        devices
            .attach_or_return(Box::new(FakeChannel::default()))
            .is_err()
    );
}

#[test]
fn late_vanished_and_reused_nodes_follow_the_kernel() {
    let (temp, fake) = sysfs();
    let sys = temp.path();
    let mut view = View::new(sys, fake.clone());
    view.grant(1, sys.join(UHID)).unwrap();
    // A late joystick node of the same emulator appears.
    node(&sys.join(UHID).join("input/input30/js3"), 13, 3);
    fake.plug("input/js3", dev(13, 3));
    view.sync().unwrap();
    assert!(fake.shown().contains(&"input/js3".to_owned()));
    // A node vanishes from the emulator.
    std::fs::remove_dir_all(sys.join(UHID).join("input/input31")).unwrap();
    view.sync().unwrap();
    assert!(!fake.shown().contains(&"input/event21".to_owned()));
    // The kernel gave js3's number to a real pad: /dev/input/js3 is now another device.
    fake.plug("input/js3", dev(13, 99));
    view.sync().unwrap();
    assert!(!fake.shown().contains(&"input/js3".to_owned()));
    // The emulator is gone and a real pad took event20's name: never shown.
    std::fs::remove_dir_all(sys.join(UHID)).unwrap();
    fake.plug("input/event20", dev(13, 84));
    view.sync().unwrap();
    assert!(fake.shown().is_empty(), "{:?}", fake.shown());
}

#[test]
fn revoke_withdraws_before_replying_and_the_protocol_refuses_bad_lines() {
    let (temp, fake) = sysfs();
    let sys = temp.path();
    let mut view = View::new(sys, fake.clone());
    assert_eq!(
        view.handle(&format!("grant 7 {}", sys.join(UHID).display())),
        "ok"
    );
    assert_eq!(fake.shown().len(), 3);
    assert_eq!(view.handle("revoke 7"), "ok");
    assert!(fake.shown().is_empty());
    assert!(view.handle("revoke 7").starts_with("error "));
    assert!(view.handle("grant x /sys").starts_with("error "));
    assert!(view.handle("grant 8").starts_with("error "));
    assert!(view.handle("mount /dev/uinput").starts_with("error "));
    let reply = view.handle(&format!("grant 9 {}", sys.join(REAL_PAD).display()));
    assert!(
        reply.starts_with("error ") && !reply.contains('\n'),
        "{reply}"
    );
}

/// Records the lines a helper would receive; refuses once `refuse` is set.
#[derive(Clone, Default)]
struct FakeChannel {
    lines: Arc<Mutex<Vec<String>>>,
    refuse: Arc<std::sync::atomic::AtomicBool>,
}
impl Channel for FakeChannel {
    fn call(&mut self, line: &str) -> Result<()> {
        ensure!(
            !self.refuse.load(std::sync::atomic::Ordering::Relaxed),
            "refused"
        );
        self.lines.lock().unwrap().push(line.to_owned());
        Ok(())
    }
}

#[test]
fn emulators_made_before_the_game_are_replayed_and_later_ones_go_live() {
    let devices = SessionDevices::default();
    let early = devices.authorize("/sys/early".into()).unwrap();
    let gone = devices.authorize("/sys/gone".into()).unwrap();
    drop(gone);
    let channel = FakeChannel::default();
    devices.attach(Box::new(channel.clone())).unwrap();
    assert_eq!(
        *channel.lines.lock().unwrap(),
        ["grant 1 /sys/early", "start"]
    );
    // A replacement made during play is granted at once, the old one revoked on drop.
    let late = devices.authorize("/sys/late".into()).unwrap();
    drop(early);
    assert_eq!(devices.granted(), [PathBuf::from("/sys/late")]);
    channel
        .refuse
        .store(true, std::sync::atomic::Ordering::Relaxed);
    // A grant the helper refuses fails the emulator, so it is never silently invisible.
    assert!(devices.authorize("/sys/refused".into()).is_err());
    drop(late);
    assert_eq!(
        channel.lines.lock().unwrap()[2..],
        ["grant 3 /sys/late", "revoke 1"]
    );
    assert!(devices.granted().is_empty());
    assert!(devices.authorize("/sys/a\nrevoke 3".into()).is_err());
}

#[test]
fn helper_arguments_keep_their_boundaries() {
    let runtime = tempfile::tempdir().unwrap();
    let helper = runtime.path().join("myguardian");
    std::fs::write(&helper, "").unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _guard = rt.enter();
    let listener = ViewListener::bind(runtime.path(), helper.clone()).unwrap();
    let (program, args) = listener.command("/usr/bin/env", vec!["a b".into(), "--".into()]);
    assert_eq!(program, helper.to_string_lossy());
    assert_eq!(args[0], FLAG);
    assert!(args[1].starts_with(&*runtime.path().to_string_lossy()));
    assert_eq!(args[2..], ["--", "/usr/bin/env", "a b", "--"]);
    let socket = PathBuf::from(&args[1]);
    assert!(socket.exists());
    drop(listener);
    assert!(!socket.exists());
    // No helper: the launch stops with the stable code.
    let missing = ViewListener::bind(runtime.path(), runtime.path().join("none")).err();
    assert_eq!(code(missing.unwrap()), "controller-isolation-unavailable");
}

fn code(error: anyhow::Error) -> String {
    error
        .downcast_ref::<mygs_store_contract::StoreError>()
        .expect("typed error")
        .code
        .clone()
}

/// A stand-in helper on the socket: sends `first`, then answers every request with `ok`.
fn fake_helper(socket: PathBuf, first: &'static str) -> std::thread::JoinHandle<Vec<String>> {
    std::thread::spawn(move || {
        let stream = std::os::unix::net::UnixStream::connect(socket).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        writeln!(&stream, "{first}").unwrap();
        let mut got = vec![];
        while let Ok(Some(line)) = read_line(&mut reader) {
            writeln!(&stream, "ok").unwrap();
            got.push(line);
        }
        got
    })
}

#[tokio::test]
async fn the_game_starts_after_ready_and_a_failed_setup_stops_the_launch() {
    let runtime = tempfile::tempdir().unwrap();
    let helper = runtime.path().join("myguardian");
    std::fs::write(&helper, "").unwrap();
    let devices = SessionDevices::default();
    let grant = devices.authorize("/sys/pad".into()).unwrap();

    let listener = ViewListener::bind(runtime.path(), helper.clone()).unwrap();
    let socket = PathBuf::from(&listener.command("x", vec![]).1[1]);
    let fake = fake_helper(socket, "ready");
    listener.accept(&devices, READY_TIMEOUT).await.unwrap();
    tokio::task::spawn_blocking(move || drop(grant))
        .await
        .unwrap();
    drop(devices); // closes the channel
    assert_eq!(
        fake.join().unwrap(),
        ["grant 1 /sys/pad", "start", "revoke 1"]
    );

    // The helper could not create its namespace.
    let listener = ViewListener::bind(runtime.path(), helper.clone()).unwrap();
    let socket = PathBuf::from(&listener.command("x", vec![]).1[1]);
    let fake = fake_helper(
        socket,
        "error create a user namespace: Operation not permitted",
    );
    let error = listener
        .accept(&SessionDevices::default(), READY_TIMEOUT)
        .await
        .unwrap_err();
    assert_eq!(code(error), "controller-isolation-unavailable");
    fake.join().unwrap();

    // It never connected: the launch stops with the same code.
    let listener = ViewListener::bind(runtime.path(), helper.clone()).unwrap();
    let error = listener
        .accept(&SessionDevices::default(), Duration::from_millis(50))
        .await
        .unwrap_err();
    assert_eq!(code(error), "controller-isolation-unavailable");

    // The compositor failed first: the helper's report wins, else the original error stays.
    let listener = ViewListener::bind(runtime.path(), helper.clone()).unwrap();
    let socket = PathBuf::from(&listener.command("x", vec![]).1[1]);
    let fake = fake_helper(socket, "error cover /dev: Permission denied");
    let error = listener.failure(anyhow::anyhow!("gamescope ended")).await;
    assert_eq!(code(error), "controller-isolation-unavailable");
    fake.join().unwrap();
    let listener = ViewListener::bind(runtime.path(), helper).unwrap();
    let error = listener.failure(anyhow::anyhow!("gamescope ended")).await;
    assert_eq!(error.to_string(), "gamescope ended");
}

/// `root/sys` with class links into the devices, and `root/dev` with the nodes and an alias.
fn host_root() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let sys = root.join("sys");
    for (class, name, device) in [
        ("hidraw", "hidraw5", format!("{UHID}/hidraw")),
        ("input", "event20", format!("{UHID}/input/input30")),
        ("input", "js3", format!("{UHID}/input/input30")),
        ("input", "event10", format!("{REAL_PAD}/input/input9")),
        ("input", "event22", "devices/virtual/input/input40".into()),
        ("input", "event23", "devices/virtual/input/input41".into()),
    ] {
        node(&sys.join(&device).join(name), 13, 0);
        let dir = sys.join("class").join(class);
        std::fs::create_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink(sys.join(&device).join(name), dir.join(name)).unwrap();
        let dev = match class {
            "input" => root.join("dev/input"),
            _ => root.join("dev"),
        };
        std::fs::create_dir_all(&dev).unwrap();
        std::fs::write(dev.join(name), "").unwrap();
    }
    let by_id = root.join("dev/input/by-id");
    std::fs::create_dir_all(&by_id).unwrap();
    std::os::unix::fs::symlink("../event20", by_id.join("usb-MyGS-event-joystick")).unwrap();
    temp
}

#[test]
fn a_node_is_this_sessions_emulator_by_kernel_ancestry_including_aliases_and_children() {
    let temp = host_root();
    let root = temp.path();
    let sys = root.join("sys");
    // Granted: the virtual DualSense (UHID) and one uinput pad; event23 is another uinput
    // device (a phone controller app), which is not this session's.
    let devices = SessionDevices::default();
    let dualsense = devices.authorize(sys.join(UHID)).unwrap();
    let _uinput = devices
        .authorize(sys.join("devices/virtual/input/input40"))
        .unwrap();
    let owns = |node: &str| devices.owns(root, node);
    for node in [
        "/dev/input/event20",
        "/dev/input/js3",
        "/dev/hidraw5",
        "/dev/input/by-id/usb-MyGS-event-joystick",
        "/dev/input/event22",
    ] {
        assert_eq!(owns(node), Some(true), "{node}");
    }
    assert_eq!(owns("/dev/input/event10"), Some(false), "a real pad");
    assert_eq!(
        owns("/dev/input/event23"),
        Some(false),
        "another program's uinput pad"
    );
    assert_eq!(owns("/dev/input/event99"), None, "gone or never there");
    // Revoked (the emulator was dropped): its leftover node is no longer this session's.
    drop(dualsense);
    assert_eq!(owns("/dev/input/event20"), Some(false));
}

/// The inner half of `a_shown_node_appears_once_already_the_device`: runs inside
/// `unshare --user --mount`, where it may bind-mount.
#[test]
#[ignore = "run by a_shown_node_appears_once_already_the_device"]
fn shown_node_in_namespace() {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    if std::env::var_os("MYGS_DEVICE_VIEW_INNER").is_none() {
        return;
    }
    let (real, dev) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut view, number) = view_in_namespace(real.path(), dev.path());
    let watch = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    let mask = libc::IN_CREATE | libc::IN_ATTRIB | libc::IN_MODIFY | libc::IN_MOVED_TO;
    assert!(
        unsafe { libc::inotify_add_watch(watch, c_path(dev.path()).unwrap().as_ptr(), mask) } >= 0
    );
    view.expose("hidraw9", number).unwrap();
    let mut buf = [0u8; 4096];
    let len = unsafe { libc::read(watch, buf.as_mut_ptr().cast(), buf.len()) };
    let mut seen = Vec::new();
    let mut at = 0;
    while len > 0 && at < len as usize {
        let event: libc::inotify_event =
            unsafe { std::ptr::read_unaligned(buf[at..].as_ptr().cast()) };
        let name = &buf[at + std::mem::size_of::<libc::inotify_event>()..][..event.len as usize];
        if name.split(|b| *b == 0).next() == Some(b"hidraw9".as_slice()) {
            seen.push(event.mask);
        }
        at += std::mem::size_of::<libc::inotify_event>() + event.len as usize;
    }
    // A game watching `/dev` sees the name once, and it is the device from that moment.
    assert_eq!(seen, [libc::IN_CREATE]);
    let shown = std::fs::metadata(dev.path().join("hidraw9")).unwrap();
    assert!(shown.file_type().is_char_device() && shown.rdev() == number);
    std::fs::File::open(dev.path().join("hidraw9")).unwrap();
    view.withdraw("hidraw9").unwrap();
    assert!(std::fs::symlink_metadata(dev.path().join("hidraw9")).is_err());
    assert!(
        std::fs::read_dir(dev.path().join(HIDDEN))
            .unwrap()
            .next()
            .is_none()
    );
}

/// A view over `dev` whose real `/dev` (`real`) has `hidraw9` and `input/event20`, both the
/// null device, and that device's number. Inside a user and mount namespace only.
fn view_in_namespace(real: &Path, dev: &Path) -> (DevNamespace, u64) {
    use std::os::fd::FromRawFd;
    use std::os::unix::fs::MetadataExt;
    std::fs::create_dir(real.join("input")).unwrap();
    for node in ["hidraw9", "input/event20"] {
        std::fs::File::create(real.join(node)).unwrap();
        bind(Path::new("/dev/null"), &real.join(node), false).unwrap();
    }
    let fd = unsafe {
        libc::open(
            c_path(real).unwrap().as_ptr(),
            libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    assert!(fd >= 0);
    let real = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) };
    let view = DevNamespace::prepare(real, dev.to_path_buf()).unwrap();
    (view, std::fs::metadata("/dev/null").unwrap().rdev())
}

/// Runs the ignored test `inner` in a user and mount namespace where it may mount.
fn run_in_namespace(inner: &str) {
    let status = std::process::Command::new("unshare")
        .args(["--user", "--map-root-user", "--mount", "--"])
        .arg(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact"])
        .arg(format!("stream_controller_devices::tests::{inner}"))
        .env("MYGS_DEVICE_VIEW_INNER", "1")
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn a_shown_node_appears_once_already_the_device() {
    run_in_namespace("shown_node_in_namespace");
}

/// The inner half of `the_game_cannot_steer_the_helper_with_links`.
#[test]
#[ignore = "run by the_game_cannot_steer_the_helper_with_links"]
fn game_links_in_namespace() {
    if std::env::var_os("MYGS_DEVICE_VIEW_INNER").is_none() {
        return;
    }
    let (real, dev, elsewhere) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let (mut view, number) = view_in_namespace(real.path(), dev.path());
    let hidden = dev.path().join(HIDDEN);
    // The hidden nodes are read-only to the game and cannot be swapped.
    assert!(std::fs::File::create(hidden.join("hidraw9")).is_err());
    assert!(std::os::unix::fs::symlink(elsewhere.path(), hidden.join("x")).is_err());
    assert!(std::fs::rename(&hidden, dev.path().join("moved")).is_err());
    // The game swaps its `input` folder for a link to a folder of the owner's.
    std::fs::remove_dir(dev.path().join("input")).unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), dev.path().join("input")).unwrap();
    assert!(view.expose("input/event20", number).is_err());
    assert!(view.withdraw("input/event20").is_err());
    assert!(
        std::fs::read_dir(elsewhere.path())
            .unwrap()
            .next()
            .is_none()
    );
    assert!(std::fs::read_dir(&hidden).unwrap().next().is_none());
    // A name the game put where a node goes is not replaced, and nothing stays bound.
    std::fs::write(dev.path().join("hidraw9"), "game").unwrap();
    assert!(view.expose("hidraw9", number).is_err());
    assert_eq!(
        std::fs::read_to_string(dev.path().join("hidraw9")).unwrap(),
        "game"
    );
    assert!(std::fs::read_dir(&hidden).unwrap().next().is_none());
}

#[test]
fn the_game_cannot_steer_the_helper_with_links() {
    run_in_namespace("game_links_in_namespace");
}
