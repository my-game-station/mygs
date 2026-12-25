//! Process-local controller timings. The wire carries no clock readings.
use myinput::MAX_CONTROLLER_SLOTS;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(10);
// Covers ten seconds at the 1 ms input tick, with room for bursts. Keep the
// newest samples if a peer sends faster than this bounded window can hold.
const CAPACITY: usize = 16_384;
const LOG_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
pub struct PadRead {
    pub at: Instant,
    pub generation: u64,
}

pub type PadReads = [Option<PadRead>; MAX_CONTROLLER_SLOTS];

pub fn forwarded_pad_reads(reads: &PadReads, gameplay_pads: bool, selftest: bool) -> &PadReads {
    if gameplay_pads && !selftest {
        reads
    } else {
        &[None; MAX_CONTROLLER_SLOTS]
    }
}

#[derive(Default)]
struct Window {
    samples: VecDeque<(Instant, u64)>,
    generation: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
struct Summary {
    p50: u64,
    p95: u64,
    max: u64,
}

impl Window {
    fn expire(&mut self, now: Instant) {
        while self
            .samples
            .front()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) >= WINDOW)
        {
            self.samples.pop_front();
        }
    }

    fn record(&mut self, start: Instant, end: Instant) {
        if self.samples.capacity() == 0 {
            self.samples = VecDeque::with_capacity(CAPACITY);
        }
        self.expire(end);
        if self.samples.len() == CAPACITY {
            self.samples.pop_front();
        }
        let ns = end.saturating_duration_since(start).as_nanos();
        self.samples
            .push_back((end, ns.min(u64::MAX as u128) as u64));
    }

    fn summary(&mut self, now: Instant, scratch: &mut Vec<u64>) -> Option<Summary> {
        self.expire(now);
        let len = self.samples.len();
        if len == 0 {
            return None;
        }
        scratch.clear();
        scratch.extend(self.samples.iter().map(|(_, ns)| *ns));
        let p95_index = (len * 95).div_ceil(100) - 1;
        let (lower, p95, upper) = scratch.select_nth_unstable(p95_index);
        let p95 = *p95;
        let max = upper.iter().copied().max().unwrap_or(p95);
        let p50_index = len.div_ceil(2) - 1;
        let p50 = if p50_index == lower.len() {
            p95
        } else {
            *lower.select_nth_unstable(p50_index).1
        };
        Some(Summary { p50, p95, max })
    }
}

#[derive(Default)]
pub struct InputLatency {
    windows: Box<[Window; MAX_CONTROLLER_SLOTS]>,
    scratch: Vec<u64>,
    next_log: Option<Instant>,
}

impl InputLatency {
    pub fn record(&mut self, slot: u8, generation: u64, start: Instant, end: Instant) {
        let window = &mut self.windows[usize::from(slot)];
        if window.generation != Some(generation) {
            window.samples.clear();
            window.generation = Some(generation);
        }
        window.record(start, end);
        self.next_log.get_or_insert_with(|| end + LOG_INTERVAL);
    }

    pub fn clear(&mut self, slot: u8) {
        let window = &mut self.windows[usize::from(slot)];
        window.samples.clear();
        window.generation = None;
    }

    /// Only a successful whole input send counts, even when it used several datagrams.
    pub fn send<T, E>(
        &mut self,
        reads: &PadReads,
        send: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        let sent = send()?;
        let end = Instant::now();
        for (slot, read) in reads.iter().enumerate() {
            if let Some(read) = read {
                self.record(slot as u8, read.generation, read.at, end);
            }
        }
        Ok(sent)
    }

    /// Raw reports without an assigned pad still go out, but have no row to attribute them to.
    pub fn send_raw<T, E>(
        &mut self,
        slot: Option<(u8, u64)>,
        read_at: Instant,
        send: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        let sent = send()?;
        if let Some((slot, generation)) = slot {
            self.record(slot, generation, read_at, Instant::now());
        }
        Ok(sent)
    }

    fn lines(&mut self, now: Instant, label: &str, offset: u8, line: impl FnMut(String)) {
        self.named_lines(now, offset, |_| (label.to_owned(), String::new()), line);
    }
    /// `name(slot)`: its row's label and what follows its number (a pad family).
    fn named_lines(
        &mut self,
        now: Instant,
        offset: u8,
        name: impl Fn(u8) -> (String, String),
        mut line: impl FnMut(String),
    ) {
        for (slot, window) in self.windows.iter_mut().enumerate() {
            let Some(Summary { p50, p95, max }) = window.summary(now, &mut self.scratch) else {
                continue;
            };
            let number = slot + usize::from(offset) + 1;
            let (label, suffix) = name(slot as u8);
            let ms = |ns| ns as f64 / 1_000_000.0;
            line(format!(
                "Input {label} {number}{suffix}  p50 {:.2}  p95 {:.2}  max {:.2} ms",
                ms(p50),
                ms(p95),
                ms(max),
            ));
        }
    }

    pub fn append_overlay(&mut self, now: Instant, text: &mut String) {
        self.lines(now, "pad", 0, |line| {
            text.push('\n');
            text.push_str(&line);
        });
    }

    /// A log line is due: lets a caller skip building names on the ticks that log nothing.
    pub fn due(&self, now: Instant) -> bool {
        self.next_log.is_some_and(|due| now >= due)
    }

    /// `log_if_due`, each row named by `name(slot)` (`named_lines`).
    pub fn log_named_if_due(
        &mut self,
        now: Instant,
        component: &str,
        offset: u8,
        name: impl Fn(u8) -> (String, String),
    ) {
        if self.due(now) {
            self.next_log = Some(now + LOG_INTERVAL);
            self.named_lines(now, offset, name, |line| {
                mygs_library::log::line(component, &line)
            });
        }
    }
    pub fn log_if_due(&mut self, now: Instant, component: &str, label: &str, offset: u8) {
        if self.due(now) {
            self.next_log = Some(now + LOG_INTERVAL);
            self.lines(now, label, offset, |line| {
                mygs_library::log::line(component, &line)
            });
        }
    }

    #[cfg(test)]
    pub(crate) fn sample_count(&self, slot: u8) -> usize {
        self.windows[usize::from(slot)].samples.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_rows_carry_their_label_and_family() {
        let mut latency = InputLatency::default();
        let start = Instant::now();
        latency.record(0, 1, start, start + Duration::from_micros(200));
        latency.record(1, 1, start, start + Duration::from_micros(300));
        let mut rows = vec![];
        let name = |slot: u8| match slot {
            0 => ("local takeover seat".to_owned(), " dualsense".to_owned()),
            _ => ("seat".to_owned(), String::new()),
        };
        latency.named_lines(start, 0, name, |row| rows.push(row));
        assert!(
            rows[0].starts_with("Input local takeover seat 1 dualsense  p50 0.20"),
            "{rows:?}"
        );
        assert!(rows[1].starts_with("Input seat 2  p50 0.30"), "{rows:?}");
    }

    #[test]
    fn a_line_is_due_a_minute_after_the_first_sample() {
        let mut latency = InputLatency::default();
        let start = Instant::now();
        assert!(!latency.due(start + LOG_INTERVAL), "nothing recorded");
        latency.record(0, 1, start, start);
        assert!(!latency.due(start + LOG_INTERVAL - Duration::from_millis(1)));
        assert!(latency.due(start + LOG_INTERVAL));
        latency.log_if_due(start + LOG_INTERVAL, "host", "seat", 0);
        assert!(
            !latency.due(start + LOG_INTERVAL),
            "logged: due again a minute later"
        );
    }

    #[test]
    fn input_latency_window_percentiles_expiry_and_capacity() {
        let mut window = Window::default();
        let mut scratch = Vec::new();
        let start = Instant::now();
        for ms in 1..=20 {
            let end = start + Duration::from_millis(ms);
            window.record(start, end);
        }
        assert_eq!(
            window.summary(start + Duration::from_secs(10), &mut scratch),
            Some(Summary {
                p50: 10_000_000,
                p95: 19_000_000,
                max: 20_000_000
            })
        );
        let last_expires = start + WINDOW + Duration::from_millis(20);
        assert_eq!(
            window.summary(last_expires - Duration::from_nanos(1), &mut scratch),
            Some(Summary {
                p50: 20_000_000,
                p95: 20_000_000,
                max: 20_000_000
            })
        );
        assert_eq!(window.summary(last_expires, &mut scratch), None);

        for us in 1..=(CAPACITY as u64 + 1) {
            window.record(start, start + Duration::from_micros(us));
        }
        assert_eq!(window.samples.len(), CAPACITY);
        assert_eq!(window.samples.front().unwrap().1, 2_000);
    }
}
