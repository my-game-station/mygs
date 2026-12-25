//! A physical pad on the raw lane: DualSense, DualSense Edge or DualShock 4 (`raw_family`).
//! Never auto-selects or writes real hardware in tests.
use anyhow::Result;
use myinput::{
    DualSenseHidOffer,
    rawhid::{DualSenseBus, RawDualSenseReader},
};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

type Opened = (RawDualSenseReader, super::hid_guard::HidGuard, PathBuf);

pub struct NativeClient {
    /// Absent while the controller is unplugged; the session continues without it.
    device: Option<(RawDualSenseReader, super::hid_guard::HidGuard)>,
    offer: DualSenseHidOffer,
    identity: String,
    /// The hidraw node it was last opened on.
    path: PathBuf,
    latest: Option<(Vec<u8>, Instant)>,
    retry_at: Instant,
    pending: Option<tokio::task::JoinHandle<Result<Opened>>>,
}
/// Physical USB and Bluetooth nodes of every raw-lane family, preferring the cable.
pub fn candidates(sys_hidraw: &Path, dev: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(sys_hidraw) else {
        return vec![];
    };
    let mut found: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let uevent = std::fs::read_to_string(entry.path().join("device/uevent")).ok()?;
            let (_, _, bluetooth) = myinput::raw_family::uevent_pad(&uevent)?;
            Some((bluetooth, dev.join(entry.file_name())))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, path)| path).collect()
}
/// Whether a host offers this pad the raw lane: every family when it lists
/// `raw_family::CAPABILITY` (`families`), else only the DualSense.
pub fn host_takes(offer: &DualSenseHidOffer, families: bool) -> bool {
    families
        || offer
            .family()
            .is_ok_and(|f| f.kind == myinput::ControllerType::Dualsense)
}
/// The address (DualSense feature 09, DualShock 4 feature 12) identifies a physical
/// controller across transport forms. Descriptor, calibration and firmware bytes remain
/// guard-specific fingerprints.
fn controller_address(offer: &DualSenseHidOffer) -> Option<&[u8]> {
    offer.address()
}
async fn confirm_returned_input(
    bus: DualSenseBus,
    mut read: impl FnMut() -> Result<Option<Vec<u8>>>,
) -> Result<()> {
    if bus == DualSenseBus::Usb {
        return Ok(());
    }
    // Feature reports can remain readable after input CRC failures caused fallback.
    tokio::time::timeout(Duration::from_secs(1), async {
        while read()?.is_none() {
            tokio::time::sleep(Duration::from_millis(4)).await;
        }
        Ok(())
    })
    .await
    .map_err(|_| anyhow::anyhow!("no valid Bluetooth input on reconnect"))?
}
impl NativeClient {
    pub async fn open(path: &Path) -> Result<Self> {
        Self::open_for_host(path, true).await
    }
    /// `families`: the host lists `raw_family::CAPABILITY`. Without it only a DualSense
    /// opens; any other family is refused here, before a guard starts, and plays typed.
    pub async fn open_for_host(path: &Path, families: bool) -> Result<Self> {
        let reader = RawDualSenseReader::open(path, crate::random_token()?)?;
        anyhow::ensure!(
            host_takes(&reader.offer, families),
            "this host relays only a DualSense on the raw lane"
        );
        let identity = reader.offer.identity_fingerprint()?;
        let output = super::hid_guard::HidGuard::start(path, &identity).await?;
        Ok(Self {
            offer: reader.offer.clone(),
            device: Some((reader, output)),
            identity,
            path: path.to_path_buf(),
            latest: None,
            retry_at: Instant::now(),
            pending: None,
        })
    }
    /// A DualSense connected during play: the first candidate that opens.
    pub async fn open_plugged_in(families: bool) -> Result<(Self, PathBuf)> {
        let mut last = anyhow::anyhow!("no DualSense found");
        for path in candidates(Path::new("/sys/class/hidraw"), Path::new("/dev")) {
            match Self::open_for_host(&path, families).await {
                Ok(native) => return Ok((native, path)),
                Err(error) => last = error.context(path.display().to_string()),
            }
        }
        Err(last)
    }
    /// The answer to `PadsUpdate::open_raw`: an opened pad takes the raw lane of `pads` if
    /// no pad holds it yet (`lane_free`). None: it is stopped and SDL reads it typed.
    pub async fn adopt_plugged_in(
        opened: Result<(Self, PathBuf)>,
        lane_free: bool,
        pads: &mut super::pads::Pads,
    ) -> Result<Option<Self>> {
        let (mut native, error) = match opened {
            Ok((mut native, path)) if lane_free => {
                let taken = native
                    .begin_attachment()
                    .and_then(|()| pads.raw_opened(Some((native.offer(), &path))));
                match taken {
                    Ok(()) => return Ok(Some(native)),
                    Err(error) => (Some(native), Some(error)),
                }
            }
            Ok((native, _)) => (Some(native), None),
            Err(error) => (None, Some(error)),
        };
        if let Some(error) = error {
            eprintln!("MyGS input: controller stays on SDL: {error:#}");
        }
        if let Some(native) = &mut native {
            let _ = native.stop().await;
        }
        pads.raw_opened(None)?;
        Ok(None)
    }
    pub async fn stop(&mut self) -> Result<()> {
        if let Some(pending) = self.pending.take() {
            pending.abort();
            let _ = pending.await;
        }
        self.latest = None;
        match self.device.take() {
            Some((_, mut output)) => output.stop().await,
            None => Ok(()),
        }
    }
    pub fn begin_attachment(&mut self) -> Result<()> {
        self.latest = None;
        match &mut self.device {
            Some((reader, _)) => reader.discard_pending_input(),
            None => Ok(()),
        }
    }
    pub fn identity(&self) -> &str {
        &self.identity
    }
    pub fn offer(&self) -> DualSenseHidOffer {
        self.offer.clone()
    }
    /// The physical form currently supplying raw input, absent while disconnected.
    pub fn bus(&self) -> Option<DualSenseBus> {
        self.device.as_ref().map(|(reader, _)| reader.bus())
    }
    /// The bus whose speaker and haptics this pad plays: only a standard DualSense has them,
    /// so another family never opens a USB speaker (which could be another pad's).
    pub fn audio_bus(&self) -> Option<DualSenseBus> {
        self.bus()
            .filter(|_| self.offer.family().is_ok_and(|f| f.audio()))
    }
    /// Audio producers exist only for the current healthy Bluetooth guard of a DualSense.
    pub fn audio_sender(&mut self) -> Option<super::hid_guard::HidAudioSender> {
        self.check_output();
        let audio = self.offer.family().is_ok_and(|f| f.audio());
        self.device.as_ref().and_then(|(reader, output)| {
            (audio && reader.bus() == DualSenseBus::Bluetooth).then(|| output.audio_sender())
        })
    }
    pub fn layout(&self) -> myinput::raw_family::Layout {
        self.offer
            .layout()
            .unwrap_or(myinput::raw_family::Layout::DualSense)
    }
    /// The output that stops this pad's motors and triggers.
    pub fn neutral_output(&self) -> Vec<u8> {
        self.layout().neutral_output()
    }
    /// Input with nothing held, in this pad's layout.
    pub fn neutral_input(&self) -> [u8; 64] {
        self.layout().neutral_input()
    }
    fn check_output(&mut self) {
        let error = self
            .device
            .as_mut()
            .and_then(|(_, output)| output.check_health().err());
        if let Some(error) = error {
            self.lost(error);
        }
    }
    /// The current raw slot is reserved while the alternate form is being tried.
    pub fn reconnecting(&self) -> bool {
        self.pending.is_some()
    }
    /// Its physical link holds: false after a read or write error until reconnect succeeds.
    pub fn connected(&self) -> bool {
        self.device.is_some()
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// An unplugged controller must not end the game session. Dropping the guard
    /// sends it EOF, so it neutralizes whatever it can still reach and exits.
    fn lost(&mut self, error: anyhow::Error) {
        let invalid = self
            .device
            .as_ref()
            .map_or(0, |(reader, _)| reader.invalid_reports());
        eprintln!(
            "MyGS input: controller disconnected (malformed Bluetooth reports: {invalid}): {error:#}"
        );
        self.device = None;
        self.latest = None;
        self.retry_at = Instant::now();
    }
    /// Open off the input tick, trying each matching form before falling back to SDL.
    async fn open_returned(offer: DualSenseHidOffer) -> Result<Opened> {
        let address = controller_address(&offer)
            .ok_or_else(|| anyhow::anyhow!("missing controller address"))?;
        let mut last = anyhow::anyhow!("controller not present");
        for path in candidates(Path::new("/sys/class/hidraw"), Path::new("/dev")) {
            let mut reader = match RawDualSenseReader::open(&path, crate::random_token()?) {
                Ok(reader)
                    if controller_address(&reader.offer) == Some(address)
                        && reader.offer.product == offer.product =>
                {
                    reader
                }
                Ok(_) => continue,
                Err(error) => {
                    last = error;
                    continue;
                }
            };
            if let Err(error) =
                confirm_returned_input(reader.bus(), || reader.drain_latest_input()).await
            {
                last = error;
                continue;
            }
            // Guard ownership verifies this open's full offer, not the old bus's bytes.
            let fingerprint = reader.offer.identity_fingerprint()?;
            match super::hid_guard::HidGuard::start(&path, &fingerprint).await {
                Ok(output) => {
                    if let Err(error) = reader.discard_pending_input() {
                        last = error;
                        continue;
                    }
                    return Ok((reader, output, path));
                }
                Err(error) => last = error,
            }
        }
        Err(last)
    }
    /// Poll the background open. Even slow guard readiness never blocks an input tick.
    /// Success is installed here; the caller closes typed SDL handles before feedback.
    pub async fn reconnect(&mut self) -> bool {
        if self.device.is_some() {
            return false;
        }
        if let Some(pending) = &self.pending {
            if !pending.is_finished() {
                return false;
            }
            let result = self
                .pending
                .take()
                .expect("finished reconnect")
                .await
                .map_err(anyhow::Error::from)
                .and_then(std::convert::identity);
            match result {
                Ok((reader, output, path)) => {
                    self.offer = reader.offer.clone();
                    self.device = Some((reader, output));
                    self.path = path;
                    if let Some(bus) = self.bus() {
                        eprintln!("MyGS input: controller reconnected ({bus:?})");
                    }
                    return true;
                }
                Err(error) => {
                    self.retry_at = Instant::now() + Duration::from_secs(5);
                    eprintln!("MyGS input: controller not taken back yet: {error:#}");
                    return false;
                }
            }
        }
        if Instant::now() >= self.retry_at {
            self.pending = Some(tokio::spawn(Self::open_returned(self.offer.clone())));
        }
        false
    }
    /// Forward only a newly read latest full report. Quiet or stale source reads
    /// do not renew the independent host input lease.
    pub fn latest_input(&mut self) -> Result<Option<&[u8]>> {
        Ok(self.latest_timed_input()?.map(|(bytes, _)| bytes))
    }
    pub fn latest_timed_input(&mut self) -> Result<Option<(&[u8], Instant)>> {
        // Poll the guard even when the game has no rumble/state to send.
        self.check_output();
        let Some((reader, _)) = &mut self.device else {
            return Ok(None);
        };
        match reader.drain_latest_timed_input() {
            Ok(latest) => self.latest = latest,
            Err(error) => self.lost(error),
        }
        Ok(self
            .latest
            .as_ref()
            .map(|(bytes, at)| (bytes.as_slice(), *at)))
    }
    pub fn feedback(&mut self, report: &[u8]) -> Result<()> {
        let Some((_, output)) = &mut self.device else {
            return Ok(());
        };
        if let Err(error) = output.send(report) {
            self.lost(error);
        }
        Ok(())
    }
}
impl Drop for NativeClient {
    fn drop(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.abort();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn test_offer(address: [u8; 6]) -> DualSenseHidOffer {
        myinput::virtual_dualsense::synthetic_offer("ab".repeat(32), address)
    }
    #[test]
    fn an_older_host_takes_only_the_dualsense_raw() {
        let dualsense = test_offer([1, 2, 3, 4, 5, 6]);
        for product in [0x0df2, 0x05c4, 0x09cc] {
            let other = DualSenseHidOffer {
                product,
                ..dualsense.clone()
            };
            assert!(host_takes(&other, true));
            assert!(!host_takes(&other, false), "{product:04x}");
        }
        assert!(host_takes(&dualsense, false));
    }
    fn tree(name: &str, nodes: &[(&str, &str)]) -> Result<PathBuf> {
        let root = std::env::temp_dir().join(format!("mygs-native-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (node, hid_id) in nodes {
            let device = root.join(node).join("device");
            std::fs::create_dir_all(&device)?;
            std::fs::write(
                device.join("uevent"),
                format!("DRIVER=playstation\nHID_ID={hid_id}\n"),
            )?;
        }
        Ok(root)
    }
    #[test]
    fn finds_the_same_pad_on_a_new_node() -> Result<()> {
        let root = tree(
            "new-node",
            &[
                ("hidraw0", "0018:000004F3:00003195"),
                ("hidraw5", "0003:0000054C:00000CE6"),
            ],
        )?;
        let found = candidates(&root, Path::new("/dev"));
        assert_eq!(found, vec![PathBuf::from("/dev/hidraw5")]);
        std::fs::remove_dir_all(root)?;
        Ok(())
    }
    #[test]
    fn ignores_another_dualsense() {
        assert_ne!(
            controller_address(&test_offer([1, 2, 3, 4, 5, 6])),
            controller_address(&test_offer([6, 5, 4, 3, 2, 1]))
        );
    }
    #[test]
    fn accepts_bluetooth_and_prefers_usb_over_node_order() -> Result<()> {
        let root = tree(
            "both-buses",
            &[
                ("hidraw1", "0005:0000054C:00000CE6"),
                ("hidraw7", "0003:0000054C:00000CE6"),
            ],
        )?;
        assert_eq!(
            candidates(&root, Path::new("/dev")),
            vec![PathBuf::from("/dev/hidraw7"), PathBuf::from("/dev/hidraw1")]
        );
        std::fs::remove_dir_all(root)?;
        Ok(())
    }
    #[test]
    fn a_new_bus_offer_matches_by_address_despite_a_different_fingerprint() -> Result<()> {
        let original = test_offer([1, 2, 3, 4, 5, 6]);
        let mut returned = original.clone();
        returned.usb_version ^= 1;
        returned.features.get_mut(&0x20).unwrap()[12] ^= 1;
        assert_ne!(
            original.identity_fingerprint()?,
            returned.identity_fingerprint()?
        );
        assert_eq!(controller_address(&original), controller_address(&returned));
        returned.features.remove(&9);
        assert!(controller_address(&returned).is_none());
        Ok(())
    }
    #[tokio::test(start_paused = true)]
    async fn returning_bluetooth_reader_must_supply_valid_input() -> Result<()> {
        let recorded =
            include_bytes!("../../../input/myinput/tests/fixtures/dualsense/bt-input-00.bin");
        let mut damaged = *recorded;
        damaged[10] ^= 1;
        let decode = |report: &[u8]| myinput::dualsense_bt::input_to_usb(report).map(Vec::from);
        assert!(
            confirm_returned_input(DualSenseBus::Bluetooth, || Ok(decode(&damaged)))
                .await
                .is_err()
        );
        let mut packets = [&damaged, recorded].into_iter();
        confirm_returned_input(DualSenseBus::Bluetooth, || {
            Ok(decode(packets.next().unwrap()))
        })
        .await?;
        assert!(packets.next().is_none());
        confirm_returned_input(DualSenseBus::Usb, || {
            panic!("USB does not need Bluetooth validation")
        })
        .await?;
        Ok(())
    }
    fn disconnected() -> NativeClient {
        let offer = test_offer([1, 2, 3, 4, 5, 6]);
        NativeClient {
            identity: offer.identity_fingerprint().unwrap(),
            offer,
            device: None,
            path: "/dev/hidraw3".into(),
            latest: None,
            retry_at: Instant::now() + Duration::from_secs(60),
            pending: None,
        }
    }
    #[tokio::test]
    async fn a_slow_guard_open_does_not_hold_the_input_tick() -> Result<()> {
        let mut native = disconnected();
        let identity = native.identity().to_owned();
        native.pending = Some(tokio::spawn(std::future::pending::<Result<Opened>>()));
        assert!(!tokio::time::timeout(Duration::from_millis(50), native.reconnect()).await?);
        assert!(native.reconnecting() && !native.connected());
        assert_eq!(native.bus(), None);
        assert_eq!(native.identity(), identity);
        native.stop().await?;
        assert!(!native.reconnecting());
        Ok(())
    }
    #[tokio::test]
    async fn a_failed_background_open_releases_the_probe_and_backs_off() -> Result<()> {
        let mut native = disconnected();
        native.pending = Some(tokio::spawn(async { anyhow::bail!("fixture open failed") }));
        tokio::time::timeout(Duration::from_secs(1), async {
            while !native.pending.as_ref().unwrap().is_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert!(!native.reconnect().await);
        assert!(!native.reconnecting() && !native.connected());
        assert_eq!(native.bus(), None);
        assert!(!native.reconnect().await);
        assert!(!native.reconnecting(), "the failed open must back off");
        Ok(())
    }
    #[test]
    fn ignores_other_models() -> Result<()> {
        let root = tree(
            "other",
            &[
                ("hidraw2", "0003:0000054C:00000BA0"),
                ("hidraw3", "0003:0000045E:00000B12"),
                ("hidraw4", "0004:0000054C:00000CE6"),
            ],
        )?;
        assert!(candidates(&root, Path::new("/dev")).is_empty());
        std::fs::remove_dir_all(root)?;
        Ok(())
    }
    /// Every family of the table takes the raw lane, the cable first.
    #[test]
    fn finds_every_raw_family() -> Result<()> {
        let root = tree(
            "families",
            &[
                ("hidraw1", "0005:0000054C:000009CC"),
                ("hidraw2", "0003:0000054C:000005C4"),
                ("hidraw3", "0005:0000054C:00000DF2"),
                ("hidraw4", "0003:0000054C:00000DF2"),
            ],
        )?;
        let found = candidates(&root, Path::new("/dev"));
        assert_eq!(
            found,
            ["hidraw2", "hidraw4", "hidraw1", "hidraw3"].map(|n| PathBuf::from("/dev").join(n))
        );
        std::fs::remove_dir_all(root)?;
        Ok(())
    }
    #[tokio::test]
    async fn disconnected_or_stopped_clients_never_supply_audio_senders() -> Result<()> {
        let mut native = disconnected();
        assert!(native.audio_sender().is_none());
        assert!(native.latest_input()?.is_none());
        native.stop().await?;
        assert!(native.audio_sender().is_none());
        assert!(!native.connected());
        Ok(())
    }
}
