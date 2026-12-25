//! Linux zoneinfo offsets for save timestamps. Use the transition in force at
//! the backup, including historical changes, rather than today's offset.
use serde_json::Value;
use std::sync::LazyLock;
static ZONE: LazyLock<Vec<u8>> =
    LazyLock::new(|| std::fs::read("/etc/localtime").unwrap_or_default());

fn number(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
}
fn offset(bytes: &[u8], seconds: i64) -> Option<i64> {
    if !bytes.starts_with(b"TZif") {
        return None;
    }
    let (b, size) = if *bytes.get(4)? == 0 {
        (bytes, 4)
    } else {
        let next = 44
            + number(bytes, 20)?
            + number(bytes, 24)?
            + 8 * number(bytes, 28)?
            + 5 * number(bytes, 32)?
            + 6 * number(bytes, 36)?
            + number(bytes, 40)?;
        (bytes.get(next..)?, 8)
    };
    let count = number(b, 32)?;
    let times = b.get(44..44 + count * size)?;
    let indexes = b.get(44 + count * size..44 + count * (size + 1))?;
    let mut kind = 0;
    for (raw, &index) in times.chunks_exact(size).zip(indexes) {
        let start = if size == 4 {
            i32::from_be_bytes(raw.try_into().ok()?) as i64
        } else {
            i64::from_be_bytes(raw.try_into().ok()?)
        };
        if start > seconds {
            break;
        }
        kind = index as usize
    }
    if kind >= number(b, 36)? {
        return None;
    }
    Some(number(b, 44 + count * (size + 1) + kind * 6)? as i32 as i64)
}
pub(crate) fn backup_date(b: &Value) -> String {
    let secs = b["created"].as_i64().unwrap_or_default();
    let Some(shift) = offset(&ZONE, secs) else {
        return super::game_panel::source::backup_date(b);
    };
    super::game_panel::source::backup_date(
        &serde_json::json!({"created":secs.saturating_add(shift)}),
    )
    .trim_end_matches(" UTC")
    .into()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timestamps_use_the_transition_at_the_save() {
        let mut tz = vec![0; 44];
        tz[..4].copy_from_slice(b"TZif");
        tz[35] = 1;
        tz[39] = 2;
        tz.extend(100_i32.to_be_bytes());
        tz.push(1);
        for value in [-3600_i32, 7200] {
            tz.extend(value.to_be_bytes());
            tz.extend([0, 0]);
        }
        assert_eq!(offset(&tz, 99), Some(-3600));
        assert_eq!(offset(&tz, 100), Some(7200));
        assert_eq!(offset(&tz[..48], 101), None)
    }
}
