//! Sample thread CPU time outside the receiver's media loop.
use crate::bridge::{Client, event};
use std::{collections::HashMap, fs, path::Path, sync::Arc, time::Duration};

struct ThreadStat {
    name: String,
    ticks: u64,
    start: u64,
}

// Process time includes all receiver threads, including MediaCodec callbacks.
pub(crate) fn process_time() -> Option<Duration> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: time points to a writable timespec owned by this call.
    (unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut time) } == 0)
        .then(|| Duration::new(time.tv_sec as u64, time.tv_nsec as u32))
}

type Snapshot = HashMap<u32, ThreadStat>;

fn parse_stat(stat: &str) -> Option<(u32, ThreadStat)> {
    let (id, rest) = stat.split_once(" (")?;
    // The kernel's comm field can itself contain spaces and closing parentheses.
    let (name, rest) = rest.rsplit_once(") ")?;
    let mut fields = rest.split_ascii_whitespace().skip(11);
    let user = fields.next()?.parse::<u64>().ok()?;
    let system = fields.next()?.parse::<u64>().ok()?;
    let start = fields.nth(6)?.parse().ok()?;
    let name = name.replace(
        |c: char| c.is_whitespace() || c.is_control() || matches!(c, ',' | ':'),
        "_",
    );
    Some((
        id.parse().ok()?,
        ThreadStat {
            name,
            ticks: user.saturating_add(system),
            start,
        },
    ))
}

fn snapshot(path: &Path) -> Option<Snapshot> {
    Some(
        fs::read_dir(path)
            .ok()?
            .filter_map(|entry| {
                let stat = fs::read(entry.ok()?.path().join("stat")).ok()?;
                parse_stat(&String::from_utf8_lossy(&stat))
            })
            .collect(),
    )
}

fn cpu_line(previous: &Snapshot, current: &Snapshot, ticks_per_sec: u64) -> String {
    let mut names = HashMap::new();
    for (id, stat) in current {
        if let Some(before) = previous.get(id).filter(|before| before.start == stat.start) {
            let delta = stat.ticks.saturating_sub(before.ticks);
            *names.entry(stat.name.as_str()).or_insert(0u64) += delta;
        }
    }
    let mut names: Vec<_> = names.into_iter().filter(|&(_, ticks)| ticks != 0).collect();
    names.sort_unstable_by_key(|&(name, ticks)| (std::cmp::Reverse(ticks), name));
    let entries: Vec<_> = names
        .into_iter()
        .take(6)
        .map(|(name, ticks)| format!("{name}:{}", ticks.saturating_mul(1000) / ticks_per_sec))
        .collect();
    format!("cpu threads={}", entries.join(","))
}

pub(crate) async fn report(client: Arc<Client>) {
    // SAFETY: sysconf takes a constant name and has no pointer arguments.
    let ticks_per_sec = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if ticks_per_sec <= 0 {
        return;
    }
    let mut ticker = tokio::time::interval(Duration::from_secs(10));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut previous = None;
    loop {
        ticker.tick().await;
        let current = tokio::task::spawn_blocking(|| snapshot(Path::new("/proc/self/task")))
            .await
            .ok()
            .flatten();
        if let (Some(previous), Some(current)) = (&previous, &current) {
            event(
                &client,
                6,
                cpu_line(previous, current, ticks_per_sec as u64).as_bytes(),
            );
        }
        previous = current;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_stat_uses_user_and_system_ticks_after_the_full_name() {
        let stat = "42 (decode) worker) S 0 0 0 0 0 0 0 0 0 0 27 13 0 0 0 0 0 0 161 0 0";
        let (id, stat) = parse_stat(stat).unwrap();
        assert_eq!(
            (id, stat.name.as_str(), stat.ticks, stat.start),
            (42, "decode)_worker", 40, 161)
        );
    }

    #[test]
    fn reports_six_busiest_names_and_ignores_recycled_thread_ids() {
        let make = |ticks, start, name: &str| ThreadStat {
            name: name.into(),
            ticks,
            start,
        };
        let mut previous = Snapshot::new();
        let mut current = Snapshot::new();
        for id in 1..=8 {
            let name = if id >= 7 {
                "video".to_owned()
            } else {
                format!("thread{id}")
            };
            previous.insert(id, make(100, 1, &name));
            current.insert(id, make(100 + u64::from(id), 1, &name));
        }
        previous.insert(9, make(10, 1, "retired"));
        current.insert(9, make(1000, 2, "recycled"));
        assert_eq!(
            cpu_line(&previous, &current, 100),
            "cpu threads=video:150,thread6:60,thread5:50,thread4:40,thread3:30,thread2:20"
        );
    }
}
