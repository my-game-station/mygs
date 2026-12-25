//! Lease-limited report pump shared by the physical guard and safe test fixtures.
use crate::raw_family::Layout;
use crate::rawhid::{output_covers, output_overlaps};
use anyhow::{Context, Result, ensure};
use nix::{
    fcntl::{FcntlArg, OFlag, fcntl},
    poll::{PollFd, PollFlags, poll},
};
use std::{
    fs::File,
    io::Read,
    os::fd::{AsFd, AsRawFd},
    time::{Duration, Instant},
};

pub trait HidReportSink {
    fn supports_audio(&self) -> bool {
        false
    }
    /// The pad family's reports: only its own output shape is written.
    fn layout(&self) -> Layout {
        Layout::DualSense
    }
    fn write_report(&mut self, report: &[u8]) -> Result<()>;
}
/// Copy stdin's fd without changing ownership of the process-global standard stream.
pub fn stdin_file() -> Result<File> {
    Ok(File::from(std::io::stdin().as_fd().try_clone_to_owned()?))
}
/// Binary protocol: u16 big-endian length followed by USB state or bounded Bluetooth audio.
/// No paths, feature writes, shell commands, or unbounded allocation are accepted.
pub fn run_report_guard(
    mut input: File,
    sink: &mut impl HidReportSink,
    lease: Duration,
) -> Result<()> {
    ensure!(
        lease > Duration::ZERO && lease <= Duration::from_secs(1),
        "invalid report guard lease"
    );
    let layout = sink.layout();
    let neutral_output_report = || layout.neutral_output();
    let flags = fcntl(input.as_raw_fd(), FcntlArg::F_GETFL)?;
    fcntl(
        input.as_raw_fd(),
        FcntlArg::F_SETFL(OFlag::from_bits_truncate(flags) | OFlag::O_NONBLOCK),
    )?;
    let result =
        (|| -> Result<()> {
            let mut prefix = [0u8; 2];
            let mut prefix_used = 0usize;
            let mut expected = None;
            let mut body = Vec::with_capacity(64);
            let mut active: Option<Instant> = None;
            let mut partial: Option<Instant> = None;
            // Reports written since the pad was last cleared, oldest first, without
            // those a later one covers.
            let mut written: Vec<Vec<u8>> = Vec::new();
            loop {
                let now = Instant::now();
                ensure!(
                    partial.is_none_or(|started| now < started + lease),
                    "partial HID report exceeded deadline"
                );
                if active.is_some_and(|started| now >= started + lease) {
                    // Expire state independently even while an audio frame is arriving.
                    sink.write_report(&neutral_output_report())
                        .context("cannot neutralize expired controller output")?;
                    active = None;
                    written.clear();
                }
                let deadline = match (active, partial) {
                    (Some(a), Some(p)) => Some(std::cmp::min(a, p) + lease),
                    (Some(a), None) => Some(a + lease),
                    (None, Some(p)) => Some(p + lease),
                    (None, None) => None,
                };
                let wait = deadline
                    .map_or(lease, |deadline| deadline.saturating_duration_since(now))
                    .as_millis()
                    .clamp(1, 1000) as u16;
                let mut descriptors = [PollFd::new(
                    input.as_fd(),
                    PollFlags::POLLIN | PollFlags::POLLHUP | PollFlags::POLLERR,
                )];
                match poll(&mut descriptors, wait) {
                    Ok(0) => continue,
                    Ok(_) => {}
                    Err(nix::errno::Errno::EINTR) => continue,
                    Err(error) => return Err(error.into()),
                }
                let mut bytes = [0u8; 256];
                let count = match input.read(&mut bytes) {
                    Ok(count) => count,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => continue,
                    Err(error) => return Err(error.into()),
                };
                if count == 0 {
                    ensure!(
                        prefix_used == 0 && body.is_empty(),
                        "EOF in a partial HID report"
                    );
                    return Ok(());
                }
                for byte in &bytes[..count] {
                    partial.get_or_insert_with(Instant::now);
                    if let Some(length) = expected {
                        body.push(*byte);
                        if body.len() == length {
                            if body.first() != Some(&layout.output_id()) {
                                ensure!(sink.supports_audio(), "audio requires Bluetooth");
                                crate::dualsense_bt::validate_audio_report(&body)?;
                                sink.write_report(&body)?;
                                body.clear();
                                prefix_used = 0;
                                expected = None;
                                partial = None;
                                continue;
                            }
                            layout.validate_output(&body)?;
                            // Identical renewals refresh only the lease; rewriting an
                            // adaptive-trigger program could restart its physical phase.
                            if body == neutral_output_report() {
                                // The producer cleared the pad: everything must be written again.
                                sink.write_report(&body)?;
                                written.clear();
                            } else if !written.iter().position(|old| *old == body).is_some_and(
                                |at| {
                                    !written[at + 1..]
                                        .iter()
                                        .any(|later| output_overlaps(later, &body))
                                },
                            ) {
                                // New, or something written since touched the same fields.
                                sink.write_report(&body)?;
                                written.retain(|old| !output_covers(&body, old));
                                if written.len() >= 32 {
                                    written.remove(0);
                                }
                                written.push(body.clone());
                            }
                            body.clear();
                            prefix_used = 0;
                            expected = None;
                            partial = None;
                            active = Some(Instant::now());
                        }
                    } else {
                        prefix[prefix_used] = *byte;
                        prefix_used += 1;
                        if prefix_used == 2 {
                            let length = usize::from(u16::from_be_bytes(prefix));
                            ensure!(
                                layout.output_lens().contains(&length)
                                    || (sink.supports_audio() && matches!(length, 142 | 398)),
                                "invalid HID report frame length"
                            );
                            expected = Some(length);
                        }
                    }
                }
            }
        })();
    // A guard remains alive after the producer dies specifically to run this.
    let neutral = sink
        .write_report(&neutral_output_report())
        .context("cannot neutralize controller output");
    result?;
    neutral
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::rawhid::neutral_output_report;
    use std::io::Write;

    struct Recorder(Vec<Vec<u8>>);
    impl HidReportSink for Recorder {
        fn write_report(&mut self, report: &[u8]) -> Result<()> {
            self.0.push(report.to_vec());
            Ok(())
        }
    }
    fn output(group: u8, value: u8) -> Vec<u8> {
        let mut report = neutral_output_report();
        report[1] = group;
        report[11] = value;
        report
    }
    /// Feeds `steps` (a report, or a pause) to a guard with a 30 ms lease and
    /// returns everything it wrote, including the final neutral.
    fn run(steps: Vec<Result<Vec<u8>, Duration>>) -> Result<Vec<Vec<u8>>> {
        let (read, write) = nix::unistd::pipe()?;
        let guard = std::thread::spawn(move || {
            let mut sink = Recorder(vec![]);
            run_report_guard(File::from(read), &mut sink, Duration::from_millis(30)).map(|_| sink.0)
        });
        let mut pipe = File::from(write);
        for step in steps {
            match step {
                Ok(report) => {
                    pipe.write_all(&(report.len() as u16).to_be_bytes())?;
                    pipe.write_all(&report)?;
                    // Let the guard take this report before the next one arrives.
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(pause) => std::thread::sleep(pause),
            }
        }
        drop(pipe);
        guard.join().unwrap()
    }
    /// A DualShock 4's guard writes only DualShock 4 output and neutralizes it as one.
    #[test]
    fn a_dualshock4_guard_refuses_dualsense_output() -> Result<()> {
        struct Ds4(Vec<Vec<u8>>);
        impl HidReportSink for Ds4 {
            fn layout(&self) -> Layout {
                Layout::DualShock4
            }
            fn write_report(&mut self, report: &[u8]) -> Result<()> {
                self.0.push(report.to_vec());
                Ok(())
            }
        }
        let feed = |reports: Vec<Vec<u8>>| -> Result<(Result<()>, Vec<Vec<u8>>)> {
            let (read, write) = nix::unistd::pipe()?;
            let guard = std::thread::spawn(move || {
                let mut sink = Ds4(vec![]);
                let result =
                    run_report_guard(File::from(read), &mut sink, Duration::from_millis(30));
                (result, sink.0)
            });
            let mut pipe = File::from(write);
            for report in reports {
                pipe.write_all(&(report.len() as u16).to_be_bytes())?;
                pipe.write_all(&report)?;
                std::thread::sleep(Duration::from_millis(5));
            }
            drop(pipe);
            Ok(guard.join().unwrap())
        };
        let mut rumble = Layout::DualShock4.neutral_output();
        rumble[4] = 200;
        let neutral = Layout::DualShock4.neutral_output();
        let (result, written) = feed(vec![rumble.clone()])?;
        result?;
        assert_eq!(written, vec![rumble.clone(), neutral.clone()]);
        let (result, written) = feed(vec![rumble.clone(), output(0x03, 200)])?;
        assert!(result.is_err(), "a DualSense report reached a DualShock 4");
        assert_eq!(written, vec![rumble, neutral]);
        Ok(())
    }
    #[test]
    fn interleaved_identical_reports_are_written_once_each() -> Result<()> {
        let (trigger, rumble) = (output(0x0c, 1), output(0x03, 200));
        let written = run(vec![
            Ok(trigger.clone()),
            Ok(rumble.clone()),
            Ok(trigger.clone()),
            Ok(rumble.clone()),
        ])?;
        assert_eq!(written, vec![trigger, rumble, neutral_output_report()]);
        Ok(())
    }
    #[test]
    fn a_report_is_written_again_after_an_overlapping_one() -> Result<()> {
        let (both, right) = (output(0x0c, 1), output(0x04, 9));
        let written = run(vec![Ok(both.clone()), Ok(right.clone()), Ok(both.clone())])?;
        assert_eq!(
            written,
            vec![both.clone(), right, both, neutral_output_report()]
        );
        Ok(())
    }
    #[test]
    fn expiry_forgets_what_was_written() -> Result<()> {
        let trigger = output(0x0c, 1);
        let written = run(vec![
            Ok(trigger.clone()),
            Err(Duration::from_millis(80)),
            Ok(trigger.clone()),
        ])?;
        let neutral = neutral_output_report();
        assert_eq!(
            written,
            vec![trigger.clone(), neutral.clone(), trigger, neutral]
        );
        Ok(())
    }
    #[test]
    fn a_neutral_from_the_producer_forgets_what_was_written() -> Result<()> {
        let trigger = output(0x0c, 1);
        let neutral = neutral_output_report();
        let written = run(vec![
            Ok(trigger.clone()),
            Ok(neutral.clone()),
            Ok(trigger.clone()),
        ])?;
        assert_eq!(
            written,
            vec![trigger.clone(), neutral.clone(), trigger, neutral]
        );
        Ok(())
    }
    struct AudioRecorder {
        reports: Vec<Vec<u8>>,
        bluetooth: bool,
    }
    impl HidReportSink for AudioRecorder {
        fn supports_audio(&self) -> bool {
            self.bluetooth
        }
        fn write_report(&mut self, report: &[u8]) -> Result<()> {
            self.reports.push(report.to_vec());
            Ok(())
        }
    }
    fn frame(report: &[u8]) -> Vec<u8> {
        let mut bytes = (report.len() as u16).to_be_bytes().to_vec();
        bytes.extend_from_slice(report);
        bytes
    }
    fn fragments(
        bluetooth: bool,
        steps: Vec<Result<Vec<u8>, Duration>>,
    ) -> (Result<()>, Vec<Vec<u8>>) {
        let (read, write) = nix::unistd::pipe().unwrap();
        let guard = std::thread::spawn(move || {
            let mut sink = AudioRecorder {
                reports: vec![],
                bluetooth,
            };
            let result = run_report_guard(File::from(read), &mut sink, Duration::from_millis(100));
            (result, sink.reports)
        });
        let mut pipe = File::from(write);
        for step in steps {
            match step {
                Ok(bytes) => {
                    if pipe.write_all(&bytes).is_err() {
                        break;
                    }
                }
                Err(pause) => std::thread::sleep(pause),
            }
        }
        drop(pipe);
        guard.join().unwrap()
    }
    #[test]
    fn audio_keeps_interleaved_order_without_dedup_or_renewing_state() {
        let state = output(0x0c, 9);
        let audio = crate::dualsense_bt::audio_report(0, 0, &[1; 64], None).unwrap();
        let (result, reports) = fragments(
            true,
            vec![
                Ok(frame(&state)),
                Err(Duration::from_millis(60)),
                Ok(frame(&audio)),
                Ok(frame(&audio)),
                Err(Duration::from_millis(60)),
                Ok(frame(&audio)),
            ],
        );
        result.unwrap();
        assert_eq!(
            reports,
            vec![
                state,
                audio.clone(),
                audio.clone(),
                neutral_output_report(),
                audio,
                neutral_output_report()
            ]
        );
    }
    #[test]
    fn state_expiry_during_timely_partial_speaker_audio_does_not_end_guard() {
        let state = output(0x0c, 9);
        let audio = crate::dualsense_bt::audio_report(0, 0, &[1; 64], Some(&[1; 200])).unwrap();
        let bytes = frame(&audio);
        let (result, reports) = fragments(
            true,
            vec![
                Ok(frame(&state)),
                Err(Duration::from_millis(60)),
                Ok(bytes[..256].to_vec()),
                Err(Duration::from_millis(60)),
                Ok(bytes[256..].to_vec()),
            ],
        );
        result.unwrap();
        assert_eq!(
            reports,
            vec![
                state,
                neutral_output_report(),
                audio,
                neutral_output_report()
            ]
        );
    }
    #[test]
    fn guard_refuses_cable_audio_forged_ids_and_bad_crc() {
        let audio = crate::dualsense_bt::audio_report(0, 0, &[1; 64], None).unwrap();
        let mut forged = audio.clone();
        forged[0] = 2;
        let mut bad_crc = audio.clone();
        bad_crc[10] ^= 1;
        for (bluetooth, report) in [(false, audio), (true, forged), (true, bad_crc)] {
            let (result, reports) = fragments(bluetooth, vec![Ok(frame(&report))]);
            assert!(result.is_err());
            assert_eq!(reports, vec![neutral_output_report()]);
        }
    }
    #[test]
    fn unfinished_audio_expires_on_its_own_deadline() {
        let audio = crate::dualsense_bt::audio_report(0, 0, &[1; 64], None).unwrap();
        let (result, reports) = fragments(
            true,
            vec![
                Ok(frame(&audio)[..20].to_vec()),
                Err(Duration::from_millis(150)),
            ],
        );
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("partial HID report exceeded deadline")
        );
        assert_eq!(reports, vec![neutral_output_report()]);
    }
}
