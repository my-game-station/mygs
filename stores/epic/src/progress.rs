use mygs_downloads::Progress;
use tokio::sync::{mpsc, watch};

#[derive(Debug, PartialEq)]
pub(crate) enum Reading {
    InstallSize(u64),
    Fraction(f64, Option<u64>),
    DownloadRate(u64),
    Other,
}

pub(crate) fn parse_progress(line: &[u8]) -> Option<Reading> {
    let text = std::str::from_utf8(line).ok()?;
    let text = text
        .strip_prefix("[DLManager] INFO: ")
        .or_else(|| text.strip_prefix("[cli] INFO: "))
        .unwrap_or(text);

    if let Some(size) = text.strip_prefix("Install size: ") {
        return Some(Reading::InstallSize(bytes(size.strip_suffix(" MiB")?)?));
    }
    if let Some(progress) = text
        .strip_prefix("= Progress: ")
        .or_else(|| text.strip_prefix("Progress: "))
    {
        let (percent, rest) = progress.split_once('%')?;
        let eta = if rest.is_empty() {
            None
        } else {
            let (count, rest) = rest.strip_prefix(" (")?.split_once(')')?;
            counts(count)?;
            if rest.is_empty() {
                None
            } else {
                let (elapsed, eta) = rest.strip_prefix(", Running for ")?.split_once(", ETA: ")?;
                seconds(elapsed)?;
                Some(seconds(eta)?)
            }
        };
        return Some(Reading::Fraction(fraction(percent)?, eta));
    }
    if let Some(progress) = text.strip_prefix("Verification progress: ") {
        let (count, progress) = progress.split_once(" (")?;
        counts(count)?;
        let (percent, rate) = progress.split_once("%) [")?;
        decimal(rate.strip_suffix(" MiB/s]")?)?;
        return Some(Reading::Fraction(fraction(percent)?, None));
    }
    let text = text.strip_prefix(' ').unwrap_or(text);
    if let Some(rates) = text.strip_prefix("+ Download").and_then(metric) {
        let (raw, decompressed) = rates.split_once(" MiB/s (raw) / ")?;
        decimal(decompressed.strip_suffix(" MiB/s (decompressed)")?)?;
        return Some(Reading::DownloadRate(bytes(raw)?));
    }

    // Other progress lines are recognised only so that they stay out of the log.
    let known = if let Some(size) = text.strip_prefix("Download size: ") {
        let (size, savings) = size.split_once(" MiB (Compression savings: ")?;
        decimal(size).and(decimal(savings.strip_suffix("%)")?))
    } else if let Some(sizes) = text.strip_prefix("- Downloaded: ") {
        let (downloaded, written) = sizes.split_once(" MiB, Written: ")?;
        decimal(downloaded).and(decimal(written.strip_suffix(" MiB")?))
    } else {
        let rates = text.strip_prefix("+ Disk").and_then(metric)?;
        let (write, read) = rates.split_once(" MiB/s (write) / ")?;
        decimal(write).and(decimal(read.strip_suffix(" MiB/s (read)")?))
    };
    known.map(|_| Reading::Other)
}

fn metric(text: &str) -> Option<&str> {
    text.strip_prefix("\t- ")
        .or_else(|| text.strip_prefix(" - "))
}

fn decimal(value: &str) -> Option<f64> {
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b'.')
    {
        return None;
    }
    value.parse::<f64>().ok().filter(|value| value.is_finite())
}

fn bytes(mib: &str) -> Option<u64> {
    let bytes = (decimal(mib)? * 1_048_576.0).round();
    (bytes < u64::MAX as f64).then_some(bytes as u64)
}

fn fraction(percent: &str) -> Option<f64> {
    let percent = decimal(percent)?;
    (percent <= 100.0).then_some(percent / 100.0)
}

fn integer(value: &str) -> Option<u64> {
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn counts(text: &str) -> Option<()> {
    let (done, total) = text.split_once('/')?;
    integer(done)?;
    integer(total)?;
    Some(())
}

fn seconds(time: &str) -> Option<u64> {
    let (hours, rest) = time.split_once(':')?;
    let (minutes, seconds) = rest.split_once(':')?;
    let hours = integer(hours)?;
    let minutes = integer(minutes)?;
    let seconds = integer(seconds)?;
    if minutes >= 60 || seconds >= 60 {
        return None;
    }
    hours.checked_mul(3600)?.checked_add(minutes * 60 + seconds)
}

pub(crate) async fn forward(
    progress: watch::Sender<Progress>,
    mut readings: mpsc::Receiver<Reading>,
) -> watch::Sender<Progress> {
    // Legendary reports the fraction of the work remaining when this run began.
    let base = progress.borrow().done.unwrap_or(0);
    while let Some(reading) = readings.recv().await {
        progress.send_modify(|current| match reading {
            Reading::InstallSize(total) => {
                // A new install size starts a fresh Legendary download pass.
                let done = current.done.unwrap_or(base);
                current.total = Some(total.max(done));
                current.done = Some(done);
                current.fraction = None;
                current.bytes_per_second = None;
                current.eta_seconds = None;
            }
            Reading::Fraction(fraction, eta) => {
                let mut overall = fraction;
                if let Some(total) = current.total {
                    let total = total.max(base);
                    let remaining = total - base;
                    let added = if fraction == 1.0 {
                        remaining
                    } else {
                        ((fraction * remaining as f64).round() as u64).min(remaining)
                    };
                    let done = current.done.unwrap_or(base).max(base + added);
                    current.done = Some(done);
                    if base > 0 && total > 0 {
                        overall = (base as f64 + fraction * remaining as f64) / total as f64;
                    }
                    if done > base + added && total > 0 {
                        overall = overall.max(done as f64 / total as f64);
                    }
                }
                current.fraction = Some(current.fraction.map_or(overall, |f| f.max(overall)));
                current.eta_seconds = eta;
                current.step = None;
            }
            Reading::DownloadRate(rate) => current.bytes_per_second = Some(rate),
            Reading::Other => {}
        });
    }
    progress
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_legendary_progress_lines_only() {
        for (line, expected) in [
            (
                "[cli] INFO: Install size: 7565.46 MiB",
                Reading::InstallSize(7_932_959_785),
            ),
            (
                "[cli] INFO: Download size: 6457.70 MiB (Compression savings: 14.5%)",
                Reading::Other,
            ),
            (
                "[DLManager] INFO: = Progress: 12.34% (1234/10000), Running for 00:00:10, ETA: 00:01:00",
                Reading::Fraction(12.34 / 100.0, Some(60)),
            ),
            (
                "[DLManager] INFO:  - Downloaded: 2057.57 MiB, Written: 2525.39 MiB",
                Reading::Other,
            ),
            (
                "[DLManager] INFO:  + Download\t- 110.24 MiB/s (raw) / 130.95 MiB/s (decompressed)",
                Reading::DownloadRate(115_595_018),
            ),
            (
                "[DLManager] INFO:  + Disk\t- 157.94 MiB/s (write) / 0.00 MiB/s (read)",
                Reading::Other,
            ),
            (
                "[DLManager] INFO: Progress: 12.50% (5/40)",
                Reading::Fraction(0.125, None),
            ),
            (
                "Verification progress: 1/2 (50.0%) [1 MiB/s]",
                Reading::Fraction(0.5, None),
            ),
        ] {
            assert_eq!(parse_progress(line.as_bytes()), Some(expected), "{line}");
        }

        for line in [
            "[cli] INFO: Reported Install size: 5 MiB",
            "[cli] INFO: Install size: 5 MiB remaining",
            "[cli] INFO: Install size: -5 MiB",
            "[cli] INFO: Install size: unknown MiB",
            "[DLManager] INFO: = Progress: -12.34% (1234/10000), Running for 00:00:10, ETA: 00:01:00",
            "Progress: 101%",
            "Progress: NaN%",
            "Progress: 50% complete",
            "[DLManager] INFO:  + Download\t- -1 MiB/s (raw) / 1 MiB/s (decompressed)",
            "[DLManager] INFO:  + Download\t- fast MiB/s (raw) / 1 MiB/s (decompressed)",
            "[DLManager] INFO:  - Downloaded: 2 MiB, Written: unknown MiB",
            "[DLManager] INFO:  + Disk\t- 1 MiB/s (write) / -2 MiB/s (read)",
            "Unrelated progress report: 75%",
        ] {
            assert_eq!(parse_progress(line.as_bytes()), None, "{line}");
        }
    }

    #[tokio::test]
    async fn bytes_done_stays_monotonic_across_install_sizes() {
        let (tx, rx) = mpsc::channel(16);
        let (progress, mut report) = watch::channel(Progress::default());
        let forward = tokio::spawn(super::forward(progress, rx));
        for (reading, expected) in [
            (Reading::Fraction(0.8, None), (None, None, Some(0.8))),
            (Reading::InstallSize(100), (Some(100), Some(0), None)),
            (
                Reading::Fraction(0.6, None),
                (Some(100), Some(60), Some(0.6)),
            ),
            (
                Reading::Fraction(0.2, None),
                (Some(100), Some(60), Some(0.6)),
            ),
            (Reading::InstallSize(50), (Some(60), Some(60), None)),
            (
                Reading::Fraction(0.2, None),
                (Some(60), Some(60), Some(1.0)),
            ),
        ] {
            tx.send(reading).await.unwrap();
            report.changed().await.unwrap();
            let report = report.borrow_and_update();
            assert_eq!((report.total, report.done, report.fraction), expected);
        }
        drop(tx);
        forward.await.unwrap();
    }

    #[tokio::test]
    async fn resumed_progress_counts_only_the_remaining_bytes() {
        let total = 100 * 1_048_576;
        let (tx, rx) = mpsc::channel(16);
        let (progress, mut report) = watch::channel(Progress {
            total: Some(total),
            done: Some(total * 40 / 100),
            fraction: Some(0.4),
            ..Progress::default()
        });
        let forward = tokio::spawn(super::forward(progress, rx));
        for (line, percent, fraction) in [
            ("[cli] INFO: Install size: 100 MiB", 40, None),
            ("Progress: 0%", 40, Some(0.4)),
            ("Progress: 50%", 70, Some(0.7)),
            ("Progress: 25%", 70, Some(0.7)),
            ("Progress: 100%", 100, Some(1.0)),
        ] {
            tx.send(parse_progress(line.as_bytes()).unwrap())
                .await
                .unwrap();
            report.changed().await.unwrap();
            let report = report.borrow_and_update();
            assert_eq!(report.total, Some(total));
            assert_eq!(report.done, Some(total * percent / 100));
            assert_eq!(report.fraction, fraction);
        }
        drop(tx);
        forward.await.unwrap();
    }
}
