//! The name of this machine as its owner set it.
use std::path::Path;

/// `PRETTY_HOSTNAME` from the machine-info file at `machine_info`, else the host name,
/// else `None`. Production passes `/etc/machine-info`; tests pass a temp file.
pub fn machine_name(machine_info: &Path) -> Option<String> {
    pretty_name(machine_info).or_else(host_name)
}

fn pretty_name(machine_info: &Path) -> Option<String> {
    let text = String::from_utf8(crate::read_limited(machine_info)?).ok()?;
    let value = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("PRETTY_HOSTNAME="))?
        .trim();
    // shortcut: only quote stripping and backslash escapes, not full shell syntax.
    let value = match value.as_bytes() {
        [q @ (b'"' | b'\''), .., last] if q == last && value.len() >= 2 => {
            &value[1..value.len() - 1]
        }
        _ => value,
    };
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.extend(chars.next()),
            c => out.push(c),
        }
    }
    let out = out.trim();
    (!out.is_empty()).then(|| out.to_owned())
}

fn host_name() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is valid for its whole length and gethostname writes at most that.
    if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
        return None;
    }
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    let name = String::from_utf8_lossy(&buf[..end]).trim().to_owned();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(text: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("machine-info");
        std::fs::write(&path, text).unwrap();
        (dir, path)
    }

    #[test]
    fn pretty_name_wins() {
        let (_d, p) = info("CHASSIS=laptop\nPRETTY_HOSTNAME=Den Laptop\n");
        assert_eq!(machine_name(&p).as_deref(), Some("Den Laptop"));
    }

    #[test]
    fn quoted_value_loses_its_quotes() {
        let (_d, p) = info("PRETTY_HOSTNAME=\"Den Laptop\"\n");
        assert_eq!(machine_name(&p).as_deref(), Some("Den Laptop"));
        let (_d, p) = info("PRETTY_HOSTNAME='Sam\\'s Box'\n");
        assert_eq!(machine_name(&p).as_deref(), Some("Sam's Box"));
    }

    #[test]
    fn missing_or_empty_pretty_falls_back_to_the_host_name() {
        let host = host_name();
        let (_d, p) = info("PRETTY_HOSTNAME=\"\"\n");
        assert_eq!(machine_name(&p), host);
        let (_d, p) = info("CHASSIS=laptop\n");
        assert_eq!(machine_name(&p), host);
        assert_eq!(machine_name(Path::new("/nonexistent/machine-info")), host);
    }
}
