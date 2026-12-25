//! Every code a store passes is a shared contract code: this scans the contract
//! modules of the contract crate and the store crates for string literals used as codes.
use mygs_store_contract::codes;
use std::path::Path;

const SOURCES: &[&str] = &[
    "src/error.rs",
    "src/evidence.rs",
    "src/install.rs",
    "src/lib.rs",
    "src/launch.rs",
    "src/own_files.rs",
    "src/testing.rs",
    "tests/contract.rs",
    "../steam/src/contract.rs",
    "../steam/tests/contract.rs",
    "../epic/src/contract.rs",
    "../epic/src/device_code.rs",
    "../epic/tests/contract.rs",
];

/// The text with comments blanked and every string literal as (start, end, value).
fn literals(source: &str) -> (String, Vec<(usize, usize, String)>) {
    let bytes = source.as_bytes();
    let mut text = source.as_bytes().to_vec();
    let mut found = vec![];
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    text[i] = b' ';
                    i += 1;
                }
            }
            b'r' if (bytes.get(i + 1) == Some(&b'"') || bytes.get(i + 1) == Some(&b'#'))
                && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_')) =>
            {
                let mut j = i + 1;
                let mut hashes = 0;
                while bytes.get(j) == Some(&b'#') {
                    hashes += 1;
                    j += 1;
                }
                if bytes.get(j) != Some(&b'"') {
                    i += 1;
                    continue;
                }
                let close: Vec<u8> = std::iter::once(b'"')
                    .chain(std::iter::repeat_n(b'#', hashes))
                    .collect();
                let start = j + 1;
                let end = start
                    + source[start..]
                        .find(std::str::from_utf8(&close).unwrap())
                        .expect("closed raw string");
                found.push((i, end + close.len(), source[start..end].to_owned()));
                i = end + close.len();
            }
            b'"' => {
                let start = i + 1;
                let mut j = start;
                while bytes[j] != b'"' {
                    j += if bytes[j] == b'\\' { 2 } else { 1 };
                }
                found.push((i, j + 1, source[start..j].to_owned()));
                i = j + 1;
            }
            b'\'' if bytes.get(i + 2) == Some(&b'\'') || bytes.get(i + 1) == Some(&b'\\') => {
                // A char literal ('"' or '\n'); lifetimes never match these shapes.
                let end = source[i + 1..].find('\'').map_or(i + 1, |e| i + 1 + e);
                let end = if bytes.get(i + 1) == Some(&b'\\') {
                    source[i + 3..].find('\'').map_or(end, |e| i + 3 + e)
                } else {
                    end
                };
                i = end + 1;
            }
            _ => i += 1,
        }
    }
    (String::from_utf8(text).unwrap(), found)
}

fn is_category(word: &str) -> bool {
    word.starts_with("ErrorCategory::") || word.starts_with("C::")
}

/// `(Category,` right before: the category is the first argument and the code follows it
/// (`StoreError::new(C, "code", ..)`, `(C, "code")`). A literal after `code, Category,` is a
/// message.
fn opens_with_category(before: &str) -> Option<&str> {
    let rest = before.trim_end().strip_suffix(',')?.trim_end();
    let split = rest
        .rfind(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
        .map_or(0, |i| i + 1);
    (is_category(&rest[split..]) && rest[..split].trim_end().ends_with('('))
        .then(|| rest[split..].rsplit("::").next().unwrap_or(""))
}

/// `, Category,` right after, and then no other code: `blocker("code", Category, message)`.
/// A tuple that names a code after the category (`("helper_code", C, codes::X)`) maps
/// another vocabulary and is not a code use.
fn precedes_category(after: &str) -> bool {
    let Some(rest) = after.strip_prefix(',').map(str::trim_start) else {
        return false;
    };
    let end = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
        .unwrap_or(rest.len());
    if !is_category(&rest[..end]) {
        return false;
    }
    let next = rest[end..].trim_start();
    let next = next.strip_prefix(',').map_or(next, str::trim_start);
    !next.starts_with("codes::")
}

/// Why a literal at `start..end` is used as a code, if it is.
fn code_use(text: &str, start: usize, end: usize) -> Option<&'static str> {
    let before = text[..start].trim_end();
    let after = text[end..].trim_start();
    if before.ends_with("code:") {
        return Some("a code field");
    }
    if let Some(category) = opens_with_category(before) {
        // `(ErrorCategory::Storage, "storage")`: a category's own persisted name.
        if text[start + 1..end - 1].eq_ignore_ascii_case(category) {
            return None;
        }
        return Some("the code after a category");
    }
    if precedes_category(after) {
        return Some("the code before a category");
    }
    let compared = before
        .strip_suffix(',')
        .or_else(|| before.strip_suffix("=="))
        .or_else(|| before.strip_suffix("!="))
        .map(str::trim_end)
        .unwrap_or("");
    if compared.ends_with(".code") || compared.ends_with(".code.as_str()") {
        return Some("a comparison with a code");
    }
    if before.ends_with("check(") || before.ends_with("blocker(") {
        return Some("a readiness check or blocker code");
    }
    None
}

fn uses(source: &str) -> Vec<(usize, String, &'static str)> {
    let (text, found) = literals(source);
    found
        .into_iter()
        .filter_map(|(start, end, value)| {
            let why = code_use(&text, start, end)?;
            let line = source[..start].matches('\n').count() + 1;
            Some((line, value, why))
        })
        .collect()
}

#[test]
fn stores_pass_only_contract_codes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut wrong = vec![];
    let mut seen = 0;
    for file in SOURCES {
        let source = std::fs::read_to_string(root.join(file)).unwrap_or_else(|e| {
            panic!("{file}: {e}");
        });
        for (line, value, why) in uses(&source) {
            seen += 1;
            if !codes::ALL.contains(&value.as_str()) {
                wrong.push(format!("{file}:{line}: \"{value}\" ({why})"));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "codes outside codes::ALL:\n{}",
        wrong.join("\n")
    );
    assert!(seen > 0, "the scan found no code literal at all");
}

#[test]
fn the_scan_finds_each_way_a_code_is_passed() {
    let source = r##"
        // StoreError::new(ErrorCategory::Internal, "in-a-comment", "x")
        let a = StoreError::new(ErrorCategory::Internal, "after-category", "Message, with comma");
        let b = (C::Conflict, "in-a-tuple");
        let c = Blocker { code: "field".into(), category: ErrorCategory::Storage, message: m };
        let d = blocker("before-category", ErrorCategory::Storage, "message".into());
        let helper = ("helper_code", ErrorCategory::Conflict, codes::BUSY);
        let persisted = (ErrorCategory::Temporary, "temporary");
        assert_eq!(error.code, "compared");
        assert_eq!(
            f.store.sign_in_step(SignInInput::Start).unwrap_err().code,
            "compared-over-lines"
        );
        let e = check("check", passed, "Install the game first");
        let f = r#"{"code":"raw"}"#;
        let g = '"';
        let h = "plain-text";
    "##;
    let found: Vec<String> = uses(source).into_iter().map(|(_, v, _)| v).collect();
    assert_eq!(
        found,
        [
            "after-category",
            "in-a-tuple",
            "field",
            "before-category",
            "compared",
            "compared-over-lines",
            "check",
        ]
    );
}

/// Every `.rs` file under the three crates' `src` and `tests`.
fn crate_files(root: &Path) -> Vec<std::path::PathBuf> {
    let mut found = vec![];
    let mut pending: Vec<std::path::PathBuf> = [
        "src",
        "tests",
        "../steam/src",
        "../steam/tests",
        "../epic/src",
        "../epic/tests",
    ]
    .iter()
    .map(|dir| root.join(dir))
    .collect();
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                found.push(path);
            }
        }
    }
    found
}

/// Where `text` builds a contract error or blocker (not where it declares one).
fn constructions(text: &str) -> Vec<usize> {
    let mut at = vec![];
    for needle in ["StoreError::new(", "StoreError {", "Blocker {"] {
        let mut from = 0;
        while let Some(found) = text[from..].find(needle) {
            let start = from + found;
            from = start + needle.len();
            let before = text[..start].trim_end();
            let word_boundary = text[..start]
                .chars()
                .last()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
            let declared = ["struct", "enum", "impl", "for", "->"]
                .iter()
                .any(|word| before.ends_with(word));
            if word_boundary && !declared {
                at.push(text[..start].matches('\n').count() + 1);
            }
        }
    }
    at
}

/// Contract errors and blockers are built only in the scanned contract modules, so no code
/// can reach a store answer without passing `stores_pass_only_contract_codes`.
#[test]
fn errors_and_blockers_are_built_only_in_scanned_modules() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let scanned: Vec<_> = SOURCES
        .iter()
        .chain(["src/codes.rs", "tests/codes.rs"].iter())
        .map(|file| std::fs::canonicalize(root.join(file)).unwrap())
        .collect();
    let mut outside = vec![];
    for path in crate_files(root) {
        let path = std::fs::canonicalize(path).unwrap();
        if scanned.contains(&path) {
            continue;
        }
        let (text, _) = literals(&std::fs::read_to_string(&path).unwrap());
        for line in constructions(&text) {
            outside.push(format!("{}:{line}", path.display()));
        }
    }
    assert!(
        outside.is_empty(),
        "contract errors or blockers built outside the scanned modules:\n{}",
        outside.join("\n")
    );
}

#[test]
fn constructions_skip_declarations_and_other_names() {
    let text = "pub struct Blocker {\n enum Blocker {\n let e = StoreError::new(c, x, m);\n let b = Blocker { code };\n let o = MyBlocker { x };\n";
    assert_eq!(constructions(text), [3, 4]);
}
