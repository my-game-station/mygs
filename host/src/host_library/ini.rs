//! Read-only access to the `[Launcher]` section of a QSettings INI file (`Kyty.ini`).
use std::io::Read;
use std::path::Path;

const MAX_INI: u64 = 1 << 20;

/// The file's text, empty when it cannot be read.
pub(super) fn read_ini(path: &Path) -> String {
    std::fs::File::open(path)
        .and_then(|f| {
            let mut s = String::new();
            f.take(MAX_INI).read_to_string(&mut s)?;
            Ok(s)
        })
        .unwrap_or_default()
}

/// Values of `key` in the `[Launcher]` section of a QSettings INI file: unquoted commas
/// separate list items, `"..."` quotes, backslash escapes (including Qt's `\xNNNN` UTF-16
/// units). Lines starting with `;` or `#` are comments. `@Invalid()` is empty.
pub fn launcher_values(ini: &str, key: &str) -> Vec<String> {
    let mut section = "";
    for line in ini.lines() {
        let line = line.trim();
        if line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name;
            continue;
        }
        if section != "Launcher" {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        if k.trim() == key {
            return qsettings_list(v.trim());
        }
    }
    Vec::new()
}

/// Move pending UTF-16 units (from `\xNNNN` escapes) into `cur`; unpaired halves become U+FFFD.
fn flush(units: &mut Vec<u16>, cur: &mut String) {
    cur.extend(
        char::decode_utf16(units.drain(..)).map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER)),
    );
}

/// One QSettings INI value as a list (one item for a plain string).
pub(crate) fn qsettings_list(v: &str) -> Vec<String> {
    if v.is_empty() || v == "@Invalid()" {
        return Vec::new();
    }
    let mut items = Vec::new();
    let (mut cur, mut quoted, mut units, mut chars) = (
        String::new(),
        false,
        Vec::<u16>::new(),
        v.chars().peekable(),
    );
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek() == Some(&'x') {
            let mut digits = String::new();
            let mut ahead = chars.clone();
            ahead.next();
            while digits.len() < 4 && ahead.peek().is_some_and(char::is_ascii_hexdigit) {
                digits.push(ahead.next().unwrap());
            }
            if let Ok(unit) = u16::from_str_radix(&digits, 16) {
                units.push(unit);
                chars = ahead;
                continue;
            }
        }
        flush(&mut units, &mut cur);
        match c {
            '"' => quoted = !quoted,
            '\\' => match chars.next() {
                Some('n') => cur.push('\n'),
                Some('t') => cur.push('\t'),
                Some('r') => cur.push('\r'),
                Some(other) => cur.push(other),
                None => {}
            },
            ',' if !quoted => items.push(std::mem::take(&mut cur).trim().to_string()),
            c => cur.push(c),
        }
    }
    flush(&mut units, &mut cur);
    items.push(cur.trim().to_string());
    items
}
