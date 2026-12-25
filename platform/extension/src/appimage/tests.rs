use super::*;
use backhand::{FilesystemWriter, NodeHeader};
use std::io::{Cursor, Write};

const LIMIT: u64 = 64 << 20;

/// Writes one compression for the fixtures; `Uncompressed` leaves every table readable.
struct Pack(Compressor);
static GZIP: Pack = Pack(Compressor::Gzip);
static XZ: Pack = Pack(Compressor::Xz);
static ZSTD: Pack = Pack(Compressor::Zstd);
static PLAIN: Pack = Pack(Compressor::Uncompressed);

impl CompressionAction for Pack {
    type Error = BackhandError;
    type Compressor = Compressor;
    type FilesystemCompressor = FilesystemCompressor;
    type SuperBlock = SuperBlock;

    fn decompress(&self, _: &[u8], _: &mut Vec<u8>, _: Compressor) -> Result<(), BackhandError> {
        unreachable!("fixtures are only written")
    }

    fn compress(
        &self,
        bytes: &[u8],
        _: FilesystemCompressor,
        _: u32,
    ) -> Result<Vec<u8>, BackhandError> {
        Ok(match self.0 {
            Compressor::Gzip => {
                let mut out =
                    flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
                out.write_all(bytes)?;
                out.finish()?
            }
            Compressor::Xz => {
                let mut out = xz2::write::XzEncoder::new(Vec::new(), 1);
                out.write_all(bytes)?;
                out.finish()?
            }
            Compressor::Zstd => zstd::stream::encode_all(bytes, 1)?,
            // Longer than the input, so the writer stores the input itself.
            _ => vec![0; bytes.len() + 1],
        })
    }
}

type Tree = FilesystemWriter<'static, 'static, 'static>;

fn mode(mode: u16) -> NodeHeader {
    NodeHeader::new(mode, 0, 0, 0)
}

pub(crate) fn add(tree: &mut Tree, path: &str, content: &[u8], permissions: u16) {
    if let Some(parent) = Path::new(path).parent() {
        tree.push_dir_all(parent, mode(0o755)).unwrap();
    }
    tree.push_file(Cursor::new(content.to_vec()), path, mode(permissions))
        .unwrap();
}

/// The runtime part: an ELF header, one section header and that section's 100 bytes.
fn elf() -> Vec<u8> {
    let mut elf = vec![0u8; 228];
    elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
    elf[8..11].copy_from_slice(b"AI\x02");
    elf[0x28..0x30].copy_from_slice(&64u64.to_le_bytes());
    elf[0x3a..0x3c].copy_from_slice(&64u16.to_le_bytes());
    elf[0x3c..0x3e].copy_from_slice(&1u16.to_le_bytes());
    elf[64 + 0x18..64 + 0x20].copy_from_slice(&128u64.to_le_bytes());
    elf[64 + 0x20..64 + 0x28].copy_from_slice(&100u64.to_le_bytes());
    elf
}

fn pack(pack: &'static Pack, build: impl FnOnce(&mut Tree)) -> Vec<u8> {
    let mut tree = Tree::default();
    tree.set_kind(Kind::new_v4(pack));
    let id = match pack.0 {
        Compressor::Uncompressed => Compressor::Gzip,
        id => id,
    };
    tree.set_compressor(FilesystemCompressor::new(id, None).unwrap());
    tree.set_no_padding();
    build(&mut tree);
    let mut out = Cursor::new(Vec::new());
    tree.write(&mut out).unwrap();
    [elf(), out.into_inner()].concat()
}

pub(crate) fn appimage(build: impl FnOnce(&mut Tree)) -> Vec<u8> {
    pack(&ZSTD, build)
}

/// An image that records being run, here or from the unpacked tree.
fn sample(proof: &Path) -> impl FnOnce(&mut Tree) {
    let run = format!("#!/bin/sh\ntouch {}\n", proof.display());
    move |tree| {
        add(tree, "usr/bin/game", run.as_bytes(), 0o6755);
        add(tree, "usr/share/data.txt", b"data", 0o644);
        add(tree, "empty", b"", 0o644);
        tree.push_dir("usr/hollow", mode(0o755)).unwrap();
        tree.push_symlink("usr/bin/game", "AppRun", mode(0o777))
            .unwrap();
    }
}

fn try_unpack(bytes: &[u8], limit: u64) -> (tempfile::TempDir, Result<LeftOut>) {
    try_within(bytes, limit, LIMITS)
}

fn try_within(bytes: &[u8], limit: u64, limits: Limits) -> (tempfile::TempDir, Result<LeftOut>) {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("image");
    fs::write(&image, bytes).unwrap();
    let result = unpack_within(&image, &dir.path().join("out"), limit, limits, &|| Ok(()));
    (dir, result)
}

#[track_caller]
fn refused(bytes: &[u8], limit: u64, why: &str) {
    refused_within(bytes, limit, LIMITS, why);
}

#[track_caller]
fn refused_within(bytes: &[u8], limit: u64, limits: Limits, why: &str) {
    let (dir, result) = try_within(bytes, limit, limits);
    let Err(error) = result else {
        panic!("{why}: was unpacked");
    };
    assert!(
        error.downcast_ref::<PackageRefused>() == Some(&PackageRefused::AppImage),
        "{why}: {error:#}"
    );
    assert!(format!("{error:#}").contains(why), "{why}: {error:#}");
    let mut names: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    names.sort();
    assert_eq!(names, ["image", "out"], "{why} wrote outside its folder");
}

#[test]
fn an_appimage_unpacks_without_running() {
    for kind in [&GZIP, &XZ, &ZSTD, &PLAIN] {
        let proof = tempfile::tempdir().unwrap();
        let ran = proof.path().join("ran");
        let (dir, result) = try_unpack(&pack(kind, sample(&ran)), LIMIT);
        result.unwrap_or_else(|e| panic!("{:?}: {e:#}", kind.0));
        let out = dir.path().join("out");
        let game = fs::metadata(out.join("usr/bin/game")).unwrap();
        assert_eq!(game.permissions().mode() & 0o7777, 0o755, "setuid is gone");
        assert_eq!(fs::read(out.join("usr/share/data.txt")).unwrap(), b"data");
        assert_eq!(fs::read(out.join("empty")).unwrap(), b"");
        assert!(out.join("usr/hollow").is_dir());
        assert_eq!(
            fs::read_link(out.join("AppRun")).unwrap(),
            Path::new("usr/bin/game")
        );
        assert!(!ran.exists(), "something from the image ran");
    }
}

#[test]
fn blocks_that_fill_exactly_unpack() {
    // Tables over many 8 KiB blocks, whole 128 KiB data blocks, a hole and shared fragments.
    let whole: Vec<u8> = (0..256 * 1024u32).map(|i| (i / 7) as u8).collect();
    for kind in [&GZIP, &XZ, &ZSTD] {
        let bytes = pack(kind, |tree| {
            add(tree, "whole", &whole, 0o644);
            add(tree, "hole", &vec![0; 300_000], 0o644);
            for i in 0..2000 {
                add(
                    tree,
                    &format!("many/file-{i:05}"),
                    i.to_string().as_bytes(),
                    0o644,
                );
            }
        });
        let (dir, result) = try_unpack(&bytes, LIMIT);
        result.unwrap_or_else(|e| panic!("{:?}: {e:#}", kind.0));
        let out = dir.path().join("out");
        assert!(fs::read(out.join("whole")).unwrap() == whole);
        assert!(fs::read(out.join("hole")).unwrap() == vec![0; 300_000]);
        assert_eq!(fs::read_dir(out.join("many")).unwrap().count(), 2000);
        assert_eq!(fs::read(out.join("many/file-01999")).unwrap(), b"1999");
    }
}

fn replace(bytes: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let at = bytes
        .windows(from.len())
        .position(|part| part == from)
        .expect("the fixture holds the bytes");
    let mut out = bytes.to_vec();
    out[at..at + to.len()].copy_from_slice(to);
    out
}

#[test]
fn a_hostile_appimage_is_refused() {
    let named = |name: &str| {
        let name = name.to_owned();
        pack(&PLAIN, move |tree| add(tree, &name, b"bad", 0o644))
    };
    refused(
        &replace(&named("zz"), b"zz", b".."),
        LIMIT,
        "leaves its folder",
    );
    refused(
        &replace(&named("a_b"), b"a_b", b"a/b"),
        LIMIT,
        "leaves its folder",
    );
    refused(
        &replace(&named("_ab"), b"_ab", b"/ab"),
        LIMIT,
        "leaves its folder",
    );

    let special: [fn(&mut Tree); 4] = [
        |tree| tree.push_char_device(5, "x", mode(0o644)).unwrap(),
        |tree| tree.push_block_device(5, "x", mode(0o644)).unwrap(),
        |tree| tree.push_fifo("x", mode(0o644)).unwrap(),
        |tree| tree.push_socket("x", mode(0o644)).unwrap(),
    ];
    for push in special {
        refused(&pack(&ZSTD, push), LIMIT, "device, socket or pipe");
    }

    // Real size over the cap, then a size that is only claimed.
    let zeros = pack(&ZSTD, |tree| add(tree, "x", &vec![0; 1 << 20], 0o644));
    refused(&zeros, (1 << 20) - 1, "too large");
    let claimed = replace(
        &pack(&PLAIN, |tree| add(tree, "x", &[7; 0x1357], 0o644)),
        &0x1357u32.to_le_bytes(),
        &(u32::MAX - 1).to_le_bytes(),
    );
    refused(&claimed, LIMIT, "too large");
    refused(&claimed, u64::MAX, "a file block is too large");

    let deep = vec!["d"; MAX_DEPTH + 2].join("/");
    refused(
        &pack(&ZSTD, |tree| {
            tree.push_dir_all(&deep, mode(0o755)).unwrap();
        }),
        LIMIT,
        "nested too deeply",
    );

    // Bad runtime offsets and other formats.
    let good = pack(&PLAIN, sample(Path::new("/nonexistent/ran")));
    let patched = |at: usize, with: &[u8]| {
        let mut bytes = good.clone();
        bytes[at..at + with.len()].copy_from_slice(with);
        bytes
    };
    let huge = u64::MAX.to_le_bytes();
    refused(&patched(0x28, &huge), LIMIT, "section headers");
    refused(&patched(0x3a, &[0, 0]), LIMIT, "section headers");
    refused(&patched(0x3c, &[0, 0]), LIMIT, "section headers");
    refused(&patched(0x3c, &[0xff, 0xff]), LIMIT, "section headers");
    refused(&patched(64 + 0x18, &huge), LIMIT, "section headers");
    refused(
        &patched(64 + 0x20, &(1u64 << 40).to_le_bytes()),
        LIMIT,
        "file system is missing",
    );
    refused(&patched(8, b"AI\x01"), LIMIT, "type 2");
    refused(&patched(8, b"\0\0\0"), LIMIT, "type 2");
    refused(&patched(0, b"MZ"), LIMIT, "Linux program");
    refused(&patched(228, b"DWAR"), LIMIT, "not squashfs");
}

#[test]
fn bad_links_are_left_out() {
    let links = [
        ("dangling", "missing"),
        ("absolute", "/etc/passwd"),
        // The file is there, but the link names it from outside.
        ("escaping", "../image"),
        // Inside only by the staging folder's name.
        ("around", "../out/usr/file"),
        ("around-2", "folder/../../out/usr/file"),
        ("loop", "loop"),
        ("chain", "chain-2"),
        ("chain-2", "dangling"),
        ("to-absolute", "absolute"),
        // Comes back inside through a link that leaves.
        ("up", ".."),
        ("back", "up/out/usr/file"),
        ("back-2", "back"),
    ];
    let good = [
        ("good", "usr/file"),
        ("good-2", "good"),
        ("folder", "usr"),
        ("usr/inner", "../usr/file"),
        ("turning", "folder/../usr/file"),
    ];
    let image = pack(&ZSTD, |tree| {
        add(tree, "usr/file", b"data", 0o644);
        for (path, target) in links.iter().chain(&good) {
            tree.push_symlink(target, path, mode(0o777)).unwrap();
        }
        tree.push_symlink("nowhere", "usr/bad", mode(0o777))
            .unwrap();
    });
    let (dir, result) = try_unpack(&image, LIMIT);
    let left_out = result.unwrap_or_else(|e| panic!("{e:#}"));
    let out = dir.path().join("out");
    assert_eq!(fs::read(dir.path().join("image")).unwrap(), image);
    for (path, target) in good {
        assert_eq!(fs::read_link(out.join(path)).unwrap(), Path::new(target));
        left_out.check(Path::new(path)).unwrap();
    }
    for (path, _) in links {
        assert!(fs::symlink_metadata(out.join(path)).is_err(), "{path}");
    }
    assert_eq!(left_out.links.len(), links.len() + 1);
    for needed in ["chain", "./dangling", "usr/bad", "folder/bad", "chain/x"] {
        let error = left_out.check(Path::new(needed)).unwrap_err();
        assert!(error.is::<PackageRefused>(), "{needed}: {error:#}");
    }
    for other in ["usr/file", "missing", "../out/dangling", "/chain", ""] {
        left_out.check(Path::new(other)).unwrap();
    }
}

#[test]
fn each_limit_refuses_the_image() {
    // Folder entries hold the place of their inode eight bytes before the name.
    let place = |bytes: &[u8], name: &[u8]| {
        bytes
            .windows(name.len())
            .position(|part| part == name)
            .expect("the fixture holds the name")
            - 8
    };
    let cycle = |inner: &[&str]| {
        let mut bytes = pack(&PLAIN, |tree| {
            for name in inner {
                tree.push_dir_all(format!("cycle_top/{name}"), mode(0o755))
                    .unwrap();
            }
        });
        let top = place(&bytes, b"cycle_top");
        let top = [bytes[top], bytes[top + 1]];
        for name in inner {
            let at = place(&bytes, name.as_bytes());
            bytes[at..at + 2].copy_from_slice(&top);
        }
        bytes
    };
    refused(&cycle(&["cycle_one"]), LIMIT, "nested too deeply");
    // Two ways round double at every level.
    let entries = Limits {
        entries: 50,
        ..LIMITS
    };
    let wide = cycle(&["cycle_one", "cycle_two"]);
    refused_within(&wide, LIMIT, entries, "too many files");

    let files = pack(&ZSTD, |tree| {
        for i in 0..2000 {
            add(tree, &format!("some-long-file-name-{i}"), b"x", 0o644);
        }
    });
    refused_within(&files, LIMIT, entries, "too many files");
    let path_bytes = Limits {
        path_bytes: 1000,
        ..LIMITS
    };
    refused_within(&files, LIMIT, path_bytes, "paths are too long");
    let table_blocks = Limits {
        table_blocks: 2,
        ..LIMITS
    };
    refused_within(&files, LIMIT, table_blocks, "file tables are too large");

    let mut fragments = files;
    // The fragment count of the superblock, after the 228 bytes of the runtime.
    fragments[228 + 16..228 + 20].copy_from_slice(&u32::MAX.to_le_bytes());
    refused(&fragments, LIMIT, "too many file fragments");
}

#[test]
fn a_full_fragment_cache_is_opened_again() {
    let content = |i: u32| -> Vec<u8> { (0..100_000u32).map(|n| (n * (i + 3)) as u8).collect() };
    let image = pack(&ZSTD, |tree| {
        for i in 0..12 {
            add(tree, &format!("part-{i}"), &content(i), 0o644);
        }
    });
    let limits = Limits {
        fragment_cache: 128 << 10,
        ..LIMITS
    };
    let (dir, result) = try_within(&image, LIMIT, limits);
    result.unwrap_or_else(|e| panic!("{e:#}"));
    for i in 0..12 {
        let file = dir.path().join(format!("out/part-{i}"));
        assert!(fs::read(file).unwrap() == content(i), "part-{i}");
    }
}

#[test]
fn a_cancel_stops_between_files() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("image");
    let bytes = pack(&ZSTD, |tree| {
        for i in 0..5 {
            add(tree, &format!("part-{i}"), b"x", 0o644);
        }
    });
    fs::write(&image, bytes).unwrap();
    let out = dir.path().join("out");
    // Asked once for the only folder, then before each file.
    let asked = std::cell::Cell::new(0);
    let proceed = || {
        asked.set(asked.get() + 1);
        if asked.get() > 3 {
            return Err(crate::install::Cancelled.into());
        }
        Ok(())
    };
    let Err(error) = unpack(&image, &out, LIMIT, &proceed) else {
        panic!("the cancel was ignored");
    };
    assert!(error.is::<crate::install::Cancelled>(), "{error:#}");
    assert!(!error.is::<PackageRefused>(), "{error:#}");
    assert_eq!(fs::read_dir(&out).unwrap().count(), 2);
}

#[test]
fn a_cancel_stops_the_link_pass() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("image");
    let bytes = pack(&ZSTD, |tree| {
        for i in 0..5 {
            tree.push_symlink("missing", format!("link-{i}"), mode(0o777))
                .unwrap();
        }
    });
    fs::write(&image, bytes).unwrap();
    // Asked once for the only folder; there are no files.
    let asked = std::cell::Cell::new(0);
    let proceed = || {
        asked.set(asked.get() + 1);
        if asked.get() > 3 {
            return Err(crate::install::Cancelled.into());
        }
        Ok(())
    };
    let Err(error) = unpack(&image, &dir.path().join("out"), LIMIT, &proceed) else {
        panic!("the cancel was ignored");
    };
    assert!(error.is::<crate::install::Cancelled>(), "{error:#}");
}

/// Every entry below `root` with its permissions and its content or link target.
fn entries(root: &Path) -> std::collections::BTreeMap<PathBuf, (u32, Vec<u8>)> {
    let mut out = std::collections::BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let content = if meta.is_symlink() {
                fs::read_link(&path).unwrap().into_os_string().into_vec()
            } else if meta.is_dir() {
                folders.push(path.clone());
                Vec::new()
            } else {
                assert!(meta.is_file(), "{}", path.display());
                let mode = meta.permissions().mode() & 0o7777;
                assert!([0o644, 0o755].contains(&mode), "{mode:o}");
                fs::read(&path).unwrap()
            };
            let rel = path.strip_prefix(root).unwrap().to_path_buf();
            out.insert(rel, (meta.permissions().mode(), content));
        }
    }
    out
}

/// Every cut and every changed byte either unpacks inside the folder or is refused.
#[test]
fn a_damaged_appimage_never_panics_or_escapes() {
    let good = pack(&PLAIN, sample(Path::new("/nonexistent/ran")));
    for len in 0..good.len() {
        refused(&good[..len], LIMIT, "cannot be unpacked");
    }
    let (dir, result) = try_unpack(&good, LIMIT);
    let left_out = result.unwrap_or_else(|e| panic!("{e:#}"));
    assert!(left_out.links.is_empty());
    let whole = entries(&dir.path().join("out"));
    for at in 0..good.len() {
        for value in [0, 1, 0x7f, 0xff] {
            let mut bytes = good.clone();
            bytes[at] = value;
            let (dir, result) = try_unpack(&bytes, LIMIT);
            match result {
                Err(error) => {
                    assert!(
                        error.downcast_ref::<PackageRefused>() == Some(&PackageRefused::AppImage),
                        "byte {at} = {value}: {error:#}"
                    );
                    assert!(bytes != good, "the whole image was refused: {error:#}");
                }
                Ok(left_out) => {
                    let out = dir.path().join("out");
                    crate::install::check_tree(&out).unwrap();
                    let unpacked = entries(&out);
                    for link in &left_out.links {
                        assert!(fs::symlink_metadata(link).is_err(), "{}", link.display());
                    }
                    // The runtime's 228 bytes only say where the file system starts.
                    if at < 228 || bytes == good {
                        assert!(unpacked == whole, "byte {at} = {value}");
                    }
                }
            }
            assert!(fs::read(dir.path().join("image")).unwrap() == bytes);
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        }
    }
}
