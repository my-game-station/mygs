//! The art cache read first: a kept picture is answered at once
//! with no request (`cache: "first"`), its host is asked afterwards with the kept ETag
//! (`cache: "revalidate"`) and only a changed picture is passed on, and pictures not shown
//! yet are downloaded to their files only (`cache: "warm"`). A host known to be offline is
//! not asked at all (`cache: "only"`). The folder is bounded.
use super::*;

/// The art folder holds at most this much; the pictures used longest ago go first.
const ART_BYTES: u64 = 512 * 1024 * 1024;

/// The kept reply of an art request; a missing or damaged file is nothing kept.
pub(super) fn kept(file: &Path) -> Option<Value> {
    let value: Value = serde_json::from_slice(&private_read(file, 45 * 1024 * 1024).ok()?).ok()?;
    value["dataUrl"].is_string().then_some(value)
}

/// The kept picture, marked `cached` and as used now (`trim` keeps what is still shown).
pub(super) fn first(file: &Path) -> Option<Value> {
    let mut value = kept(file)?;
    if let Ok(handle) = std::fs::File::options().write(true).open(file) {
        let _ = handle.set_modified(std::time::SystemTime::now());
    }
    value["cached"] = json!(true);
    Some(value)
}

/// The host's answer to a kept picture's check: null when it is unchanged (not modified,
/// the same picture again from a host without ETags, or a host that did not answer), the
/// `{"changed":true}` when it changed, `not-found` when the host has none now (the file goes).
pub(super) fn revalidated(
    dir: &Path,
    file: &Path,
    kept: Option<Value>,
    fetched: Result<Value>,
) -> Result<Value> {
    match fetched {
        Ok(Value::Null) => Ok(Value::Null),
        Ok(value) => {
            let same = kept.is_some_and(|kept| kept["dataUrl"] == value["dataUrl"]);
            let value = art_reply(dir, file, Ok(value))?;
            // The picture is in its file: the app reads it from there when it asks again.
            Ok(if same || !value["dataUrl"].is_string() {
                Value::Null
            } else {
                json!({"changed": true})
            })
        }
        Err(error) => match art_reply(dir, file, Err(error)) {
            Ok(_) => Ok(Value::Null),
            Err(error) => Err(error),
        },
    }
}

/// Removes the pictures used longest ago until `dir` holds at most `limit` bytes.
pub(super) fn trim(dir: &Path, limit: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            meta.is_file()
                .then(|| (meta.modified().ok(), meta.len(), entry.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|file| file.1).sum();
    files.sort();
    for (_, size, path) in files {
        if total <= limit {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            total -= size;
        }
    }
}

/// How often a running app bounds the art folder again.
const TRIM_EVERY: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Bounds the art folder at the first art request and again every `TRIM_EVERY`, off the
/// request's path, so an app left running keeps the bound too.
pub(super) fn trim_when_due(dir: &Path) {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    if !trim_due(&LAST, std::time::Instant::now()) {
        return;
    }
    let dir = dir.to_owned();
    std::thread::spawn(move || trim(&dir, ART_BYTES));
}

fn trim_due(last: &std::sync::Mutex<Option<std::time::Instant>>, now: std::time::Instant) -> bool {
    let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
    if last.is_some_and(|at| now.saturating_duration_since(at) < TRIM_EVERY) {
        return false;
    }
    *last = Some(now);
    true
}

#[cfg(test)]
mod trim_tests {
    use super::*;

    #[test]
    fn the_art_folder_is_bounded_again_while_the_app_runs() {
        let last = std::sync::Mutex::new(None);
        let start = std::time::Instant::now();
        assert!(trim_due(&last, start));
        assert!(!trim_due(&last, start + std::time::Duration::from_secs(1)));
        assert!(trim_due(&last, start + TRIM_EVERY));
        assert!(!trim_due(&last, start + TRIM_EVERY));
    }
}
