//! The game page's play record (`playRecord.ts`, `state/playRecord.ts`): read
//! from the game's own host through `feature` `/mygs/v1/play`, status and rating changed there.
use crate::i18n::{Language, t, t_with, tr, tr_with};
use serde_json::{Value, json};

/// The status values in the order they are shown, with their names.
pub fn statuses() -> [(&'static str, &'static str); 5] {
    [
        ("backlog", tr("Backlog")),
        ("playing", tr("Playing")),
        ("beaten", tr("Beaten")),
        ("completed", tr("Completed")),
        ("dropped", tr("Dropped")),
    ]
}

/// One screenshot of the record.
#[derive(Clone, Debug, PartialEq)]
pub struct Shot {
    pub id: String,
    pub at: f64,
    pub width: f64,
    pub height: f64,
}

/// Play time as words: "Not played", "Under a minute", "45 min", "3 h", "12 h 5 min".
pub fn play_time(secs: f64) -> String {
    if secs.is_nan() || secs <= 0.0 {
        return tr("Not played").into();
    }
    if secs < 60.0 {
        return tr("Under a minute").into();
    }
    let minutes = (secs / 60.0) as u64;
    let (hours, rest) = (minutes / 60, minutes % 60);
    match (hours, rest) {
        (0, m) => tr_with("{m} min", &[("m", &m)]),
        (h, 0) => tr_with("{h} h", &[("h", &h)]),
        (h, m) => tr_with("{h} h {m} min", &[("h", &h), ("m", &m)]),
    }
}

/// The status's name, or "None".
pub fn status_name(status: Option<&str>) -> &'static str {
    statuses()
        .iter()
        .find(|(value, _)| Some(*value) == status)
        .map_or(tr("None"), |(_, name)| *name)
}

/// "None" or "N of 5".
pub fn rating_name(rating: Option<u64>) -> String {
    rating.map_or_else(|| tr("None").into(), |r| tr_with("{n} of 5", &[("n", &r)]))
}

/// The next status a press or a step gives, wrapping; no status steps to the first.
pub fn next_status(current: Option<&str>, by: i32) -> &'static str {
    let count = statuses().len() as i32;
    let at = statuses()
        .iter()
        .position(|(value, _)| Some(*value) == current);
    let next = match at {
        Some(at) => (at as i32 + by).rem_euclid(count),
        None if by < 0 => count - 1,
        None => 0,
    };
    statuses()[next as usize].0
}

/// The next rating, wrapping through None.
pub fn next_rating(current: Option<u64>, by: i32) -> Option<u64> {
    // The options are None, 1 to 5.
    let at = current.map_or(0, |r| r.clamp(1, 5) as i32);
    let next = (at + by).rem_euclid(6);
    (next > 0).then_some(next as u64)
}

/// A host reply is a record when it has a play time.
pub fn is_record(reply: &Value) -> bool {
    reply["total_secs"].is_number()
}

/// The newest screenshots first, at most `count`.
pub fn newest_shots(record: &Value, count: usize) -> Vec<Shot> {
    let mut shots: Vec<Shot> = record["screenshots"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|shot| {
            Some(Shot {
                id: shot["id"].as_str()?.to_owned(),
                at: shot["at"].as_f64().unwrap_or_default(),
                width: shot["width"].as_f64().unwrap_or_default(),
                height: shot["height"].as_f64().unwrap_or_default(),
            })
        })
        .collect();
    shots.sort_by(|a, b| b.at.total_cmp(&a.at));
    shots.truncate(count);
    shots
}

/// `feature` on the game's host at `/mygs/v1/play<path>`.
pub fn ask(host_id: &str, path: &str, method: &str, body: Option<Value>) -> Value {
    let mut payload =
        json!({"hostId": host_id, "method": method, "path": format!("/mygs/v1/play{path}")});
    if let Some(body) = body {
        payload["body"] = body;
    }
    payload
}

/// The library entry's summary of a record (`play_secs`, `play_rating`, `play_status`).
pub fn summary(record: &Value) -> [(&'static str, Value); 3] {
    let secs = match record["total_secs"].as_f64() {
        Some(secs) if secs > 0.0 => record["total_secs"].clone(),
        _ => Value::Null,
    };
    [
        ("play_secs", secs),
        ("play_rating", record["rating"].clone()),
        ("play_status", record["status"].clone()),
    ]
}

/// A month's short name, 1 to 12.
pub(super) fn month(language: Language, month: usize) -> String {
    let names = t(language, "time.months");
    names.split(',').nth(month - 1).unwrap_or_default().into()
}

/// Year, month (1 to 12) and day of a day count since 1970-01-01 (civil from days).
pub(super) fn civil(days: i64) -> (i64, usize, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month as usize, day)
}

/// `ago`: "Just now", "5 min ago", "3 h ago", "Yesterday", then "3 Nov" (with the year when
/// it is not this one). Seconds since the epoch.
// shortcut: days are counted in UTC, not the desktop's time zone; use the local offset when a date crate is added.
pub fn ago(language: Language, at: f64, now: f64) -> String {
    let elapsed = (now - at).max(0.0);
    let today = (now / 86_400.0).floor() as i64;
    let day = (at / 86_400.0).floor() as i64;
    if elapsed < 60.0 {
        t(language, "time.now")
    } else if elapsed < 3600.0 {
        let n = ((elapsed / 60.0) as u64).to_string();
        t_with(language, "time.minutes", &[("n", &n)])
    } else if elapsed < 86_400.0 {
        let n = ((elapsed / 3600.0) as u64).to_string();
        t_with(language, "time.hours", &[("n", &n)])
    } else if day >= today - 1 {
        t(language, "time.yesterday")
    } else {
        short_date(language, at, now)
    }
}

/// `shortDate`: "3 Nov", with the year when it is not this one. Seconds since the epoch.
pub fn short_date(language: Language, at: f64, now: f64) -> String {
    let (year, number, date) = civil((at / 86_400.0).floor() as i64);
    let month = month(language, number);
    if year == civil((now / 86_400.0).floor() as i64).0 {
        format!("{date} {month}")
    } else {
        format!("{date} {month} {year}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn play_time_reads_as_hours_and_minutes() {
        assert_eq!(play_time(0.0), "Not played");
        assert_eq!(play_time(30.0), "Under a minute");
        assert_eq!(play_time(45.0 * 60.0 + 10.0), "45 min");
        assert_eq!(play_time(3.0 * 3600.0), "3 h");
        assert_eq!(play_time(12.0 * 3600.0 + 300.0), "12 h 5 min");
        assert_eq!(status_name(Some("beaten")), "Beaten");
        assert_eq!(status_name(None), "None");
        assert_eq!(rating_name(Some(4)), "4 of 5");
        assert_eq!(rating_name(None), "None");
    }

    #[test]
    fn status_and_rating_step_and_wrap() {
        assert_eq!(next_status(None, 1), "backlog");
        assert_eq!(next_status(Some("backlog"), 1), "playing");
        assert_eq!(next_status(Some("dropped"), 1), "backlog");
        assert_eq!(next_status(Some("backlog"), -1), "dropped");
        assert_eq!(next_rating(None, 1), Some(1));
        assert_eq!(next_rating(Some(5), 1), None);
        assert_eq!(next_rating(None, -1), Some(5));
    }

    #[test]
    fn the_record_is_asked_of_the_games_own_host_and_its_pictures_newest_first() {
        assert_eq!(
            ask("den", "/abc", "GET", None),
            json!({"hostId": "den", "method": "GET", "path": "/mygs/v1/play/abc"})
        );
        assert_eq!(
            ask(
                "den",
                "/abc/status",
                "PUT",
                Some(json!({"status": "beaten"}))
            ),
            json!({"hostId": "den", "method": "PUT", "path": "/mygs/v1/play/abc/status",
                   "body": {"status": "beaten"}})
        );
        let record = json!({"total_secs": 7500, "rating": 4, "status": "playing", "screenshots": [
            {"id": "1", "at": 10, "width": 1, "height": 1},
            {"id": "2", "at": 30, "width": 1, "height": 1},
        ]});
        assert!(is_record(&record));
        assert!(!is_record(&json!({"error": "not found"})));
        let ids: Vec<_> = newest_shots(&record, 6).into_iter().map(|s| s.id).collect();
        assert_eq!(ids, ["2", "1"]);
        assert_eq!(newest_shots(&record, 1)[0].at, 30.0);
        assert_eq!(
            summary(&record),
            [
                ("play_secs", json!(7500)),
                ("play_rating", json!(4)),
                ("play_status", json!("playing"))
            ]
        );
        let empty = summary(&json!({"total_secs": 0, "rating": null, "status": null}));
        assert!(empty.iter().all(|(_, v)| v.is_null()), "{empty:?}");
    }

    #[test]
    fn last_played_reads_as_a_relative_time() {
        // 2026-11-30 12:00 UTC.
        let now = 1_796_040_000.0;
        assert_eq!(ago(Language::En, now - 20.0, now), "Just now");
        assert_eq!(ago(Language::En, now - 5.0 * 60.0, now), "5 min ago");
        assert_eq!(ago(Language::En, now - 3.0 * 3600.0, now), "3 h ago");
        assert_eq!(ago(Language::En, now - 30.0 * 3600.0, now), "Yesterday");
        assert_eq!(ago(Language::En, now - 27.0 * 86_400.0, now), "3 Nov");
        assert_eq!(
            ago(Language::En, now - 365.0 * 86_400.0, now),
            "30 Nov 2025"
        );
        assert_eq!(ago(Language::Ar, now - 20.0, now), "الآن");
        assert_eq!(ago(Language::Ar, now - 27.0 * 86_400.0, now), "3 نوفمبر");
    }
}
