//! Size-based rotation of the shared host log, done by the running host itself so it also
//! works under systemd (whose unit appends to `host.log` forever), and a bounded tail of it.
//! Nothing here knows the log's path: it is the file this process's stderr appends to.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// A log above this is rotated.
pub const ROTATE_BYTES: u64 = 8 * 1024 * 1024;
/// Old files kept beside the log: `host.log.1` (newest) to `host.log.3`.
pub const KEEP: u32 = 3;

/// `<log>.<n>`.
pub fn numbered(path: &Path, n: u32) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{n}"));
    PathBuf::from(name)
}

/// Move `log` to `log.1`, `log.1` to `log.2` and so on; the oldest past `keep` is dropped.
pub fn shift(path: &Path, keep: u32) -> io::Result<()> {
    for n in (1..keep).rev() {
        let from = numbered(path, n);
        if from.symlink_metadata().is_ok() {
            fs::rename(&from, numbered(path, n + 1))?;
        }
    }
    fs::rename(path, numbered(path, 1))
}

fn open_log(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::other("log is not an owned regular file"));
    }
    Ok(file)
}

fn fd_metadata(fd: RawFd) -> Option<(u64, u64, u64)> {
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    (unsafe { libc::fstat(fd, &mut stat) } == 0 && stat.st_mode & libc::S_IFMT == libc::S_IFREG)
        .then_some((stat.st_dev, stat.st_ino, stat.st_size as u64))
}

/// The log a path names: `host.log` itself, or `host.log` for a rotated `host.log.<n>`.
fn base_log(path: &Path) -> Option<(PathBuf, bool)> {
    let name = path.file_name()?.to_str()?;
    if name.ends_with(".log") {
        return Some((path.to_owned(), false));
    }
    let (stem, number) = name.rsplit_once('.')?;
    (stem.ends_with(".log") && !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
        .then(|| (path.with_file_name(stem), true))
}

/// The current log for the file at `path` (itself, or the log a rotated file came from).
pub fn current_log(path: &Path) -> Option<PathBuf> {
    base_log(path).map(|(base, _)| base)
}

/// Point `fds` (all on the same file as `fds[0]`) at the current log. `current` is the
/// path the kernel names for `fds[0]`. With `rotate`, a log over `limit` is shifted first;
/// without it, a process only follows a rotation another process made. Returns whether
/// the descriptors moved.
pub fn follow_at(current: &Path, fds: &[RawFd], rotate: bool, limit: u64) -> io::Result<bool> {
    let Some((dev, ino, size)) = fds.first().and_then(|fd| fd_metadata(*fd)) else {
        return Ok(false);
    };
    let Some((base, rotated)) = base_log(current) else {
        return Ok(false);
    };
    if !rotated {
        let named = base.symlink_metadata()?;
        if (named.dev(), named.ino()) != (dev, ino) || !rotate || size <= limit {
            return Ok(false);
        }
        shift(&base, KEEP)?;
    }
    let file = open_log(&base)?;
    for fd in fds {
        if fd_metadata(*fd).is_some_and(|(d, i, _)| (d, i) == (dev, ino))
            && unsafe { libc::dup2(file.as_raw_fd(), *fd) } < 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(true)
}

/// The file this process's stderr appends to, when it is a regular file.
pub fn stderr_path() -> Option<PathBuf> {
    let path = fs::read_link("/proc/self/fd/2").ok()?;
    (path.is_absolute() && fd_metadata(libc::STDERR_FILENO).is_some()).then_some(path)
}

/// Rotate (or follow) the log on stdout and stderr. Never fails loudly: logging must not
/// stop the host.
pub fn follow(rotate: bool) {
    let Some(current) = stderr_path() else {
        return;
    };
    let _ = follow_at(
        &current,
        &[libc::STDERR_FILENO, libc::STDOUT_FILENO],
        rotate,
        ROTATE_BYTES,
    );
}

/// The last `lines` whole lines of `path`, reading at most `bytes` from its end.
pub fn tail(path: &Path, lines: usize, bytes: u64) -> io::Result<Vec<String>> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    let size = file.metadata()?.len();
    let start = size.saturating_sub(bytes);
    file.seek(SeekFrom::Start(start))?;
    let mut text = Vec::new();
    file.take(bytes).read_to_end(&mut text)?;
    let text = String::from_utf8_lossy(&text);
    let mut all: Vec<&str> = text.lines().collect();
    if start > 0 && !all.is_empty() {
        // The first line was cut by the byte window.
        all.remove(0);
    }
    let skip = all.len().saturating_sub(lines);
    Ok(all[skip..].iter().map(|line| (*line).to_owned()).collect())
}

/// A session's side log (Streamscope's stderr): the previous file is rotated away on open
/// like the host log, lines are redacted, and lines past `cap` bytes are dropped. Failing
/// to open leaves a sink, so a caller keeps draining its pipe either way.
pub struct SessionLog {
    file: Option<File>,
    written: u64,
    cap: u64,
}

impl SessionLog {
    pub fn open(path: &Path, cap: u64) -> Self {
        if path.symlink_metadata().is_ok() {
            let _ = shift(path, KEEP);
        }
        Self {
            file: open_log(path).ok(),
            written: 0,
            cap,
        }
    }

    pub fn line(&mut self, text: &str) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        let mut out = crate::log::redact(text.trim_end_matches('\n')).into_owned();
        out.push('\n');
        if self.written + out.len() as u64 > self.cap {
            return;
        }
        if io::Write::write_all(file, out.as_bytes()).is_ok() {
            self.written += out.len() as u64;
        } else {
            self.file = None;
        }
    }
}

impl SessionLog {
    /// Read `reader` to its end on this thread, logging each line; past the cap lines are
    /// dropped but still read. Each read is bounded so a child cannot allocate without limit.
    pub fn drain<R: Read>(mut self, reader: R) {
        use std::io::BufRead;
        let mut reader = io::BufReader::new(reader);
        let mut line = Vec::new();
        loop {
            line.clear();
            match (&mut reader).take(8193).read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => return,
                Ok(_) => self.line(&String::from_utf8_lossy(&line)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn a_drained_child_logs_until_the_cap_and_is_read_to_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("capture.log");
        fs::write(&path, "previous session\n").unwrap();
        let mut child = std::process::Command::new("sh")
            .args(["-c", "echo first >&2; i=0; while [ $i -lt 5000 ]; do echo noise $i >&2; i=$((i+1)); done; echo last >&2"])
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        SessionLog::open(&path, 64).drain(child.stderr.take().unwrap());
        assert!(child.wait().unwrap().success());
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("first\n") && text.len() <= 64 && !text.contains("last"));
        assert_eq!(
            fs::read_to_string(numbered(&path, 1)).unwrap(),
            "previous session\n"
        );
    }

    fn fd_path(fd: RawFd) -> PathBuf {
        fs::read_link(format!("/proc/self/fd/{fd}")).unwrap()
    }

    #[test]
    fn a_large_log_is_rotated_keeping_three_old_files_and_writers_move_to_the_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("host.log");
        for n in 1..=3 {
            fs::write(numbered(&log, n), format!("old {n}")).unwrap();
        }
        let mut writer = open_log(&log).unwrap();
        writer.write_all(b"0123456789").unwrap();
        let fd = writer.as_raw_fd();
        // Not over the limit: nothing moves.
        assert!(!follow_at(&fd_path(fd), &[fd], true, 10).unwrap());
        writer.write_all(b"x").unwrap();
        // A follower never rotates.
        assert!(!follow_at(&fd_path(fd), &[fd], false, 10).unwrap());
        assert!(follow_at(&fd_path(fd), &[fd], true, 10).unwrap());
        writer.write_all(b"new").unwrap();
        assert_eq!(fs::read_to_string(&log).unwrap(), "new");
        assert_eq!(
            fs::read_to_string(numbered(&log, 1)).unwrap(),
            "0123456789x"
        );
        assert_eq!(fs::read_to_string(numbered(&log, 2)).unwrap(), "old 1");
        assert_eq!(fs::read_to_string(numbered(&log, 3)).unwrap(), "old 2");
        assert!(!numbered(&log, 4).exists());
    }

    #[test]
    fn a_writer_left_on_a_rotated_file_follows_to_the_current_log() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("host.log");
        let mut worker = open_log(&log).unwrap();
        shift(&log, KEEP).unwrap();
        fs::write(&log, "").unwrap();
        let fd = worker.as_raw_fd();
        assert!(follow_at(&fd_path(fd), &[fd], false, ROTATE_BYTES).unwrap());
        worker.write_all(b"after").unwrap();
        assert_eq!(fs::read_to_string(&log).unwrap(), "after");
    }

    #[test]
    fn files_that_are_not_a_log_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("notes.txt");
        let file = open_log(&other).unwrap();
        file.set_len(100).unwrap();
        let fd = file.as_raw_fd();
        assert!(!follow_at(&other, &[fd], true, 10).unwrap());
        assert_eq!(fs::metadata(&other).unwrap().len(), 100);
        assert!(base_log(Path::new("/x/host.log.a")).is_none());
        assert_eq!(
            base_log(Path::new("/x/host.log.12")),
            Some((PathBuf::from("/x/host.log"), true))
        );
    }

    #[test]
    fn tail_returns_whole_last_lines_within_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("host.log");
        fs::write(&log, "first line\nsecond\nthird\nfourth\n").unwrap();
        assert_eq!(tail(&log, 2, 1024).unwrap(), ["third", "fourth"]);
        // The window cuts "second"; the partial line is dropped.
        assert_eq!(tail(&log, 10, 16).unwrap(), ["third", "fourth"]);
    }
}
