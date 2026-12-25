use gst::prelude::*;
fn read(clock: libc::clockid_t) -> u64 {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    assert_eq!(unsafe { libc::clock_gettime(clock, &mut t) }, 0);
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}
fn main() {
    gst::init().unwrap();
    let clock = gst::SystemClock::obtain();
    for _ in 0..3 {
        let mono = read(libc::CLOCK_MONOTONIC);
        let gst = clock.time().nseconds();
        let raw = read(libc::CLOCK_MONOTONIC_RAW);
        println!(
            "{}",
            serde_json::json!({"monotonic_ns":mono,"gst_system_ns":gst,"raw_ns":raw,"gst_minus_monotonic_ns":gst as i128-mono as i128,"gst_minus_raw_ns":gst as i128-raw as i128,"clock_type":format!("{:?}",clock.property::<gst::ClockType>("clock-type"))})
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
