//! Which files in the Steam app's own copy of a game are Steam's, so an uninstall leaves
//! everything else. The Steam app keeps the file list of every depot it installed in its
//! `depotcache` folder; the game's manifest names the lists.
use mygs_store_contract::own_files::{Content, StoreFile, Sum};
use mygs_store_contract::protobuf::{Field, fields};
use serde_json::Value;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

const LIMIT: u64 = 256 * 1024 * 1024;
const PAYLOAD: u32 = 0x71F6_17D0;
const METADATA: u32 = 0x1F48_12BE;
const END: u32 = 0x32C4_15AB;
const FOLDER: u64 = 64;
const LINK: u64 = 512;

fn numeric(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// Every file of the depots a game's manifest lists as installed. `None` unless all their
/// lists are there and readable: a part of them would leave a game half removed.
pub(crate) fn listed(depots: &Value, roots: &[PathBuf]) -> Option<Vec<StoreFile>> {
    let mut out = Vec::new();
    for (depot, installed) in depots.as_object()? {
        let manifest = installed["manifest"].as_str()?;
        if !numeric(depot) || !numeric(manifest) {
            return None;
        }
        let name = format!("depotcache/{depot}_{manifest}.manifest");
        out.extend(
            roots
                .iter()
                .find_map(|root| read(&root.join(&name), depot, manifest))?,
        );
    }
    (!out.is_empty()).then_some(out)
}

fn read(path: &Path, depot: &str, manifest: &str) -> Option<Vec<StoreFile>> {
    let raw = crate::installation::read_bounded(path, LIMIT).ok()?;
    if !raw.starts_with(b"PK") {
        return parse(&raw, depot, manifest);
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(raw)).ok()?;
    let mut plain = Vec::new();
    let entry = archive.by_index(0).ok()?;
    entry.take(LIMIT + 1).read_to_end(&mut plain).ok()?;
    parse(&plain, depot, manifest)
}

fn parse(mut raw: &[u8], depot: &str, manifest: &str) -> Option<Vec<StoreFile>> {
    let (mut payload, mut metadata) = (None, None);
    loop {
        let (magic, rest) = raw.split_at_checked(4)?;
        let magic = u32::from_le_bytes(magic.try_into().ok()?);
        if magic == END {
            break;
        }
        let (length, rest) = rest.split_at_checked(4)?;
        let length = u32::from_le_bytes(length.try_into().ok()?);
        let (section, rest) = rest.split_at_checked(usize::try_from(length).ok()?)?;
        match magic {
            PAYLOAD => payload = Some(section),
            METADATA => metadata = Some(section),
            _ => {}
        }
        raw = rest;
    }
    let metadata = fields(metadata?)?;
    let number = |id| {
        metadata
            .iter()
            .find_map(|(found, field)| (*found == id).then(|| field.number())?)
    };
    // 1 the depot, 2 the manifest, 4 whether the names are encrypted.
    if number(1)?.to_string() != depot
        || number(2)?.to_string() != manifest
        || number(4).unwrap_or(0) != 0
    {
        return None;
    }
    let mut out = Vec::new();
    for (id, file) in fields(payload?)? {
        if id == 1 {
            out.extend(file_entry(file.bytes()?)?);
        }
    }
    Some(out)
}

/// One file of a list; `Some(None)` for a folder, and for a file with no checksum, which
/// nothing can prove. An empty file's checksum is all zeros.
fn file_entry(bytes: &[u8]) -> Option<Option<StoreFile>> {
    let text = |field: &Field| Some(std::str::from_utf8(field.bytes()?).ok()?.to_owned());
    let (mut path, mut size, mut flags, mut sum, mut target) = (None, 0, 0, None, None);
    for (id, field) in fields(bytes)? {
        match id {
            1 => path = Some(text(&field)?),
            2 => size = field.number()?,
            3 => flags = field.number()?,
            5 => sum = field.bytes(),
            7 => target = Some(text(&field)?),
            _ => {}
        }
    }
    let path = path?.replace('\\', "/");
    if flags & FOLDER != 0 {
        return Some(None);
    }
    if flags & LINK != 0 {
        return Some(target.map(|target| StoreFile {
            path,
            content: Content::Link(target),
        }));
    }
    let sum = match sum {
        Some(sum) if sum.len() == 20 => sum.iter().map(|b| format!("{b:02x}")).collect(),
        _ if size == 0 => String::new(),
        _ => return Some(None),
    };
    Some(Some(StoreFile::whole(path, size, Sum::Sha1(sum))))
}

#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;
    use sha1::{Digest, Sha1};

    fn varint(mut n: u64) -> Vec<u8> {
        let mut out = vec![];
        while n > 127 {
            out.push(n as u8 & 127 | 128);
            n >>= 7;
        }
        out.push(n as u8);
        out
    }
    fn bytes(id: u64, bytes: &[u8]) -> Vec<u8> {
        [
            varint(id << 3 | 2),
            varint(bytes.len() as u64),
            bytes.into(),
        ]
        .concat()
    }
    fn number(id: u64, n: u64) -> Vec<u8> {
        [varint(id << 3), varint(n)].concat()
    }

    /// A depot's list as the Steam app writes it.
    pub fn manifest(depot: u64, id: u64, encrypted: bool, files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut payload = bytes(1, &[bytes(1, b"bin"), number(3, FOLDER)].concat());
        for (path, content) in files {
            let sum: [u8; 20] = if content.is_empty() {
                [0; 20]
            } else {
                Sha1::digest(content).into()
            };
            let file = [
                bytes(1, path.replace('/', "\\").as_bytes()),
                number(2, content.len() as u64),
                number(3, 0),
                bytes(4, &[7; 20]),
                bytes(5, &sum),
            ];
            payload.extend(bytes(1, &file.concat()));
        }
        let metadata = [number(1, depot), number(2, id), number(4, encrypted.into())].concat();
        let mut out = vec![];
        for (magic, section) in [
            (PAYLOAD, payload),
            (METADATA, metadata),
            (0x1B81_B817, vec![]),
        ] {
            out.extend(magic.to_le_bytes());
            out.extend((section.len() as u32).to_le_bytes());
            out.extend(section);
        }
        out.extend(END.to_le_bytes());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn a_list_is_read_plain_and_zipped_and_only_when_it_is_the_right_one() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("depotcache");
        std::fs::create_dir(&cache).unwrap();
        let files: &[(&str, &[u8])] = &[("bin/a", b"a"), ("empty", b"")];
        let plain = fixtures::manifest(441, 9_000_000_000_000_000_123, false, files);
        let path = cache.join("441_9000000000000000123.manifest");
        let depots = serde_json::json!({"441": {"manifest": "9000000000000000123"}});
        let roots = [dir.path().join("none"), dir.path().to_owned()];
        let read = |bytes: &[u8]| {
            std::fs::write(&path, bytes).unwrap();
            listed(&depots, &roots)
        };
        let found = read(&plain).unwrap();
        assert_eq!(found.len(), 2, "the folder is no file");
        assert_eq!(found[0].path, "bin/a");
        let mut zip = zip::ZipWriter::new(Cursor::new(vec![]));
        zip.start_file("z", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&plain).unwrap();
        assert_eq!(read(&zip.finish().unwrap().into_inner()).unwrap(), found);

        assert!(read(&plain[..plain.len() - 5]).is_none(), "cut short");
        assert!(read(&fixtures::manifest(441, 5, false, files)).is_none());
        let encrypted = fixtures::manifest(441, 9_000_000_000_000_000_123, true, files);
        assert!(read(&encrypted).is_none());
        // One list of two is not enough.
        read(&plain).unwrap();
        let two = serde_json::json!({"441": {"manifest": "9000000000000000123"},
            "442": {"manifest": "1"}});
        assert!(listed(&two, &roots).is_none());
        assert!(listed(&serde_json::json!({"../441": {"manifest": "1"}}), &roots).is_none());
        assert!(listed(&serde_json::json!({}), &roots).is_none());
        assert!(listed(&Value::Null, &roots).is_none());
    }
}
