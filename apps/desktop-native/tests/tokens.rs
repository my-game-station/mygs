//! Sizes and colours come from `src/tokens.rs` only. A literal number passed to
//! a sizing call, or a colour built anywhere else, fails here.
use std::path::Path;

#[path = "support/rs_files.rs"]
mod support;
use support::rs_files;

/// Calls whose argument is a size: a literal number there is a raw size.
const SIZED: &[&str] = &[
    ".size(",
    ".text_size(",
    ".padding(",
    ".spacing(",
    ".width(",
    ".height(",
    ".max_width(",
    ".max_height(",
    ".line_height(",
    "radius(",
    "Fixed(",
    "Pixels(",
    "blur_radius:",
];
/// Ways to make a colour.
const COLOURS: &[&str] = &[
    "Color::from_rgb",
    "Color::from_rgba",
    "Color::new(",
    "Color {",
    "color!(",
    "from_rgb8(",
    "from_rgba8(",
];

/// `code` without what a function on this line returns: `-> Color {` makes no colour, and a
/// body behind it may.
fn without_return_type(code: &str) -> String {
    let Some((head, rest)) = code.split_once("->") else {
        return code.to_owned();
    };
    let body = rest.split_once('{').map_or("", |(_, body)| body);
    format!("{head}{body}")
}

/// Every raw size or colour in `text`, as `line: snippet`.
fn violations(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let code = line.split("//").next().unwrap_or_default();
        for call in SIZED {
            let mut rest = code;
            while let Some(at) = rest.find(call) {
                let after = rest[at + call.len()..].trim_start();
                let after = after.strip_prefix('-').unwrap_or(after);
                let number: String = after
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == '.')
                    .collect();
                // Zero is no size: `padding(0)` and the like stay allowed.
                if !number.is_empty() && !number.trim_end_matches(['0', '.']).is_empty() {
                    found.push(format!("{}: {}", n + 1, line.trim()));
                }
                rest = &rest[at + call.len()..];
            }
        }
        let made = without_return_type(code);
        if COLOURS.iter().any(|c| made.contains(c)) {
            found.push(format!("{}: {}", n + 1, line.trim()));
        }
    }
    found
}

#[test]
fn the_guard_catches_raw_sizes_and_colours() {
    assert_eq!(violations("text(\"a\").size(14)").len(), 1);
    assert_eq!(violations("container(x).padding(8.0)").len(), 1);
    assert_eq!(violations("border::radius(12)").len(), 1);
    assert_eq!(violations("Length::Fixed(44.0)").len(), 1);
    assert_eq!(violations("let c = Color::from_rgb8(1, 2, 3);").len(), 1);
    assert_eq!(violations("let c = Color { r: 1., ..ink };").len(), 1);
    let body = "fn ink() -> iced::Color { iced::Color { r: 1., ..OLD } }";
    assert_eq!(violations(body).len(), 1);
    assert!(violations("fn ink(p: Palette) -> iced::Color {").is_empty());
    assert!(violations(") -> Color {").is_empty());
    assert!(violations("fn ink(p: Palette) -> Color { p.fg }").is_empty());
    assert!(violations("text(\"a\").size(tokens::TYPE_14)").is_empty());
    assert!(violations("row![].spacing(tokens::SPACE_2).padding(0)").is_empty());
    assert!(violations("// .size(14) in a comment").is_empty());
}

#[test]
fn no_raw_sizes_or_colours_outside_tokens() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let tokens = src.join("tokens.rs");
    let mut bad = Vec::new();
    for path in rs_files(&src) {
        if path == tokens {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("source");
        // Test modules lay out fixture boxes, not UI.
        let ui = text.split("#[cfg(test)]").next().unwrap_or_default();
        for v in violations(ui) {
            bad.push(format!(
                "{}:{v}",
                path.strip_prefix(&src).unwrap().display()
            ));
        }
    }
    assert!(
        bad.is_empty(),
        "raw sizes or colours outside tokens.rs:\n{}",
        bad.join("\n")
    );
}

/// The palette is a search box with its results, not a window with a title and an X.
const OWN_WINDOWS: &[&str] = &["palette.rs"];

#[test]
fn a_new_window_is_built_on_the_shared_one() {
    const BY_HAND: &[&str] = &["dialog::card(", "motion::scrim(", "Effect::Dialog"];
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found: Vec<String> = rs_files(&src)
        .into_iter()
        .filter(|path| {
            let text = std::fs::read_to_string(path).expect("source");
            // Up to the file's tests, not to the first line that only they need.
            let code = ["mod ", "use "].iter().fold(&*text, |code, next| {
                let tests = format!("#[cfg(test)]\n{next}");
                code.split(&tests).next().unwrap_or_default()
            });
            BY_HAND.iter().any(|call| code.contains(call))
        })
        .map(|path| path.strip_prefix(&src).unwrap().display().to_string())
        .filter(|path| !path.starts_with("ui/") && path != "tokens.rs")
        .collect();
    found.sort();
    assert_eq!(found, OWN_WINDOWS);
}

/// Only a lifted cover or card casts a shadow (`ui/lift.rs`), and what lies on a cover. The light
/// in the title bar glows, and so do the search that opens over a page and the card about a new
/// version of MyGS, which is meant to stand out.
#[test]
fn panels_windows_and_rows_are_flat() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let shadows = |path: &std::path::PathBuf| {
        let text = std::fs::read_to_string(path).expect("source");
        let ui = text.split("#[cfg(test)]").next().unwrap_or_default();
        let code = |line: &str| {
            line.split("//")
                .next()
                .unwrap_or_default()
                .contains("shadow: ")
        };
        ui.lines().any(code)
    };
    let mut found: Vec<String> = rs_files(&src)
        .into_iter()
        .filter(shadows)
        .map(|path| path.strip_prefix(&src).unwrap().display().to_string())
        .filter(|path| path != "tokens.rs" && !path.starts_with("ui/motion"))
        .collect();
    found.sort();
    let glowing = ["shell/footer.rs", "ui/cover.rs", "ui/search.rs"];
    assert_eq!(found[..3], glowing);
    assert_eq!(found[3..], ["views/app_update.rs"]);
}

/// iced's own box has other corners and words, and focus on it cannot be seen; a list of its
/// own forgets the check mark or lets focus walk out of sight.
#[test]
fn text_boxes_and_open_lists_come_from_the_library() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let makers = [
        ("ui/field.rs", &["text_input(", "text_editor("][..]),
        ("ui/choice.rs", &["CHOICE_FOCUS", "Role::ListBox,"]),
    ];
    let mut bad = Vec::new();
    for path in rs_files(&src) {
        let file = path.strip_prefix(&src).unwrap().display().to_string();
        let text = std::fs::read_to_string(&path).expect("source");
        let ui = text.split("#[cfg(test)]").next().unwrap_or_default();
        for (maker, calls) in makers {
            if [maker, "tokens.rs"].contains(&file.as_str()) {
                continue;
            }
            bad.extend(
                calls
                    .iter()
                    .filter(|call| ui.contains(**call))
                    .map(|call| format!("{file}: {call} belongs in {maker}")),
            );
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn the_scan_reaches_subdirectories_and_spares_only_the_top_tokens_file() {
    let root = std::env::temp_dir().join(format!("mygs-scan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("views/ui")).unwrap();
    for file in [
        "main.rs",
        "views/ui/tile.rs",
        "views/tokens.rs",
        "views/notes.txt",
    ] {
        std::fs::write(root.join(file), "").unwrap();
    }
    let found = rs_files(&root);
    std::fs::remove_dir_all(&root).unwrap();
    let found: Vec<_> = found
        .iter()
        .map(|p| p.strip_prefix(&root).unwrap())
        .collect();
    assert_eq!(
        found,
        [
            Path::new("main.rs"),
            Path::new("views/tokens.rs"),
            Path::new("views/ui/tile.rs")
        ]
    );
    // Only src/tokens.rs is skipped, by full path: a nested tokens.rs is scanned.
    assert_ne!(root.join("views/tokens.rs"), root.join("tokens.rs"));
}
