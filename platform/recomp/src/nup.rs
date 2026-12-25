use std::fmt;
use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    Matches(String),
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NupError {
    NotNup,
    Unreadable,
    WrongBuild { found: String, wanted: String },
}

impl NupError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotNup => "input-not-nup",
            Self::Unreadable => "input-unreadable",
            Self::WrongBuild { .. } => "input-wrong-copy",
        }
    }
}

impl fmt::Display for NupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotNup => f.write_str("That isn't a Nintendo Switch .nup package."),
            Self::Unreadable => f.write_str("The game copy could not be read."),
            Self::WrongBuild { found, wanted } => {
                write!(f, "This game copy has build {found}, expected {wanted}.")
            }
        }
    }
}

impl std::error::Error for NupError {}

const NSO_MAGIC: &[u8; 4] = b"NSO0";
const MODULE_ID_OFFSET: usize = 0x40;
const MODULE_ID_LENGTH: usize = 0x20;
const NSO_HEADER_END: usize = MODULE_ID_OFFSET + MODULE_ID_LENGTH;

pub fn check(path: &Path, wanted: &str) -> Result<Check, NupError> {
    let metadata = std::fs::metadata(path).map_err(|_| NupError::Unreadable)?;
    if metadata.is_dir() {
        let found = folder_build_id(path)?;
        if matches(&found, wanted) {
            Ok(Check::Matches(found))
        } else {
            Err(NupError::WrongBuild {
                found,
                wanted: wanted.to_string(),
            })
        }
    } else if metadata.is_file() {
        let is_nup = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("nup"));
        if is_nup {
            Ok(Check::Unverified)
        } else {
            Err(NupError::NotNup)
        }
    } else {
        Err(NupError::Unreadable)
    }
}

fn folder_build_id(path: &Path) -> Result<String, NupError> {
    let exefs = path.join("exefs");
    let exefs_metadata = std::fs::symlink_metadata(&exefs).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            NupError::NotNup
        } else {
            NupError::Unreadable
        }
    })?;
    if exefs_metadata.file_type().is_symlink() {
        return Err(NupError::Unreadable);
    }
    let main = exefs.join("main");
    let main_metadata = std::fs::symlink_metadata(&main).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            NupError::NotNup
        } else {
            NupError::Unreadable
        }
    })?;
    if main_metadata.file_type().is_symlink() {
        return Err(NupError::Unreadable);
    }
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&main)
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                NupError::NotNup
            } else {
                NupError::Unreadable
            }
        })?;
    if !file.metadata().map_err(|_| NupError::Unreadable)?.is_file() {
        return Err(NupError::Unreadable);
    }
    let mut bytes = [0u8; NSO_HEADER_END];
    match file.read_exact(&mut bytes) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => {
            return Err(NupError::NotNup);
        }
        Err(_) => return Err(NupError::Unreadable),
    }
    if &bytes[..NSO_MAGIC.len()] != NSO_MAGIC {
        return Err(NupError::NotNup);
    }
    let module_id = &bytes[MODULE_ID_OFFSET..NSO_HEADER_END];
    let end = module_id
        .iter()
        .rposition(|&byte| byte != 0)
        .map_or(0, |index| index + 1);
    if end == 0 {
        return Err(NupError::Unreadable);
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(end * 2);
    for byte in &module_id[..end] {
        hex.push(HEX[(byte >> 4) as usize] as char);
        hex.push(HEX[(byte & 0x0f) as usize] as char);
    }
    Ok(hex)
}

pub fn matches(found: &str, wanted: &str) -> bool {
    if !(8..=64).contains(&wanted.len()) || !wanted.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return false;
    }
    found.len() >= wanted.len()
        && found
            .bytes()
            .zip(wanted.bytes())
            .all(|(left, right)| left.eq_ignore_ascii_case(&right))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::symlink;
    use std::sync::mpsc;
    use std::time::Duration;
    use tempfile::tempdir;

    const BUILD: [u8; 32] = [
        0xe0, 0xf3, 0xcc, 0xfa, 0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    const BUILD_HEX: &str = "e0f3ccfa123456789abcdef0";

    fn nso_header(build: [u8; 32]) -> Vec<u8> {
        let mut bytes = vec![0u8; 0x100];
        bytes[0..4].copy_from_slice(b"NSO0");
        bytes[0x40..0x60].copy_from_slice(&build);
        bytes
    }

    fn folder_with_main(build: [u8; 32]) -> tempfile::TempDir {
        let dir = tempdir().unwrap();
        let exefs = dir.path().join("exefs");
        fs::create_dir_all(&exefs).unwrap();
        fs::write(exefs.join("main"), nso_header(build)).unwrap();
        dir
    }

    #[test]
    fn a_folder_nso_build_id_is_read() {
        let dir = folder_with_main(BUILD);
        assert_eq!(
            check(dir.path(), "e0f3ccfa"),
            Ok(Check::Matches(BUILD_HEX.to_string()))
        );
    }

    #[test]
    fn a_prefix_matches() {
        assert!(matches(BUILD_HEX, "e0f3ccfa"));
        assert!(matches(BUILD_HEX, "E0F3CCFA"));
        assert!(matches(BUILD_HEX, BUILD_HEX));
        assert!(!matches(BUILD_HEX, "e0f3ccf"));
        assert!(!matches(BUILD_HEX, "deadbeef"));
        assert!(!matches(BUILD_HEX, "e0f3zzfa"));
        assert!(!matches(BUILD_HEX, &"a".repeat(65)));
    }

    #[test]
    fn another_build_is_refused() {
        let mut other = BUILD;
        other[0] = 0x11;
        let dir = folder_with_main(other);
        let err = check(dir.path(), "e0f3ccfa").unwrap_err();
        assert_eq!(
            err,
            NupError::WrongBuild {
                found: "11f3ccfa123456789abcdef0".to_string(),
                wanted: "e0f3ccfa".to_string(),
            }
        );
        assert_eq!(err.code(), "input-wrong-copy");
        assert!(err.to_string().contains("e0f3ccfa"));
    }

    #[test]
    fn a_non_nup_file_is_refused() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("game.zip");
        fs::write(&file, b"PK").unwrap();
        let err = check(&file, "e0f3ccfa").unwrap_err();
        assert_eq!(err, NupError::NotNup);
        assert_eq!(
            err.to_string(),
            "That isn't a Nintendo Switch .nup package."
        );

        let dir = tempdir().unwrap();
        let exefs = dir.path().join("exefs");
        fs::create_dir_all(&exefs).unwrap();
        let mut header = nso_header(BUILD);
        header[0..4].copy_from_slice(b"ELF\x7f");
        fs::write(exefs.join("main"), header).unwrap();
        assert_eq!(check(dir.path(), "e0f3ccfa"), Err(NupError::NotNup));
    }

    #[test]
    fn a_nup_is_unchecked_and_stored() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("game.nup");
        fs::write(&file, b"unreadable container contents").unwrap();
        assert_eq!(check(&file, "e0f3ccfa"), Ok(Check::Unverified));
    }

    #[test]
    fn a_folder_without_exefs_main_is_refused() {
        let dir = tempdir().unwrap();
        let err = check(dir.path(), "e0f3ccfa").unwrap_err();
        assert!(matches!(err, NupError::NotNup | NupError::Unreadable));
    }

    #[test]
    fn a_symlinked_main_is_refused() {
        let dir = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let target = outside.path().join("main");
        fs::write(&target, nso_header(BUILD)).unwrap();
        let exefs = dir.path().join("exefs");
        fs::create_dir_all(&exefs).unwrap();
        symlink(&target, exefs.join("main")).unwrap();
        assert_eq!(check(dir.path(), "e0f3ccfa"), Err(NupError::Unreadable));
    }

    #[test]
    fn a_symlinked_exefs_folder_is_refused() {
        let dir = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let target = outside.path().join("exefs");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("main"), nso_header(BUILD)).unwrap();
        symlink(&target, dir.path().join("exefs")).unwrap();
        assert_eq!(check(dir.path(), "e0f3ccfa"), Err(NupError::Unreadable));
    }

    #[test]
    fn a_fifo_at_exefs_main_is_refused_without_hanging() {
        let dir = tempdir().unwrap();
        let exefs = dir.path().join("exefs");
        fs::create_dir_all(&exefs).unwrap();
        let path = exefs.join("main");
        let fifo = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        let made = unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) };
        assert_eq!(
            made,
            0,
            "mkfifo failed: {}",
            std::io::Error::last_os_error()
        );
        let dir_path = dir.path().to_path_buf();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = check(&dir_path, "e0f3ccfa");
            let _ = tx.send(result);
        });
        let result = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("reading a FIFO exefs/main hung");
        assert_eq!(result, Err(NupError::Unreadable));
    }

    #[test]
    fn a_short_main_is_not_nup() {
        let dir = tempdir().unwrap();
        let exefs = dir.path().join("exefs");
        fs::create_dir_all(&exefs).unwrap();
        let mut header = nso_header(BUILD);
        header.truncate(0x50);
        fs::write(exefs.join("main"), header).unwrap();
        assert_eq!(check(dir.path(), "e0f3ccfa"), Err(NupError::NotNup));
    }
}
