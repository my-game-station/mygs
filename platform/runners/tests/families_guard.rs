//! "Not hard coded": Proton families live only in `families.toml`.
//! Fails when Rust code outside that file, test fixtures and tests names a family by its id,
//! display name, repository, tag prefix or folder marker. The TypeScript side has its own guard.
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Files that still name a family, each with the step that removes it. Remove an entry once
/// its file is clean (the test fails while a listed file no longer needs it).
const ALLOWED: &[(&str, &str)] = &[];

fn needles() -> Vec<String> {
    let mut needles = vec![];
    for family in mygs_runners::families() {
        needles.extend([
            family.id.clone(),
            family.name.clone(),
            family.repo.clone(),
            family.tag_prefix.clone(),
        ]);
        needles.extend(family.folder_markers.iter().cloned());
        // The kind `proton` is also the Proton executable's name, so only longer kinds count.
        if family.kind.contains('-') {
            needles.push(family.kind.clone());
        }
    }
    let mut needles: Vec<String> = needles.iter().map(|n| n.to_ascii_lowercase()).collect();
    needles.sort();
    needles.dedup();
    needles
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if !name.starts_with('.')
                && !matches!(
                    name.as_str(),
                    "target"
                        | "legacy"
                        | "local"
                        | "tests"
                        | "fixtures"
                        | "gallery"
                        | "node_modules"
                )
            {
                rust_files(&path, out);
            }
        } else if name.ends_with(".rs") && name != "tests.rs" && !name.ends_with("_tests.rs") {
            out.push(path);
        }
    }
}

/// Code only: whole-line comments and `#[cfg(test)]` modules dropped. Any other
/// `#[cfg(test)]` item (a helper fn, a `use`) is still scanned.
fn code(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut kept = vec![];
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim() == "#[cfg(test)]" {
            let mut item = i + 1;
            while lines
                .get(item)
                .is_some_and(|l| l.trim_start().starts_with("#["))
            {
                item += 1;
            }
            let head = lines.get(item).map_or("", |l| l.trim());
            let words: Vec<&str> = head.split_whitespace().collect();
            if words.first() == Some(&"mod") || words.get(1) == Some(&"mod") {
                // shortcut: braces are counted naively; a lone brace in a test string would
                // misplace the end, upgrade to a tokenizer if that ever happens.
                let mut depth = 0i64;
                let mut end = item;
                for (at, line) in lines.iter().enumerate().skip(item) {
                    depth += line.matches('{').count() as i64 - line.matches('}').count() as i64;
                    end = at;
                    if depth <= 0 && (line.contains('}') || line.trim_end().ends_with(';')) {
                        break;
                    }
                }
                i = end + 1;
                continue;
            }
        }
        if !lines[i].trim_start().starts_with("//") {
            kept.push(lines[i]);
        }
        i += 1;
    }
    kept.join("\n").to_ascii_lowercase()
}

#[test]
fn the_scan_reads_past_test_only_items_and_skips_test_modules() {
    let needle = needles().into_iter().next().unwrap();
    let sample = format!(
        "#[cfg(test)]\nuse x;\n    #[cfg(test)]\n    fn helper() {{}}\nfn real() {{ \"{needle}\" }}\n\
         #[cfg(test)]\n#[path = \"a_tests.rs\"]\nmod a;\n#[cfg(test)]\nmod tests {{\n    fn t() {{ \"{needle}-test\" }}\n}}\n\
         fn after() {{}}\n"
    );
    let scanned = code(&sample);
    assert!(scanned.contains(&needle), "{scanned}");
    assert!(!scanned.contains(&format!("{needle}-test")), "{scanned}");
    assert!(scanned.contains("fn after()") && !scanned.contains("mod a;"));
}

#[test]
fn proton_families_are_named_only_in_their_data_file() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let needles = needles();
    let mut files = vec![];
    rust_files(&root, &mut files);
    assert!(files.len() > 100, "the workspace scan found too few files");
    let mut offenders = vec![];
    let mut still_needed = vec![];
    for file in files {
        let relative = file
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let text = code(&fs::read_to_string(&file).unwrap());
        let hits: Vec<&str> = needles
            .iter()
            .filter(|needle| text.contains(needle.as_str()))
            .map(String::as_str)
            .collect();
        if ALLOWED.iter().any(|(path, _)| *path == relative) {
            if !hits.is_empty() {
                still_needed.push(relative);
            }
        } else if !hits.is_empty() {
            offenders.push(format!("{relative}: {}", hits.join(", ")));
        }
    }
    assert!(
        offenders.is_empty(),
        "Proton family names in code; read them from families.toml:\n{}",
        offenders.join("\n")
    );
    for (path, _) in ALLOWED {
        assert!(
            still_needed.iter().any(|needed| needed == path),
            "{path} is clean: remove it from ALLOWED"
        );
    }
}
