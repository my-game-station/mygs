use super::*;
use crate::appimage::tests::{add, appimage};
use crate::install::{NoPackage, NotFound, PackageRefused};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Write;

const URL: &str = "https://github.com/o/Sample";
const PROGRAMS: &str = r#"{"format":1,"name":"Sample","start":{"program":["Sample"]}}"#;
const OTHER: &str = r#"{"format":1,"name":"Sample","start":{"program":["Other"]}}"#;

struct Forged(HashMap<String, Vec<u8>>);

impl Fetch for Forged {
    fn bytes(&self, url: &str, _: u64) -> Result<Vec<u8>> {
        self.0.get(url).cloned().ok_or_else(|| NotFound.into())
    }

    fn file(&self, url: &str, dest: &Path, limit: u64) -> Result<()> {
        fs::write(dest, self.bytes(url, limit)?)?;
        Ok(())
    }
}

/// An installer over a repository whose newest release is `tag` with one asset.
fn installer(
    dir: &Path,
    tag: &str,
    launcher: &str,
    asset: &str,
    bytes: &[u8],
) -> Installer<Forged> {
    let commit = "a".repeat(40);
    let digest: String = Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let release = json!({
        "tag_name": tag,
        "assets": [{
            "name": asset,
            "browser_download_url": "https://example.org/asset",
            "size": bytes.len(),
            "digest": format!("sha256:{digest}"),
        }]
    });
    let api = "https://api.github.com/repos/o/Sample";
    let fetch = Forged(HashMap::from([
        (format!("{api}/releases/latest"), release.to_string().into()),
        (
            format!("{api}/commits/{tag}"),
            json!({"sha": commit}).to_string().into(),
        ),
        (
            format!("https://raw.githubusercontent.com/o/Sample/{commit}/recomplauncher.json"),
            launcher.into(),
        ),
        ("https://example.org/asset".into(), bytes.to_vec()),
    ]));
    let mut installer = Installer::new(dir.join("extensions"), fetch);
    installer.arch = "x86_64".into();
    fs::create_dir_all(dir.join("games")).unwrap();
    installer.recomp_install = Some(dir.join("games/sample"));
    installer.recomp_data = Some(dir.join("games/sample.data"));
    installer
}

fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, bytes) in files {
        out.start_file(
            *name,
            zip::write::SimpleFileOptions::default().unix_permissions(0o755),
        )
        .unwrap();
        out.write_all(bytes).unwrap();
    }
    out.finish().unwrap().into_inner()
}

fn install(dir: &Path, launcher: &str, asset: &str, bytes: &[u8]) -> Result<PathBuf> {
    let installer = installer(dir, "1.0.0", launcher, asset, bytes);
    installer.install(&installer.prepare(URL)?)
}

fn state(dir: &Path, version: &str) -> Value {
    read_state_value(&dir.join(format!("extensions/sample/{version}/reader-state.json"))).unwrap()
}

#[test]
fn one_top_folder_is_unwrapped() {
    let t = tempfile::tempdir().unwrap();
    // The folder holds an entry with its own name.
    let bytes = zip(&[
        ("Sample/recomplauncher.json", PROGRAMS.as_bytes()),
        ("Sample/Sample", b"game"),
        ("Sample/lib/part", b"part"),
    ]);
    install(t.path(), PROGRAMS, "sample-linux.zip", &bytes).unwrap();
    let game = t.path().join("games/sample");
    assert_eq!(fs::read(game.join("Sample")).unwrap(), b"game");
    assert_eq!(fs::read(game.join("lib/part")).unwrap(), b"part");
    assert_eq!(
        fs::read_to_string(game.join(MARKER)).unwrap().trim(),
        "github.com/o/sample"
    );
    assert_eq!(
        state(t.path(), "1.0.0")["release_files"],
        json!(["Sample", "lib/part", "recomplauncher.json"])
    );
}

#[test]
fn other_layouts_are_not_unwrapped() {
    // Several top entries: the folder belongs to the release.
    let t = tempfile::tempdir().unwrap();
    let bytes = zip(&[
        ("Sample/recomplauncher.json", OTHER.as_bytes()),
        ("Sample/Sample", b"game"),
        ("readme", b"text"),
        ("recomplauncher.json", PROGRAMS.as_bytes()),
    ]);
    install(t.path(), PROGRAMS, "sample-linux.zip", &bytes).unwrap();
    assert!(t.path().join("games/sample/Sample/Sample").is_file());

    let file = PROGRAMS.as_bytes();
    let layouts: [&[(&str, &[u8])]; 4] = [
        &[("Sample", b"game")],
        &[("Sample/Sample", b"game")],
        &[("a/b/recomplauncher.json", file)],
        &[("Sample/recomplauncher.json", file), ("readme", b"text")],
    ];
    for files in layouts {
        let t = tempfile::tempdir().unwrap();
        let error = install(t.path(), PROGRAMS, "sample-linux.zip", &zip(files)).unwrap_err();
        assert!(
            error.downcast_ref::<RecompFileMissing>().is_some(),
            "{files:?}: {error:#}"
        );
        assert!(!t.path().join("games/sample").exists());
    }
}

#[track_caller]
fn unsafe_archive(files: &[(&str, &[u8])]) {
    let t = tempfile::tempdir().unwrap();
    let error = install(t.path(), PROGRAMS, "sample-linux.tar.xz", &tar_xz(files)).unwrap_err();
    assert_eq!(
        error.downcast_ref::<PackageRefused>(),
        Some(&PackageRefused::Archive),
        "{files:?}: {error:#}"
    );
    assert!(!format!("{error:#}").contains('\n'), "{error:#}");
    assert!(!t.path().join("games/sample").exists());
    assert!(!t.path().join("games/sample.staging").exists());
}

#[test]
fn an_unwrapped_tree_keeps_the_archive_checks() {
    let file = ("Sample/recomplauncher.json", PROGRAMS.as_bytes());
    // Links that stay inside as packed and lead outside once the folder is gone.
    unsafe_archive(&[file, ("Sample/up@", b"../Sample/recomplauncher.json")]);
    unsafe_archive(&[
        file,
        ("Sample/lib/up@", b"../../Sample/recomplauncher.json"),
    ]);
    // The other way round: it only finds the installer's marker after the move.
    unsafe_archive(&[file, ("Sample/id@", b".mygs-recomp")]);
    // The top entry is a link.
    unsafe_archive(&[("Sample@", b"../sample")]);
    // The installer's own names.
    for name in [
        ".mygs-recomp",
        "Sample/.mygs-recomp",
        "Sample/.mygs-recomp/x",
        "Sample/.mygs-unwrap",
    ] {
        unsafe_archive(&[file, (name, b"github.com/x/y")]);
    }
    unsafe_archive(&[file, ("Sample/line\nbreak@", b"/etc/passwd")]);

    let t = tempfile::tempdir().unwrap();
    let bytes = tar_xz(&[
        file,
        ("Sample/lib/part.1", b"part"),
        ("Sample/lib/part@", b"part.1"),
        ("Sample/top@", b"lib/part"),
    ]);
    install(t.path(), PROGRAMS, "sample-linux.tar.xz", &bytes).unwrap();
    assert_eq!(
        fs::read(t.path().join("games/sample/top")).unwrap(),
        b"part"
    );
}

#[test]
fn a_changed_embedded_file_is_refused() {
    for (name, text) in [
        ("recomplauncher.json", OTHER),
        ("Sample/recomplauncher.json", OTHER),
        ("recomplauncher.json", "not json"),
    ] {
        let t = tempfile::tempdir().unwrap();
        let bytes = zip(&[(name, text.as_bytes())]);
        let error = install(t.path(), PROGRAMS, "sample-linux.zip", &bytes).unwrap_err();
        assert!(
            error.downcast_ref::<RecompFileChanged>().is_some(),
            "{error:#}"
        );
        assert!(!t.path().join("games/sample").exists());
        assert!(!t.path().join("games/sample.staging").exists());
    }
}

#[test]
fn a_launcher_file_that_is_not_a_file_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let bytes = zip(&[("recomplauncher.json/part", b"x"), ("Sample", b"game")]);
    let error = install(t.path(), PROGRAMS, "sample-linux.zip", &bytes).unwrap_err();
    assert!(
        error.downcast_ref::<RecompFileMissing>().is_some(),
        "{error:#}"
    );
}

/// A tar whose names are stored as given, `./` included, as `tar -C dir .` writes them. A name
/// ending in `@` is a link to its content.
fn tar_xz(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = tar::Builder::new(xz2::write::XzEncoder::new(Vec::new(), 1));
    for (name, bytes) in files {
        let mut header = tar::Header::new_gnu();
        let (name, bytes) = match name.strip_suffix('@') {
            Some(name) => {
                header.set_entry_type(tar::EntryType::Symlink);
                header.as_old_mut().linkname[..bytes.len()].copy_from_slice(bytes);
                (name, &b""[..])
            }
            None => (*name, *bytes),
        };
        header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
        if name.ends_with('/') {
            header.set_entry_type(tar::EntryType::Directory);
        }
        header.set_mode(0o755);
        header.set_size(bytes.len() as u64);
        header.set_cksum();
        out.append(&header, bytes).unwrap();
    }
    out.into_inner().unwrap().finish().unwrap()
}

#[test]
fn dot_entries_and_spaced_folders_install() {
    let releases: [&[(&str, &[u8])]; 2] = [
        &[
            ("./", b""),
            ("./recomplauncher.json", PROGRAMS.as_bytes()),
            ("./lib/part", b"part"),
        ],
        &[
            ("./", b""),
            ("./Some Game 0.9.18 - Linux/", b""),
            (
                "./Some Game 0.9.18 - Linux/recomplauncher.json",
                PROGRAMS.as_bytes(),
            ),
            ("./Some Game 0.9.18 - Linux/lib/part", b"part"),
        ],
    ];
    for files in releases {
        let t = tempfile::tempdir().unwrap();
        install(t.path(), PROGRAMS, "sample-linux.tar.xz", &tar_xz(files)).unwrap();
        assert_eq!(
            state(t.path(), "1.0.0")["release_files"],
            json!(["lib/part", "recomplauncher.json"])
        );
    }
}

#[test]
fn a_release_with_only_an_unreadable_format_has_no_package() {
    for asset in ["Sample-aarch64.AppImage", "sample-linux-x64.7z"] {
        let t = tempfile::tempdir().unwrap();
        let error = install(t.path(), PROGRAMS, asset, b"x").unwrap_err();
        assert!(error.downcast_ref::<NoPackage>().is_some(), "{error:#}");
    }
}

#[test]
fn an_appimage_without_the_file_uses_the_inspected_one() {
    let t = tempfile::tempdir().unwrap();
    let image = appimage(|tree| add(tree, "AppRun", b"run", 0o755));
    let mut installer = installer(t.path(), "1.0.0", PROGRAMS, "Sample.AppImage", &image);
    let inspected = installer.prepare(URL).unwrap();
    // Whatever the repository serves later, the inspected bytes are installed.
    installer.fetch.0.retain(|url, _| url.ends_with("/asset"));
    let version = installer.install(&inspected).unwrap();
    for file in [
        t.path().join("games/sample/recomplauncher.json"),
        version.join("recomplauncher.json"),
    ] {
        assert_eq!(fs::read_to_string(file).unwrap(), PROGRAMS);
    }
    assert_eq!(
        state(t.path(), "1.0.0")["release_files"],
        json!(["AppDir/AppRun", "recomplauncher.json"])
    );
}

#[test]
fn a_changed_file_in_an_appimage_is_refused() {
    let image = |launcher: &'static str| {
        appimage(|tree| {
            add(tree, "AppRun", b"run", 0o755);
            add(tree, "recomplauncher.json", launcher.as_bytes(), 0o644);
        })
    };
    let t = tempfile::tempdir().unwrap();
    let error = install(t.path(), PROGRAMS, "Sample.AppImage", &image(OTHER)).unwrap_err();
    assert!(
        error.downcast_ref::<RecompFileChanged>().is_some(),
        "{error:#}"
    );
    assert!(!t.path().join("games/sample").exists());
    install(t.path(), PROGRAMS, "Sample.AppImage", &image(PROGRAMS)).unwrap();

    // The file at the release root comes first.
    let t = tempfile::tempdir().unwrap();
    let bytes = zip(&[
        ("recomplauncher.json", PROGRAMS.as_bytes()),
        ("Sample.AppImage", &image(OTHER)),
    ]);
    install(t.path(), PROGRAMS, "sample-linux.zip", &bytes).unwrap();
}

#[test]
fn an_appimage_in_an_archive_replaces_the_file() {
    const LISTED: &str =
        r#"{"format":1,"name":"Sample","start":{"program":["Sample.AppImage","Sample"]}}"#;
    let image = appimage(|tree| add(tree, "AppRun", b"run", 0o755));
    let t = tempfile::tempdir().unwrap();
    let bytes = zip(&[
        ("Some Game/recomplauncher.json", LISTED.as_bytes()),
        ("Some Game/Sample-launcher.AppImage", &image),
        ("Some Game/note", b"text"),
    ]);
    install(t.path(), LISTED, "sample-linux.zip", &bytes).unwrap();
    let game = t.path().join("games/sample");
    assert_eq!(fs::read(game.join("AppDir/AppRun")).unwrap(), b"run");
    assert!(game.join("note").is_file());
    assert!(!game.join("Sample-launcher.AppImage").exists());
    assert_eq!(
        state(t.path(), "1.0.0")["appimage"],
        "Sample-launcher.AppImage"
    );

    // One the launcher file has no use for stays a file, whatever it holds.
    let t = tempfile::tempdir().unwrap();
    let bytes = zip(&[
        ("recomplauncher.json", PROGRAMS.as_bytes()),
        ("Tool.AppImage", b"not an image"),
    ]);
    install(t.path(), PROGRAMS, "sample-linux.zip", &bytes).unwrap();
    let game = t.path().join("games/sample");
    assert_eq!(
        fs::read(game.join("Tool.AppImage")).unwrap(),
        b"not an image"
    );
    assert!(!game.join("AppDir").exists());
    assert_eq!(state(t.path(), "1.0.0")["appimage"], Value::Null);

    let t = tempfile::tempdir().unwrap();
    let bytes = zip(&[("Sample.AppImage", b"not an image")]);
    let error = install(t.path(), PROGRAMS, "sample-linux.zip", &bytes).unwrap_err();
    assert_eq!(
        error.downcast_ref::<PackageRefused>(),
        Some(&PackageRefused::AppImage),
        "{error:#}"
    );
    assert!(!t.path().join("games/sample.staging").exists());
}

#[test]
fn an_appimage_shares_the_size_limit_of_its_archive() {
    let image = appimage(|tree| add(tree, "AppRun", &[7; 100], 0o755));
    for (room, fits) in [(100, true), (99, false)] {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("Sample.AppImage"), &image).unwrap();
        // What the archive held besides the image leaves `room` bytes.
        let unpacked = MAX_UNPACKED - room + image.len() as u64;
        let result = unpack_top_appimage(t.path(), unpacked, &|| Ok(()));
        match result {
            Ok(done) => assert!(fits && done.is_some(), "{room}"),
            Err(error) => {
                assert!(!fits, "{error:#}");
                assert!(format!("{error:#}").contains("too large"), "{error:#}");
            }
        }
    }
}

#[test]
fn an_archive_link_to_the_unpacked_appimage_is_refused() {
    let image = appimage(|tree| add(tree, "AppRun", b"run", 0o755));
    let t = tempfile::tempdir().unwrap();
    let bytes = tar_xz(&[("Sample.AppImage", &image), ("play@", b"Sample.AppImage")]);
    let error = install(t.path(), PROGRAMS, "sample-linux.tar.xz", &bytes).unwrap_err();
    assert_eq!(
        error.downcast_ref::<PackageRefused>(),
        Some(&PackageRefused::Archive),
        "{error:#}"
    );
    assert!(!t.path().join("games/sample").exists());
}

#[test]
fn a_left_out_link_the_recomp_needs_refuses_the_appimage() {
    let try_link = |launcher: &str, path: &'static str| {
        let image = appimage(|tree| {
            if path != "AppRun" {
                add(tree, "AppRun", b"run", 0o755);
            }
            add(tree, "usr/file", b"x", 0o644);
            tree.push_symlink("usr", "current", Default::default())
                .unwrap();
            tree.push_symlink("missing", path, Default::default())
                .unwrap();
        });
        let t = tempfile::tempdir().unwrap();
        install(t.path(), launcher, "Sample.AppImage", &image).map(|_| ())
    };
    let file = |program: &str, done: &str| {
        json!({
            "format": 1,
            "name": "Sample",
            "inputs": [{"id": "game", "label": "Game", "check": {"file": "usr/spare"}}],
            "prepare": {"program": ["Sample.AppImage"], "done": [done]},
            "start": {"program": [program]}
        })
        .to_string()
    };
    let argument = |text: &str| {
        json!({
            "format": 1,
            "name": "Sample",
            "start": {"program": ["Sample.AppImage"], "args": [text]}
        })
        .to_string()
    };
    let plain = file("Sample.AppImage", "{data}/done");
    // Nothing needs it: an input's file is looked for in the owner's file.
    try_link(&plain, "usr/spare").unwrap();
    // The data folder is not in the image.
    try_link(&argument("--out={data}/usr/spare"), "usr/spare").unwrap();
    for (launcher, path) in [
        (&plain, "AppRun"),
        (&plain, "recomplauncher.json"),
        (&file("usr/bin", "{data}/done"), "usr/bin"),
        // Through a link that stays, and through the one that goes.
        (&file("current/bin", "{data}/done"), "usr/bin"),
        (&file("usr/bin/deep/game", "{data}/done"), "usr/bin"),
        (
            &file("Sample.AppImage", "{install}/AppDir/usr/built"),
            "usr/built",
        ),
        (&argument("--out={install}/usr/built"), "usr/built"),
        (
            &argument("--from={install}/usr/file,{install}/AppDir/usr/built,x"),
            "usr/built",
        ),
    ] {
        let error = try_link(launcher, path).unwrap_err();
        assert_eq!(
            error.downcast_ref::<PackageRefused>(),
            Some(&PackageRefused::AppImage),
            "{path}: {error:#}"
        );
    }
}

#[test]
fn a_name_without_its_version_drops_only_that() {
    for (asset, version, short) in [
        (
            "Sample-0.1.2-Linux-x64.AppImage",
            "0.1.2",
            Some("Sample-Linux-x64.AppImage"),
        ),
        ("Sample_v1.0.AppImage", "1.0", Some("Sample.AppImage")),
        ("Sample-1.0.1.AppImage", "1.0", None),
        ("Sample-21.0.AppImage", "1.0", None),
        ("Sample.AppImage", "1.0", None),
    ] {
        assert_eq!(without_version(asset, version).as_deref(), short, "{asset}");
    }
}

#[test]
fn an_appimage_may_only_name_itself_in_its_own_file() {
    const ASSET: &str = "Sample-1.0.0-Linux-x64.AppImage";
    let shown = json!({
        "format": 1,
        "name": "Sample",
        "inputs": [{"id": "game", "label": "Game", "formats": [{"type": "file"}]}],
        "prepare": {
            "program": ["recomplauncher.cmd", "recomplauncher.sh"],
            "args": ["--setup"],
            "env": {"MODE": "setup"},
            "done": ["{data}/done"],
            "label": "Builds the game and downloads the build tools",
            "options": [{
                "id": "hd",
                "label": "HD",
                "args": ["--hd"],
                "license": {"name": "Sample", "url": "https://example.org/licence"}
            }]
        },
        "start": {
            "program": ["recomplauncher.cmd", "recomplauncher.sh"],
            "args": ["--play"],
            "env": {"MODE": "play"}
        },
        "settings": [{
            "id": "view",
            "label": "View",
            "in": "args",
            "choices": [{"label": "Wide", "args": ["--wide"]}]
        }],
        "saves": ["{data}/saves"]
    });
    let installed = |own: &Value| -> Result<Value> {
        let text = own.to_string();
        let image = appimage(|tree| {
            add(tree, "AppRun", b"run", 0o755);
            add(tree, "Other.AppImage", b"other", 0o755);
            add(tree, "recomplauncher.sh", b"script", 0o755);
            add(tree, "recomplauncher.json", text.as_bytes(), 0o644);
        });
        let t = tempfile::tempdir().unwrap();
        let version = install(t.path(), &shown.to_string(), ASSET, &image)?;
        assert_eq!(state(t.path(), "1.0.0")["appimage"], ASSET);
        Ok(serde_json::from_slice(&fs::read(
            version.join("recomplauncher.json"),
        )?)?)
    };
    let named = |name: &str| {
        let mut own = shown.clone();
        own["prepare"]["program"] = json!([name]);
        own["start"]["program"] = json!(["recomplauncher.cmd", name]);
        own
    };

    // The installed file names the asset whichever way the image did.
    let mut expected = shown.clone();
    expected["prepare"]["program"] = json!([ASSET]);
    expected["start"]["program"] = json!([ASSET]);
    for name in [ASSET, "Sample-Linux-x64.AppImage"] {
        assert_eq!(installed(&named(name)).unwrap(), expected, "{name}");
    }
    let mut own = named(ASSET);
    own["start"]["program"] = json!(["recomplauncher.sh", ASSET]);
    assert_eq!(installed(&own).unwrap(), expected);
    assert_eq!(installed(&shown).unwrap(), shown);

    // What does not decide a run may differ, and the image's own is used.
    for renamed in [false, true] {
        let mut own = if renamed { named(ASSET) } else { shown.clone() };
        let mut expected = if renamed {
            expected.clone()
        } else {
            shown.clone()
        };
        for file in [&mut own, &mut expected] {
            file["name"] = json!("Sample Two");
            file["saves"] = json!(["{data}/other"]);
            file["prepare"]["label"] = json!("Builds the game; nothing is downloaded");
        }
        assert_eq!(installed(&own).unwrap(), expected);
    }

    let refused = |own: &Value, what: &str| {
        let error = installed(own).unwrap_err();
        assert!(error.is::<RecompFileChanged>(), "{what}: {error:#}");
    };
    for name in [
        "Other.AppImage",
        "AppDir/Other.AppImage",
        "usr/Sample-1.0.0-Linux-x64.AppImage",
        "sample-1.0.0-linux-x64.appimage",
        "Sample.AppImage",
        "other.sh",
    ] {
        refused(&named(name), name);
    }
    let changes: [(&str, Value); 16] = [
        ("/start/args", json!(["--play", "--more"])),
        ("/prepare/args", json!([])),
        ("/start/env", json!({"MODE": "play", "LD_PRELOAD": "x"})),
        ("/prepare/env/MODE", json!("other")),
        ("/prepare/done", json!(["{data}/other"])),
        ("/prepare/options/0/args", json!(["--other"])),
        ("/prepare/env", json!({})),
        ("/prepare/options/0/label", json!("Other")),
        ("/prepare/options/0/license/name", json!("Other")),
        ("/prepare/unknown", json!(true)),
        // The reader would drop the whole step.
        ("/prepare/label", json!(5)),
        ("/inputs/0/optional", json!(true)),
        ("/settings/0/choices/0/args", json!(["--other"])),
        ("/settings/0/label", json!("Other")),
        ("/inputs/0/formats/0/type", json!("folder")),
        ("/start/program", json!([ASSET, "Other.AppImage"])),
    ];
    for (at, value) in changes {
        let mut own = named(ASSET);
        // The one label that may differ does not carry another change along.
        own["prepare"]["label"] = json!("Other setup");
        match own.pointer_mut(at) {
            Some(place) => *place = value,
            None => {
                let (parent, key) = at.rsplit_once('/').unwrap();
                own.pointer_mut(parent).unwrap()[key] = value;
            }
        }
        refused(&own, at);
    }
    // Those sections are compared even when the programs are the same.
    let mut own = shown.clone();
    own["start"]["env"]["MODE"] = json!("other");
    refused(&own, "environment only");
}

/// A yes is for one file: the same change in another file, or a hash of something else, is asked
/// about again. Nothing of the release stays until then.
#[test]
fn a_changed_file_installs_after_a_yes_for_exactly_that_file() {
    let own = PROGRAMS.replace("Sample\"]", "Sample\", \"new\"]");
    assert_ne!(own, PROGRAMS);
    let bytes = zip(&[("recomplauncher.json", own.as_bytes()), ("Sample", b"game")]);
    let t = tempfile::tempdir().unwrap();
    let mut installer = installer(t.path(), "1.0.0", PROGRAMS, "sample-linux.zip", &bytes);
    let summary = installer.prepare(URL).unwrap();
    let asked = |installer: &Installer<Forged>| {
        let error = installer.install(&summary).unwrap_err();
        assert!(!t.path().join("games/sample").exists());
        assert!(!t.path().join("games/sample.staging").exists());
        assert!(
            fs::read_dir(t.path().join("extensions/sample"))
                .map_or(true, |mut left| left.all(|e| !e.unwrap().path().is_dir()))
        );
        error.downcast::<RecompFileChanged>().unwrap().changes
    };
    let changes = asked(&installer).unwrap();
    assert_eq!(changes.file, file_hash(own.as_bytes()));
    assert_eq!(changes.items.len(), 1, "{changes:?}");
    for other in [
        file_hash(PROGRAMS.as_bytes()),
        file_hash(format!("{own} ").as_bytes()),
        changes.file.to_uppercase(),
        String::new(),
    ] {
        installer.recomp_accepted = Some(other);
        assert_eq!(asked(&installer).unwrap(), changes);
    }
    installer.recomp_accepted = Some(changes.file);
    let version = installer.install(&summary).unwrap();
    for file in [
        t.path().join("games/sample/recomplauncher.json"),
        version.join("recomplauncher.json"),
    ] {
        assert_eq!(fs::read_to_string(file).unwrap(), own);
    }
}

/// A release that would be refused anyway is not asked about, and neither is a file the reader
/// cannot use.
#[test]
fn only_a_release_that_can_install_lists_changes() {
    let t = tempfile::tempdir().unwrap();
    let bytes = zip(&[("recomplauncher.json", b"not json")]);
    let error = install(t.path(), PROGRAMS, "sample-linux.zip", &bytes).unwrap_err();
    assert_eq!(error.downcast::<RecompFileChanged>().unwrap().changes, None);

    let bytes = zip(&[("recomplauncher.json", OTHER.as_bytes()), ("Sample", b"x")]);
    let mut installer = installer(t.path(), "1.0.0", PROGRAMS, "sample-linux.zip", &bytes);
    let summary = installer.prepare(URL).unwrap();
    installer
        .fetch
        .0
        .insert("https://example.org/asset".into(), b"other".to_vec());
    let error = installer.install(&summary).unwrap_err();
    assert_eq!(
        error.downcast_ref::<PackageRefused>(),
        Some(&PackageRefused::Checksum),
        "{error:#}"
    );
}

/// The yes covers the image's own file, but a step that names the image still runs the asset.
#[test]
fn an_accepted_appimage_still_runs_the_asset() {
    const ASSET: &str = "Sample-1.0.0.AppImage";
    let shown = json!({"format": 1, "start": {"program": ["run.sh"], "args": ["--play"]}});
    let own = json!({
        "format": 1,
        "prepare": {"program": ["setup.sh"]},
        "start": {"program": ["Sample.AppImage", "other.sh"], "args": ["--more"]}
    });
    let image = appimage(|tree| {
        add(tree, "AppRun", b"run", 0o755);
        let text = own.to_string();
        add(tree, "recomplauncher.json", text.as_bytes(), 0o644);
    });
    let t = tempfile::tempdir().unwrap();
    let mut installer = installer(t.path(), "1.0.0", &shown.to_string(), ASSET, &image);
    let summary = installer.prepare(URL).unwrap();
    let error = installer.install(&summary).unwrap_err();
    let changes = error
        .downcast::<RecompFileChanged>()
        .unwrap()
        .changes
        .unwrap();
    // The list shows the file as shipped.
    let program = changes
        .items
        .iter()
        .find(|item| item.kind == "programs" && item.step == Some("start"))
        .unwrap();
    assert_eq!(program.new.as_deref(), Some("Sample.AppImage other.sh"));
    assert_eq!(changes.file, file_hash(own.to_string().as_bytes()));
    installer.recomp_accepted = Some(changes.file);
    let version = installer.install(&summary).unwrap();
    let installed: Value =
        serde_json::from_slice(&fs::read(version.join("recomplauncher.json")).unwrap()).unwrap();
    let mut expected = own;
    expected["start"]["program"] = json!([ASSET]);
    assert_eq!(installed, expected);
}

/// Settings, environment and required files count for an archive too.
#[test]
fn an_archive_is_compared_like_an_appimage() {
    let shown = json!({"format": 1, "prepare": {"program": ["a.sh"], "label": "One"},
        "start": {"program": ["Sample"]}});
    for (at, value, same) in [
        ("prepare/label", json!("Two"), true),
        ("start/env", json!({"LD_PRELOAD": "x.so"}), false),
        ("prepare/options", json!([{"id": "a"}]), false),
        ("prepare/program", json!(["sample-linux.zip"]), false),
    ] {
        let mut own = shown.clone();
        let (step, key) = at.split_once('/').unwrap();
        own[step][key] = value;
        let text = own.to_string();
        let bytes = zip(&[("recomplauncher.json", text.as_bytes()), ("Sample", b"x")]);
        let t = tempfile::tempdir().unwrap();
        match install(t.path(), &shown.to_string(), "sample-linux.zip", &bytes) {
            Ok(_) => assert!(same, "{at}"),
            Err(error) => assert!(!same && error.is::<RecompFileChanged>(), "{error:#}"),
        }
    }
}

#[test]
fn a_changed_old_style_input_in_an_appimage_is_refused() {
    let file = |label: &str, check: &str| {
        json!({
            "format": 1,
            "name": "Sample",
            "game": {"label": label, "check": {"file": check}},
            "start": {"program": ["Sample"]}
        })
        .to_string()
    };
    let shown = file("Game", "game.bin");
    for (own, same) in [
        (file("Game", "game.bin"), true),
        (file("Other", "game.bin"), false),
        (file("Game", "other.bin"), false),
    ] {
        let image = appimage(|tree| {
            add(tree, "AppRun", b"run", 0o755);
            add(tree, "recomplauncher.json", own.as_bytes(), 0o644);
        });
        let t = tempfile::tempdir().unwrap();
        match install(t.path(), &shown, "Sample.AppImage", &image) {
            Ok(_) => assert!(same, "{own}"),
            Err(error) => assert!(!same && error.is::<RecompFileChanged>(), "{error:#}"),
        }
    }
}

#[test]
fn names_that_cannot_be_recorded_are_refused_with_a_code() {
    let t = tempfile::tempdir().unwrap();
    let image = appimage(|tree| {
        add(tree, "AppRun", b"run", 0o755);
        let name = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"bad\xff");
        tree.push_file(
            std::io::Cursor::new(b"x".to_vec()),
            name,
            Default::default(),
        )
        .unwrap();
    });
    let error = install(t.path(), PROGRAMS, "Sample.AppImage", &image).unwrap_err();
    assert_eq!(
        error.downcast_ref::<PackageRefused>(),
        Some(&PackageRefused::AppImage),
        "{error:#}"
    );
    assert!(!t.path().join("games/sample").exists());
}

#[test]
fn an_appimage_update_keeps_game_made_files() {
    let image = |version: &'static str, only: &'static str| {
        appimage(move |tree| {
            add(tree, "AppRun", version.as_bytes(), 0o755);
            add(tree, only, version.as_bytes(), 0o644);
        })
    };
    let t = tempfile::tempdir().unwrap();
    let old = image("one", "usr/old");
    install(t.path(), PROGRAMS, "Sample-1.0.0.AppImage", &old).unwrap();
    let game = t.path().join("games/sample");
    fs::write(game.join("save"), b"save").unwrap();
    fs::write(game.join("AppDir/usr/made"), b"made").unwrap();
    fs::write(game.join("AppDir/usr/new"), b"mine").unwrap();

    let new = image("two", "usr/new");
    let mut next = installer(t.path(), "2.0.0", PROGRAMS, "Sample-2.0.0.AppImage", &new);
    // The update stops after the swap, as a crash would, and the next scan finishes it.
    next.crash_after_recomp_swap = Some(std::sync::Arc::new(|| true));
    let error = next.install(&next.prepare(URL).unwrap()).unwrap_err();
    assert!(error.downcast_ref::<UpdatePending>().is_some(), "{error:#}");
    assert!(next.finish_pending_update("sample").unwrap());

    assert_eq!(fs::read(game.join("AppDir/AppRun")).unwrap(), b"two");
    assert_eq!(fs::read(game.join("AppDir/usr/new")).unwrap(), b"two");
    assert!(!game.join("AppDir/usr/old").exists());
    assert_eq!(fs::read(game.join("save")).unwrap(), b"save");
    assert_eq!(fs::read(game.join("AppDir/usr/made")).unwrap(), b"made");
    let kept = t.path().join("games/sample.data/kept/2.0.0/AppDir/usr/new");
    assert_eq!(fs::read(kept).unwrap(), b"mine");
    assert_eq!(
        state(t.path(), "2.0.0")["appimage"],
        "Sample-2.0.0.AppImage"
    );
    assert!(
        next.rollback("sample")
            .unwrap_err()
            .downcast_ref::<RecompRollbackUnsupported>()
            .is_some()
    );
}

/// A release whose settings file and starter save are in the places the file names.
const PLAYER: &str = r#"{"format":1,"name":"Sample","start":{"program":["Sample"]},
    "config":[{"id":"main","format":"ini","file":[{"path":"{install}/portable.ini","if":"{install}/portable.txt"},"{install}/settings.ini"]}],
    "saves":["./saves","{data}/saves","{install}"]}"#;

fn player_release(version: &str, more: &[(&str, &[u8])]) -> Vec<u8> {
    let mut files: Vec<(&str, &[u8])> = vec![
        ("recomplauncher.json", PLAYER.as_bytes()),
        ("Sample", version.as_bytes()),
        ("settings.ini", version.as_bytes()),
        ("saves/profile.sav", version.as_bytes()),
        ("saves/readme.txt", version.as_bytes()),
    ];
    files.extend(more);
    zip(&files)
}

#[test]
fn an_update_leaves_the_players_settings_and_saves() {
    for crash in [false, true] {
        let t = tempfile::tempdir().unwrap();
        let old = player_release("one", &[("saves/gone.sav", b"one")]);
        install(t.path(), PLAYER, "sample-linux.zip", &old).unwrap();
        let game = t.path().join("games/sample");
        for (file, text) in [
            ("settings.ini", "volume=3"),
            ("saves/profile.sav", "hours of play"),
            ("saves/gone.sav", "more play"),
            ("saves/slot2.sav", "made by the game"),
            ("Sample", "damaged"),
        ] {
            fs::write(game.join(file), text).unwrap();
        }
        // Twice: the second update must still know which files are the player's.
        for (tag, text) in [("2.0.0", "two"), ("3.0.0", "three")] {
            let new = player_release(text, &[("saves/slot2.sav", b"starter")]);
            let mut next = installer(t.path(), tag, PLAYER, "sample-linux.zip", &new);
            next.crash_after_recomp_swap = crash.then(|| {
                let stop: std::sync::Arc<dyn Fn() -> bool + Send + Sync> =
                    std::sync::Arc::new(|| true);
                stop
            });
            let done = next.install(&next.prepare(URL).unwrap());
            assert_eq!(done.is_err(), crash);
            if crash {
                assert!(next.finish_pending_update("sample").unwrap());
            }
            for (file, now) in [
                ("settings.ini", "volume=3"),
                ("saves/profile.sav", "hours of play"),
                ("saves/gone.sav", "more play"),
                ("saves/slot2.sav", "made by the game"),
                // Untouched since it was shipped, and the program: the new release's.
                ("saves/readme.txt", text),
                ("Sample", text),
            ] {
                assert_eq!(fs::read_to_string(game.join(file)).unwrap(), now, "{file}");
            }
        }
        assert!(!t.path().join("games/sample.data/kept").exists());
    }
}

#[test]
fn an_update_from_a_version_without_hashes_keeps_a_copy() {
    let t = tempfile::tempdir().unwrap();
    let old = player_release("one", &[("saves/gone.sav", b"one")]);
    install(t.path(), PLAYER, "sample-linux.zip", &old).unwrap();
    let file = t.path().join("extensions/sample/1.0.0/reader-state.json");
    let mut before = read_state_value(&file).unwrap();
    before
        .as_object_mut()
        .unwrap()
        .remove("player_files")
        .unwrap();
    fs::write(&file, before.to_string()).unwrap();
    let game = t.path().join("games/sample");
    fs::write(game.join("saves/profile.sav"), "hours of play").unwrap();
    fs::write(game.join("saves/gone.sav"), "more play").unwrap();

    let new = player_release("two", &[]);
    let next = installer(t.path(), "2.0.0", PLAYER, "sample-linux.zip", &new);
    next.install(&next.prepare(URL).unwrap()).unwrap();
    let read = |path: &str| fs::read_to_string(t.path().join("games").join(path)).unwrap();
    assert_eq!(
        read("sample.data/kept/2.0.0/saves/profile.sav"),
        "hours of play"
    );
    assert_eq!(read("sample/saves/profile.sav"), "two");
    assert_eq!(read("sample/saves/gone.sav"), "more play");

    // The same update again (the first ended before it was recorded): the kept file stays.
    fs::write(t.path().join("extensions/sample/.current"), "1.0.0").unwrap();
    fs::remove_dir_all(t.path().join("extensions/sample/2.0.0")).unwrap();
    next.install(&next.prepare(URL).unwrap()).unwrap();
    assert_eq!(
        read("sample.data/kept/2.0.0/saves/profile.sav"),
        "hours of play"
    );
    assert_eq!(read("sample.data/kept/2.0.0-2/saves/profile.sav"), "two");
}

#[test]
fn only_places_inside_the_game_folder_are_the_players() {
    let places = player_places(PLAYER.as_bytes());
    let expected = ["saves", "portable.ini", "settings.ini"].map(PathBuf::from);
    assert_eq!(places, expected);
    for path in [
        "{install}/",
        "{install}/*",
        ".",
        "",
        "../up",
        "/etc",
        "recompdata/x",
        "{game}/x",
    ] {
        let file = json!({"format": 1, "saves": [path]}).to_string();
        assert!(player_places(file.as_bytes()).is_empty(), "{path}");
    }
    // Both as the reader resolves them.
    for (text, path) in [
        ("{install}//x", "x"),
        ("{install}/recompdata/x", "recompdata/x"),
    ] {
        assert_eq!(install_relative(text), Some(path.into()));
    }
    for (rel, place, inside) in [
        ("saves/a.sav", "saves", true),
        ("saves2/a.sav", "saves", false),
        ("saves/a.sav", "saves/*.sav", true),
        ("saves/a.txt", "saves/*.sav", false),
        ("a.sav", "*.sav", true),
        ("saves/a.sav", "*.sav", false),
        ("slot1/a.sav", "slot*", true),
        ("saves", "saves/a.sav", false),
    ] {
        assert_eq!(
            at_place(Path::new(rel), Path::new(place)),
            inside,
            "{rel} {place}"
        );
    }
}

#[test]
fn every_link_to_a_program_comes_from_the_release() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    fs::create_dir_all(root.join("tools/bin")).unwrap();
    fs::write(root.join("tools/bin/real"), "x").unwrap();
    for (link, to) in [
        ("Sample", "tools/a"),
        ("tools/a", "./shared/real"),
        ("tools/shared", "bin"),
    ] {
        std::os::unix::fs::symlink(to, root.join(link)).unwrap();
    }
    let programs = RecompPrograms {
        prepare: vec!["{install}/recompdata/setup".into()],
        start: vec!["{install}//Sample".into()],
    };
    let only = release_only(root, &programs);
    for path in [
        "recomplauncher.json",
        "AppDir/AppRun",
        "recompdata/setup",
        "Sample",
        "tools/a",
        "tools/bin/real",
    ] {
        assert!(only.contains(&path.into()), "{path}: {only:?}");
    }
}

/// The owner accepts the release's recomplauncher.json and the programs it names: an
/// update never leaves an older one of them, even when the file calls them settings or saves.
#[test]
fn an_update_always_takes_the_accepted_file_and_its_programs() {
    let file = |step: &str| {
        json!({
            "format": 1,
            "name": "Sample",
            "prepare": {"program": ["{install}/tools/setup.sh"]},
            "start": {"program": ["./Sample"], "args": [step]},
            "config": [{"id": "a", "format": "ini", "file": "recomplauncher.json"}],
            "saves": ["Sample", "tools", "settings.ini"]
        })
        .to_string()
    };
    let release = |file: &str, text: &str| {
        zip(&[
            ("recomplauncher.json", file.as_bytes()),
            ("Sample", text.as_bytes()),
            ("tools/setup.sh", text.as_bytes()),
            ("settings.ini", text.as_bytes()),
        ])
    };
    let t = tempfile::tempdir().unwrap();
    let old = file("one");
    install(t.path(), &old, "sample-linux.zip", &release(&old, "one")).unwrap();
    let game = t.path().join("games/sample");
    let changed = [
        "recomplauncher.json",
        "Sample",
        "tools/setup.sh",
        "settings.ini",
    ];
    for path in changed {
        fs::write(game.join(path), "changed by hand").unwrap();
    }
    let new = file("two");
    let bytes = release(&new, "two");
    let next = installer(t.path(), "2.0.0", &new, "sample-linux.zip", &bytes);
    let version = next.install(&next.prepare(URL).unwrap()).unwrap();
    let read = |path: PathBuf| fs::read_to_string(path).unwrap();
    assert_eq!(read(game.join("recomplauncher.json")), new);
    assert_eq!(read(version.join("recomplauncher.json")), new);
    assert_eq!(read(game.join("Sample")), "two");
    assert_eq!(read(game.join("tools/setup.sh")), "two");
    assert_eq!(read(game.join("settings.ini")), "changed by hand");
}

/// An update whose programs were not shown: other programs than the installed version's are
/// asked about against its file, a changed variable against the project's, and else nothing.
#[test]
fn unseen_programs_are_compared_with_the_installed_version() {
    let shown = json!({"format": 1, "start": {"program": ["run.sh"]}});
    let release = |version: &str, own: Value, dir: &Path| {
        let image = appimage(|tree| {
            add(tree, "AppRun", b"run", 0o755);
            let text = own.to_string();
            add(tree, "recomplauncher.json", text.as_bytes(), 0o644);
        });
        let asset = format!("Sample-{version}.AppImage");
        installer(dir, version, &shown.to_string(), &asset, &image)
    };
    let own = |program: &str| json!({"format": 1, "start": {"program": [program]}});
    let mut preload = own("Sample.AppImage");
    preload["start"]["env"] = json!({"LD_PRELOAD": "x.so"});
    for (next, against) in [
        (own("Sample.AppImage"), None),
        (own("Sample-2.0.0.AppImage"), None),
        (preload, Some("shown")),
        (own("other.sh"), Some("installed")),
    ] {
        let t = tempfile::tempdir().unwrap();
        let first = release("1.0.0", own("Sample.AppImage"), t.path());
        first.install(&first.prepare(URL).unwrap()).unwrap();
        let mut update = release("2.0.0", next, t.path());
        update.recomp_unseen = true;
        let result = update.install(&update.prepare(URL).unwrap());
        let Some(against) = against else {
            result.unwrap();
            continue;
        };
        let error = result.unwrap_err();
        let changes = error.downcast::<RecompFileChanged>().unwrap().changes;
        assert_eq!(changes.unwrap().against, against);
    }
}

/// Without a readable installed file there is nothing to compare with.
#[test]
fn unseen_programs_need_the_installed_file() {
    let t = tempfile::tempdir().unwrap();
    let bytes = zip(&[
        ("recomplauncher.json", PROGRAMS.as_bytes()),
        ("Sample", b"x"),
    ]);
    install(t.path(), PROGRAMS, "sample-linux.zip", &bytes).unwrap();
    let mut update = installer(t.path(), "2.0.0", PROGRAMS, "sample-linux.zip", &bytes);
    update.recomp_unseen = true;
    let summary = update.prepare(URL).unwrap();
    let file = t.path().join("extensions/sample/1.0.0/recomplauncher.json");
    fs::write(&file, "broken").unwrap();
    let error = update.install(&summary).unwrap_err();
    assert!(error.is::<crate::agreed::ReleaseChanged>(), "{error:#}");
    fs::write(&file, PROGRAMS).unwrap();
    update.install(&summary).unwrap();
}

/// What a player left: changed settings, saves, a build, and a shipped file no place names.
fn played(dir: &Path) -> Vec<(PathBuf, &'static str)> {
    let files = [
        ("sample/settings.ini", "volume=3"),
        ("sample/saves/profile.sav", "hours of play"),
        ("sample/saves/slot2.sav", "made by the game"),
        ("sample/builds/default/done.json", "{}"),
        ("sample.data/home/save.bin", "more play"),
    ];
    let files = files.map(|(file, text)| (dir.join("games").join(file), text));
    for (path, text) in &files {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    files.to_vec()
}

fn assert_played(files: &[(PathBuf, &str)]) {
    for (path, text) in files {
        assert_eq!(&fs::read_to_string(path).unwrap(), text, "{path:?}");
    }
}

#[test]
fn a_removed_recomp_installs_again_over_its_saves_and_build() {
    for (delete_data, tag) in [(false, "1.0.0"), (true, "1.0.0"), (false, "2.0.0")] {
        let t = tempfile::tempdir().unwrap();
        let old = player_release("one", &[("notes.txt", b"one"), ("lib.so", b"lib")]);
        install(t.path(), PLAYER, "sample-linux.zip", &old).unwrap();
        let game = t.path().join("games/sample");
        let files = played(t.path());
        fs::write(game.join("notes.txt"), "written by the player").unwrap();
        fs::write(game.join("Sample"), "damaged").unwrap();
        let text = if tag == "1.0.0" { "one" } else { "two" };
        let new = player_release(text, &[("notes.txt", b"new"), ("lib.so", b"lib")]);
        let next = installer(t.path(), tag, PLAYER, "sample-linux.zip", &new);
        next.remove("sample", delete_data).unwrap();
        next.install(&next.prepare(URL).unwrap()).unwrap();

        assert_played(&files);
        let read = |path: &str| fs::read_to_string(t.path().join("games").join(path)).unwrap();
        // The program is the release's, without a copy; what may be the player's has one.
        assert_eq!(read("sample/Sample"), text);
        assert_eq!(read("sample/notes.txt"), "new");
        let kept = t.path().join(format!("games/sample.data/kept/{tag}"));
        assert_eq!(
            fs::read_to_string(kept.join("notes.txt")).unwrap(),
            "written by the player"
        );
        let copies = release_tree::collect_release_files(&kept).unwrap();
        assert_eq!(copies, ["notes.txt"]);
        // Other release files than the build was made with.
        assert_eq!(state(t.path(), tag)["stale"], true);
        for gone in ["sample.staging", "sample.previous-release"] {
            assert!(!t.path().join("games").join(gone).exists(), "{gone}");
        }
        assert!(!crate::recomp_reinstall::pending(
            &t.path().join("extensions/sample")
        ));
    }
}

/// The owner's case: removed and installed again, nothing lost and nothing to ask.
#[test]
fn the_same_release_again_changes_no_file_and_keeps_the_build_current() {
    use std::os::unix::fs::MetadataExt;
    for save in [true, false] {
        let t = tempfile::tempdir().unwrap();
        let bytes = player_release("one", &[]);
        install(t.path(), PLAYER, "sample-linux.zip", &bytes).unwrap();
        let files = if save { played(t.path()) } else { vec![] };
        let program = t.path().join("games/sample/Sample");
        let inode = fs::metadata(&program).unwrap().ino();
        let again = installer(t.path(), "1.0.0", PLAYER, "sample-linux.zip", &bytes);
        again.remove("sample", false).unwrap();
        again.install(&again.prepare(URL).unwrap()).unwrap();
        assert_played(&files);
        assert_eq!(fs::metadata(&program).unwrap().ino(), inode);
        assert!(!t.path().join("games/sample.data/kept").exists());
        assert_eq!(state(t.path(), "1.0.0")["stale"], false);
        // It is installed like any other: an update still knows what is the player's.
        let new = player_release("two", &[]);
        let next = installer(t.path(), "2.0.0", PLAYER, "sample-linux.zip", &new);
        next.install(&next.prepare(URL).unwrap()).unwrap();
        assert_played(&files);
        assert_eq!(fs::read_to_string(&program).unwrap(), "two");
    }
}

#[test]
fn a_stopped_reinstall_is_undone_and_can_be_tried_again() {
    let t = tempfile::tempdir().unwrap();
    let old = player_release("one", &[("notes.txt", b"one")]);
    install(t.path(), PLAYER, "sample-linux.zip", &old).unwrap();
    let files = played(t.path());
    let game = t.path().join("games/sample");
    fs::write(game.join("notes.txt"), "written by the player").unwrap();
    let all = || {
        let files = release_tree::collect_release_files(&t.path().join("games")).unwrap();
        let read = |rel: String| (fs::read(t.path().join("games").join(&rel)).unwrap(), rel);
        files.into_iter().map(read).collect::<Vec<_>>()
    };
    let before = all();
    let new = player_release("two", &[("notes.txt", b"two"), ("added.txt", b"two")]);
    let mut next = installer(t.path(), "2.0.0", PLAYER, "sample-linux.zip", &new);
    next.remove("sample", false).unwrap();
    // As a crash would, with every release file moved in and the version not recorded.
    next.crash_after_recomp_swap = Some(std::sync::Arc::new(|| true));
    assert!(next.install(&next.prepare(URL).unwrap()).is_err());
    assert_eq!(fs::read_to_string(game.join("Sample")).unwrap(), "two");
    assert!(!next.finish_pending_update("sample").unwrap());
    assert_eq!(all(), before);

    // Stopped again, and this time installed again without a scan between.
    assert!(next.install(&next.prepare(URL).unwrap()).is_err());
    next.crash_after_recomp_swap = None;
    next.install(&next.prepare(URL).unwrap()).unwrap();
    assert_played(&files);
    let kept = t.path().join("games/sample.data/kept/2.0.0/notes.txt");
    assert_eq!(fs::read_to_string(kept).unwrap(), "written by the player");
}

/// Refused before a file moves: another repository's folder, a link on the way to a release file,
/// and a folder in the place of one.
#[test]
fn a_reinstall_that_cannot_be_safe_changes_nothing() {
    for case in ["marker", "link", "folder"] {
        let t = tempfile::tempdir().unwrap();
        let bytes = player_release("one", &[("lib/a.so", b"one")]);
        install(t.path(), PLAYER, "sample-linux.zip", &bytes).unwrap();
        let game = t.path().join("games/sample");
        let files = played(t.path());
        let outside = t.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("a.so"), "not ours").unwrap();
        fs::write(game.join("Sample"), "as it was").unwrap();
        match case {
            "marker" => fs::write(game.join(MARKER), "github.com/other/sample").unwrap(),
            "link" => {
                fs::remove_dir_all(game.join("lib")).unwrap();
                std::os::unix::fs::symlink(&outside, game.join("lib")).unwrap();
            }
            _ => {
                fs::remove_file(game.join("lib/a.so")).unwrap();
                fs::create_dir(game.join("lib/a.so")).unwrap();
            }
        }
        let again = installer(t.path(), "1.0.0", PLAYER, "sample-linux.zip", &bytes);
        again.remove("sample", false).unwrap();
        let error = again.install(&again.prepare(URL).unwrap()).unwrap_err();
        assert_eq!(
            error.is::<RecompFolderTaken>(),
            case == "marker",
            "{error:#}"
        );
        assert_played(&files);
        assert_eq!(
            fs::read_to_string(game.join("Sample")).unwrap(),
            "as it was"
        );
        assert_eq!(
            fs::read_to_string(outside.join("a.so")).unwrap(),
            "not ours"
        );
        assert!(!t.path().join("games/sample.staging").exists());
    }
}
