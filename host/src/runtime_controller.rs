//! The raw relay of one slot (a DualSense, DualSense Edge or DualShock 4, `raw_family`): the
//! client's own output and input pass through, with input rewrites for active layouts.
use anyhow::{Context, Result, ensure};
use mss_transport::{MediaFrame, MediaKind};
use myinput::raw_family::Layout;
use myinput::uhid::UhidDualSense;
use myinput::virtual_dualsense::MotionCalibration;
use myinput::{ControllerCapabilities, DualSenseHidOffer, Feedback};
use std::time::{Duration, Instant};

use super::slots::Relay;

pub struct NativeController {
    relay: UhidDualSense,
    last_sequence: Option<u64>,
    output: NativeOutput,
    /// The calibration of the pad whose raw reports come in, when it is not the device's
    /// own (`raw_source`): its motion is converted to the calibration the game read.
    source: Option<MotionCalibration>,
}
#[derive(Default)]
struct OutputCache {
    reports: std::collections::VecDeque<Vec<u8>>,
}
impl OutputCache {
    fn remember(&mut self, report: Vec<u8>) -> Result<()> {
        myinput::rawhid::validate_raw_output(&report)?;
        // The validity masks say which fields a report updates. A newer report
        // replaces the older ones it covers; partly overlapping ones are kept in
        // order, so replaying them ends in the same state.
        self.reports
            .retain(|old| !myinput::rawhid::output_covers(&report, old));
        if self.reports.len() >= 32 {
            self.reports.pop_front();
        }
        self.reports.push_back(report);
        Ok(())
    }
}
/// Raw input this old leaves the virtual device neutral: the pad is gone.
const NEUTRAL_AFTER: Duration = Duration::from_millis(250);
/// What the game last asked of the pad, and when to send it to the client again.
/// Pure: the virtual device is driven by the caller.
#[derive(Default)]
struct NativeOutput {
    /// The neutral output of the relay's family; a DualSense's when empty.
    neutral: Vec<u8>,
    cache: OutputCache,
    last_input: Option<Instant>,
    restore: bool,
    last_renewal: Option<Instant>,
}
impl NativeOutput {
    fn input_at(&mut self, now: Instant) {
        if self.last_input.is_none() {
            self.restore = true;
        }
        self.last_input = Some(now);
    }
    fn release(&mut self) {
        self.last_input = None;
        self.restore = false;
        self.last_renewal = None;
    }
    /// Returns whether the virtual device must be neutralised now, and the
    /// reports to send to the client, in order.
    fn step(&mut self, now: Instant, fresh: Vec<Vec<u8>>) -> Result<(bool, Vec<Vec<u8>>)> {
        let mut send = vec![];
        let neutral = self
            .last_input
            .is_some_and(|last| now.saturating_duration_since(last) >= NEUTRAL_AFTER);
        if neutral {
            self.release();
            send.push(if self.neutral.is_empty() {
                myinput::rawhid::neutral_output_report()
            } else {
                self.neutral.clone()
            });
        }
        for report in fresh {
            self.cache.remember(report.clone())?;
            // Not a renewal: a game writing one group every frame must not
            // postpone re-sending the others.
            if self.last_input.is_some() && !self.restore {
                send.push(report);
            }
        }
        if self.last_input.is_some() && self.restore {
            send.extend(self.cache.reports.iter().cloned());
            self.restore = false;
            self.last_renewal = Some(now);
        } else if self.last_input.is_some()
            && self.last_renewal.is_some_and(|last| {
                now.saturating_duration_since(last) >= Duration::from_millis(50)
            })
        {
            // Everything, not only the newest: the client guard may have cleared the
            // pad after a stalled feedback stream, and it skips unchanged groups.
            send.extend(self.cache.reports.iter().cloned());
            self.last_renewal = Some(now);
        }
        Ok((neutral, send))
    }
}
impl NativeController {
    /// Creates relay number `relay` of the session (`Controllers::next_relay`) and waits
    /// until the kernel driver and its nodes are ready.
    pub async fn create(
        mut offer: DualSenseHidOffer,
        server_session: &str,
        relay: u8,
    ) -> Result<Self> {
        offer.session_id = server_session.to_owned();
        let neutral = offer.layout()?.neutral_output();
        let mut relay = UhidDualSense::create_relay(offer, relay)?;
        let mut output = NativeOutput {
            neutral,
            ..NativeOutput::default()
        };
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                for report in relay.poll_outputs()? {
                    output.cache.remember(report)?;
                }
                let ready = relay.readiness()?;
                let raw_ready = ready.hidraw_nodes.iter().any(|path| {
                    std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(path)
                        .is_ok()
                });
                let pad_ready = ready.event_nodes.iter().any(|path| evdev_ready(path));
                if ready.driver.as_deref() == Some("playstation") && raw_ready && pad_ready {
                    return Ok::<(), anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .context("native controller driver readiness timed out")??;
        relay.neutralize()?;
        Ok(Self {
            relay,
            last_sequence: None,
            output,
            source: None,
        })
    }
    /// A seat's own DualSense, made before any controller is known and kept for the whole
    /// game: fed typed, or with the raw reports of whichever DualSense holds the seat. It
    /// answers feature requests from its own synthetic offer, never the physical pad's:
    /// the kernel and the game read them once, when the device appeared. So a raw pad's
    /// motion is converted to the synthetic calibration (`raw_source`).
    pub fn kept(device: UhidDualSense) -> Self {
        Self {
            relay: device,
            last_sequence: None,
            output: NativeOutput::default(),
            source: None,
        }
    }
}
impl Relay for NativeController {
    /// The pad whose raw reports follow, by its calibration (feature report 0x05). One the
    /// device does not answer with is converted on input; an unreadable one is not.
    fn raw_source(&mut self, calibration: &[u8]) {
        self.source = MotionCalibration::parse(calibration)
            .filter(|_| self.relay.calibration() != Some(calibration));
    }
    fn layout_calibration(&self) -> Option<MotionCalibration> {
        MotionCalibration::parse_sony(self.relay.layout(), self.relay.calibration()?)
    }
    /// The vendor and product the game sees.
    fn identity(&self) -> (u16, u16) {
        self.relay.identity()
    }
    /// `controller_audio`: the session streams the pad's speaker and haptics sink.
    fn capabilities(&self, controller_audio: bool) -> ControllerCapabilities {
        let dualsense = self.relay.layout() == Layout::DualSense;
        ControllerCapabilities {
            adaptive_triggers: dualsense,
            ..relay_capabilities(
                self.relay.readiness().is_ok_and(|r| r.touch_isolated),
                controller_audio && dualsense,
            )
        }
    }
    fn input(&mut self, frame: &MediaFrame, current_epoch: u64) -> Result<Instant> {
        self.input_with(frame, current_epoch, &mut |_| Ok(()))
    }
    fn input_with(
        &mut self,
        frame: &MediaFrame,
        current_epoch: u64,
        map: &mut (dyn FnMut(&mut [u8; 64]) -> Result<()> + '_),
    ) -> Result<Instant> {
        ensure!(
            frame.kind == MediaKind::HidInput && frame.epoch == current_epoch && current_epoch != 0,
            "wrong native controller epoch/kind"
        );
        ensure!(
            self.last_sequence
                .is_none_or(|sequence| frame.frame_id > sequence),
            "stale native controller sequence"
        );
        myinput::rawhid::validate_raw_input(&frame.payload)?;
        let mut report: [u8; 64] = frame.payload.as_slice().try_into()?;
        if let Some((source, device)) = self
            .source
            .zip(self.relay.calibration().and_then(MotionCalibration::parse))
        {
            source.convert(&device, &mut report);
        }
        map(&mut report)?;
        self.relay.send_input(&report)?;
        self.last_sequence = Some(frame.frame_id);
        let written = Instant::now();
        self.output.input_at(written);
        Ok(written)
    }
    /// The kernel HID device of this relay's UHID DualSense.
    fn sysfs_path(&mut self) -> Option<std::path::PathBuf> {
        self.relay.readiness().ok()?.sysfs_path
    }
    fn release(&mut self) -> Result<()> {
        self.relay.neutralize()?;
        self.output.release();
        Ok(())
    }
    fn new_attachment(&mut self) -> Result<()> {
        self.release()?;
        self.last_sequence = None;
        Ok(())
    }
    /// A held layout changed between native packets. Keep the raw input lease as is.
    fn send_mapped_raw(&mut self, report: &[u8]) -> Result<()> {
        self.relay.send_input(report)
    }
    /// Typed lane: an input report encoded from a snapshot, into the same device.
    fn send_input(&mut self, report: &[u8]) -> Result<()> {
        self.relay.send_input(report)
    }
    /// Typed lane: the game's output reports, also remembered so the raw lane's return
    /// restores what the game set meanwhile.
    fn outputs(&mut self) -> Result<Vec<Vec<u8>>> {
        let reports = self.relay.poll_outputs()?;
        for report in &reports {
            let _ = self.output.cache.remember(report.clone()); // a malformed one is not restored
        }
        Ok(reports)
    }
    /// No raw input since the last release, or none for the neutralising interval.
    fn idle(&self) -> bool {
        self.output
            .last_input
            .is_none_or(|last| last.elapsed() >= NEUTRAL_AFTER)
    }
    /// What the game last set, oldest first.
    fn remembered(&self) -> Vec<Vec<u8>> {
        self.output.cache.reports.iter().cloned().collect()
    }
    fn poll_feedback(&mut self, now: Instant) -> Result<Vec<Feedback>> {
        let fresh = self.relay.poll_outputs()?;
        let (neutral, send) = self.output.step(now, fresh)?;
        if neutral {
            self.relay.neutralize()?;
        }
        Ok(send
            .into_iter()
            .map(|report| Feedback::RawHid { report })
            .collect())
    }
}

fn relay_capabilities(touchpad: bool, controller_audio: bool) -> ControllerCapabilities {
    ControllerCapabilities {
        buttons: true,
        sticks: true,
        motion: true,
        touchpad,
        rumble: true,
        adaptive_triggers: true,
        lights: true,
        hd_haptics: controller_audio,
        speaker: controller_audio,
        microphone: false,
    }
}
fn evdev_ready(path: &std::path::Path) -> bool {
    myinput::PhysicalInput::open(path).is_ok_and(|device| device.is_gamepad())
}
#[cfg(test)]
mod tests {
    use super::*;
    use mss_transport::*;
    fn output(group: u8, value: u8) -> Vec<u8> {
        let mut report = myinput::rawhid::neutral_output_report();
        report[1] = group;
        report[11] = value;
        report
    }
    /// The lost-trigger case: the feedback stream stalls long enough for the client
    /// guard to clear the pad while input keeps arriving, so the host never resets.
    #[test]
    fn a_trigger_program_returns_after_the_guard_lease_expired() -> Result<()> {
        use std::io::Write;
        struct Recorder(Vec<Vec<u8>>);
        impl myinput::report_guard::HidReportSink for Recorder {
            fn write_report(&mut self, report: &[u8]) -> Result<()> {
                self.0.push(report.to_vec());
                Ok(())
            }
        }
        let (read, write) = std::io::pipe()?;
        let guard = std::thread::spawn(move || {
            let mut sink = Recorder(vec![]);
            let input = std::fs::File::from(std::os::fd::OwnedFd::from(read));
            myinput::report_guard::run_report_guard(input, &mut sink, Duration::from_millis(30))
                .map(|_| sink.0)
        });
        let mut pipe = write;
        let mut deliver = |reports: Vec<Vec<u8>>| -> Result<()> {
            for report in reports {
                pipe.write_all(&(report.len() as u16).to_be_bytes())?;
                pipe.write_all(&report)?;
            }
            std::thread::sleep(Duration::from_millis(5));
            Ok(())
        };
        let (trigger, rumble) = (output(0x0c, 1), output(0x03, 200));
        let mut out = NativeOutput::default();
        out.input_at(Instant::now());
        deliver(
            out.step(Instant::now(), vec![trigger.clone(), rumble.clone()])?
                .1,
        )?;
        std::thread::sleep(Duration::from_millis(80)); // stalled stream: the guard clears the pad
        out.input_at(Instant::now());
        let (neutral, renewed) = out.step(Instant::now(), vec![])?;
        assert!(!neutral);
        deliver(renewed)?;
        drop(deliver);
        drop(pipe);
        let cleared = myinput::rawhid::neutral_output_report();
        assert_eq!(
            guard.join().unwrap()?,
            vec![
                trigger.clone(),
                rumble.clone(),
                cleared.clone(),
                trigger,
                rumble,
                cleared
            ]
        );
        Ok(())
    }
    #[test]
    fn relay_reports_haptics_and_speaker_when_audio_is_attached() {
        let with = relay_capabilities(true, true);
        assert!(with.hd_haptics && with.speaker && !with.microphone);
        let without = relay_capabilities(true, false);
        assert!(!without.hd_haptics && !without.speaker);
    }
    #[test]
    fn renewal_sends_every_remembered_group_not_only_the_last() -> Result<()> {
        let t0 = Instant::now();
        let (trigger, rumble) = (output(0x0c, 1), output(0x03, 200));
        let mut out = NativeOutput::default();
        out.input_at(t0);
        out.step(t0, vec![trigger.clone(), rumble.clone()])?;
        let (neutral, sent) = out.step(t0 + Duration::from_millis(60), vec![])?;
        assert!(!neutral);
        assert_eq!(sent, vec![trigger, rumble]);
        Ok(())
    }
    #[test]
    fn a_thirty_third_group_drops_the_oldest_instead_of_failing() -> Result<()> {
        let mut cache = OutputCache::default();
        for index in 0..33u8 {
            // One bit in each mask byte: no report covers another.
            let mut report = myinput::rawhid::neutral_output_report();
            report[1] = 1 << (index % 8);
            report[2] = 1 << (index / 8);
            report[11] = index;
            cache.remember(report)?;
        }
        assert_eq!(cache.reports.len(), 32);
        assert_eq!(cache.reports.front().unwrap()[11], 1);
        Ok(())
    }
    #[test]
    fn a_report_covering_an_older_one_replaces_it() -> Result<()> {
        let (both, right) = (output(0x0c, 1), output(0x04, 9));
        let mut cache = OutputCache::default();
        cache.remember(both.clone())?;
        cache.remember(right.clone())?;
        assert_eq!(cache.reports, [both.clone(), right]);
        cache.remember(both.clone())?;
        assert_eq!(cache.reports, [both]);
        Ok(())
    }
    #[test]
    fn fresh_output_every_frame_does_not_starve_the_renewal() -> Result<()> {
        let t0 = Instant::now();
        let trigger = output(0x0c, 1);
        let mut out = NativeOutput::default();
        out.input_at(t0);
        out.step(t0, vec![trigger.clone(), output(0x03, 0)])?;
        let mut renewed = false;
        for frame in 1..=6u8 {
            let now = t0 + Duration::from_millis(10 * u64::from(frame));
            out.input_at(now);
            let (_, sent) = out.step(now, vec![output(0x03, frame)])?;
            renewed |= sent.contains(&trigger);
        }
        assert!(renewed, "the trigger program was never sent again");
        Ok(())
    }
    fn synthetic_offer() -> DualSenseHidOffer {
        // The kernel driver refuses an address it already knows, so each run takes its own.
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            .to_le_bytes();
        let mac = [2, time[0], time[1], time[2], time[3], time[4]];
        myinput::virtual_dualsense::synthetic_offer("cd".repeat(32), mac)
    }
    #[test]
    fn output_cache_keeps_latest_mask_updates_in_chronological_restore_order() {
        let mut cache = OutputCache::default();
        let mut trigger = myinput::rawhid::neutral_output_report();
        trigger[1] = 0x0c;
        trigger[11] = 1;
        cache.remember(trigger.clone()).unwrap();
        let mut light = trigger.clone();
        light[1] = 0;
        light[2] = 4;
        light[45] = 10;
        cache.remember(light.clone()).unwrap();
        trigger[11] = 5;
        cache.remember(trigger.clone()).unwrap();
        assert_eq!(
            cache.reports.iter().collect::<Vec<_>>(),
            vec![&light, &trigger]
        );
    }
    #[tokio::test]
    #[ignore = "uses only owned synthetic native UHID and pinned QUIC; requires preloaded hid_playstation"]
    async fn native_epoch_and_sequence_gates_before_kernel_then_reverse_raw_output() -> Result<()> {
        ensure!(
            std::path::Path::new("/sys/module/hid_playstation").exists(),
            "native driver must already be loaded"
        );
        let offer = synthetic_offer();
        let expected_identity = offer.identity_fingerprint()?;
        let server_session = crate::random_token()?;
        let mut renamed = offer.clone();
        renamed.session_id = server_session.clone();
        ensure!(
            renamed.identity_fingerprint()? == expected_identity,
            "controller identity changed during server nonce replacement"
        );
        let mut controller = NativeController::create(offer, &server_session, 1).await?;
        let directory =
            std::env::temp_dir().join(format!("mygs-native-wire-{}", crate::random_token()?));
        let identity = ServerIdentity::load_or_create(&directory)?;
        let endpoint = bind_server("127.0.0.1:0".parse()?, &identity)?;
        let accepting = async {
            endpoint
                .accept()
                .await
                .context("missingQUICpeer")?
                .await
                .map_err(anyhow::Error::from)
        };
        let (client, server) = tokio::join!(
            mss_transport::connect(endpoint.local_addr()?, identity.certificate_der()),
            accepting
        );
        let (client_endpoint, client) = client?;
        let server = server?;
        let mut report = myinput::rawhid::neutral_input_report();
        report[1] = 192;
        report[8] = 0x28;
        for packet in fragment_epoch(MediaKind::HidInput, 7, 0, &report, 1200)? {
            client.send_datagram(packet)?;
        }
        let bytes = tokio::time::timeout(Duration::from_secs(2), server.read_datagram()).await??;
        let frame = Reassembler::default()
            .push(&bytes, Instant::now())?
            .context("native frame incomplete")?;
        ensure!(
            controller.input(&frame, 8).is_err(),
            "wrongepoch nativepacket accepted"
        );
        controller.input(&frame, 7)?;
        ensure!(
            controller.input(&frame, 7).is_err(),
            "duplicate nativepacket accepted"
        );
        let ready = controller.relay.readiness()?;
        let hidraw = ready
            .hidraw_nodes
            .first()
            .context("ownednativehidrawmissing")?;
        let mut raw = std::fs::OpenOptions::new().write(true).open(hidraw)?;
        let mut trigger = myinput::rawhid::neutral_output_report();
        trigger[1] = 0x0c;
        trigger[11] = 1;
        trigger[12] = 40;
        trigger[13] = 100;
        let expected = trigger.clone();
        let writing = tokio::task::spawn_blocking(move || {
            use std::io::Write;
            raw.write_all(&trigger)
        });
        let feedback = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                for feedback in controller.poll_feedback(Instant::now())? {
                    if matches!(&feedback,Feedback::RawHid{report}if*report==expected) {
                        return Ok::<_, anyhow::Error>(feedback);
                    }
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .context("native kernel output not returned")??;
        writing.await??;
        let Feedback::RawHid {
            report: output_report,
        } = feedback
        else {
            unreachable!()
        };
        let (cancel, cancelled) = tokio::sync::watch::channel(false);
        let (sender, worker) = mss_transport::open_native_hid(&server, 7, cancelled).await?;
        sender.try_send(&output_report)?;
        let stream = client.accept_uni().await?;
        let mut reader = mss_transport::NativeHidReader::new(stream, 7).await?;
        let returned = reader
            .next()
            .await?
            .context("native reliable feedback EOF")?;
        ensure!(
            returned.sequence == 0 && returned.report == expected,
            "native reliable feedback changed"
        );
        let _ = cancel.send(true);
        let _ = worker.await;
        controller.input(
            &MediaFrame {
                kind: MediaKind::HidInput,
                epoch: 7,
                frame_id: 1,
                pts_ns: None,
                payload: report.to_vec(),
            },
            7,
        )?;
        let renewed = controller.poll_feedback(Instant::now() + Duration::from_millis(110))?;
        ensure!(
            renewed
                .iter()
                .any(|f| matches!(f,Feedback::RawHid{report}if*report==expected)),
            "persistent trigger state was not renewed"
        );
        controller.release()?;
        ensure!(
            controller
                .poll_feedback(Instant::now() + Duration::from_millis(120))?
                .is_empty(),
            "detached controller renewed outputs"
        );
        client.close(0u32.into(), b"testdone");
        server.close(0u32.into(), b"testdone");
        client_endpoint.close(0u32.into(), b"testdone");
        endpoint.close(0u32.into(), b"testdone");
        client_endpoint.wait_idle().await;
        endpoint.wait_idle().await;
        std::fs::remove_dir_all(directory)?;
        Ok(())
    }
}
