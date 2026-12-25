// The source scans' file walk, shared by `tests/tokens.rs` and the i18n key scan.
use std::path::{Path, PathBuf};

/// Every `.rs` file under `dir`, subdirectories included, sorted.
pub fn rs_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).expect("source directory") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            files.extend(rs_files(&path));
        } else if path.extension().is_some_and(|e| e == "rs") {
            files.push(path);
        }
    }
    files.sort();
    files
}
