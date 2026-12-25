use myinput::rawhid::UsbInputQueue;
use std::{io::Write, os::unix::net::UnixStream};
fn report(id: u8) -> [u8; 64] {
    let mut report = [0; 64];
    report[0] = 1;
    report[7] = id;
    report
}
#[test]
fn burst_drains_to_latest_without_replaying_cached_reports() {
    let (reader, mut writer) = UnixStream::pair().unwrap();
    reader.set_nonblocking(true).unwrap();
    let mut queue = UsbInputQueue::new(reader);
    for id in 0..128 {
        writer.write_all(&report(id)).unwrap();
    }
    assert_eq!(queue.latest().unwrap().unwrap()[7], 127);
    assert!(queue.latest().unwrap().is_none());
}
#[test]
fn fresh_attachment_discards_prelaunch_reports_then_waits_for_new_input() {
    let (reader, mut writer) = UnixStream::pair().unwrap();
    reader.set_nonblocking(true).unwrap();
    let mut queue = UsbInputQueue::new(reader);
    writer.write_all(&report(10)).unwrap();
    writer.write_all(&report(11)).unwrap();
    queue.discard_pending().unwrap();
    assert!(queue.latest().unwrap().is_none());
    writer.write_all(&report(90)).unwrap();
    assert_eq!(queue.latest().unwrap().unwrap()[7], 90);
    assert!(queue.latest().unwrap().is_none());
}
#[test]
fn oversized_backlog_is_discarded_until_empty_not_forwarded_in_old_batches() {
    let (reader, mut writer) = UnixStream::pair().unwrap();
    reader.set_nonblocking(true).unwrap();
    let mut queue = UsbInputQueue::new(reader);
    let burst = (0..300)
        .flat_map(|id| report((id % 256) as u8))
        .collect::<Vec<_>>();
    writer.write_all(&burst).unwrap();
    assert!(queue.latest().unwrap().is_none());
    assert!(queue.latest().unwrap().is_none());
    writer.write_all(&report(99)).unwrap();
    assert_eq!(queue.latest().unwrap().unwrap()[7], 99);
}
