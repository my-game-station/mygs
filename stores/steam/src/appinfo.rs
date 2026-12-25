//! Read-only local Steam app metadata. Format reference: SteamDatabase/SteamAppInfo
//! README (MIT), and SteamKit KeyValue's binary tags. No code copied.
//! https://github.com/SteamDatabase/SteamAppInfo/blob/master/README.md
//! https://github.com/SteamRE/SteamKit/blob/master/SteamKit2/SteamKit2/Types/KeyValue.cs
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::OpenOptions,
    io::{BufReader, Read, Seek, SeekFrom},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

const MAX_FILE: u64 = 512 * 1024 * 1024;
const MAX_TABLE: usize = 32 * 1024 * 1024;
const MAX_RECORD: usize = 16 * 1024 * 1024;
const MAX_SELECTED: usize = 64 * 1024 * 1024;
const MAX_STRINGS: usize = 1_000_000;
const MAX_STRING: usize = 64 * 1024;
const MAX_KEYS: usize = 200_000;
const MAX_DEPTH: usize = 48;

/// Read only requested apps, scanning each record header once. Irrelevant app
/// payloads are skipped with seek, not retained or decoded into memory.
pub(crate) fn read_apps(root: &Path, app_ids: &BTreeSet<u32>) -> Result<BTreeMap<u32, Value>> {
    Ok(read_selected(root, app_ids, &BTreeSet::new())?.apps)
}

/// Full records of `apps`, plus the Steam app type (`common.type`) of every app in
/// `apps` and `types`, from one pass over the cache.
#[derive(Debug, Default)]
pub(crate) struct Selected {
    pub apps: BTreeMap<u32, Value>,
    pub types: BTreeMap<u32, String>,
    /// Library art named by the records of the apps asked for with `assets`.
    pub assets: BTreeMap<u32, LibraryAssets>,
}

/// The library art files an app record names (`common.library_assets_full`), as paths
/// relative to the app's folder in `appcache/librarycache/` and on Steam's asset CDN, for
/// example `library_600x900.jpg` or `<hash>/library_capsule.jpg`. `None` when the record
/// names no such file (or an unsafe path): for the capsule, Steam has no portrait cover of
/// its own for the app, and a `library_600x900.jpg` in its cache is the client's stand-in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LibraryAssets {
    pub capsule: Option<String>,
    pub hero: Option<String>,
    pub logo: Option<String>,
    /// The full game a demo, test server or playtest belongs to (`common.parent`, else
    /// `extended.demoofappid`), when the record names one.
    pub parent: Option<u32>,
    /// The wide store header (`library_header`, else `common.header_image`). Never the
    /// client's stretched `library_600x900.jpg` stand-in.
    pub header: Option<String>,
    /// A demo: `common.type` is "Demo" (any case). `common.parent` alone does not make one.
    pub demo: bool,
    /// The record names `extended.demoofappid`: a demo unless its name says test version.
    pub demo_of: bool,
}

/// What sets a Steam entry apart from a full game the owner bought.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VariantKind {
    Demo,
    Test,
}

impl VariantKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Demo => "demo",
            Self::Test => "test",
        }
    }
}

/// Name endings of a test, experimental or server build, matched case-insensitively as
/// whole words at the end of a name with a name before them.
const TEST_TAILS: [&str; 7] = [
    "test server",
    "experimental server",
    "public test",
    "pts",
    "playtest",
    "benchmark",
    "dedicated server",
];

/// Valve's developer sample that every account can hold.
const SPACEWAR: u32 = 480;

/// A demo (its record's type says Demo), a test build (by the end of its name, or Spacewar),
/// a demo by its record's `extended.demoofappid`, or neither, in that order.
pub fn variant_kind(app: u32, name: &str, assets: Option<&LibraryAssets>) -> Option<VariantKind> {
    if assets.is_some_and(|assets| assets.demo) {
        return Some(VariantKind::Demo);
    }
    let demo_of = assets.is_some_and(|assets| assets.demo_of);
    let name = name.trim();
    let test = app == SPACEWAR
        || TEST_TAILS.iter().any(|tail| {
            let Some(start) = name.len().checked_sub(tail.len()) else {
                return false;
            };
            if !name.is_char_boundary(start) || !name[start..].eq_ignore_ascii_case(tail) {
                return false;
            }
            let before = &name[..start];
            // A whole word: a space, or the separator ": " or " - ", and a name before it.
            before.ends_with(' ')
                && before
                    .trim_end_matches([' ', ':', '-'])
                    .chars()
                    .any(char::is_alphanumeric)
        });
    if test {
        Some(VariantKind::Test)
    } else {
        demo_of.then_some(VariantKind::Demo)
    }
}

const MAX_ASSET_PATH: usize = 200;

/// A relative path of plain segments: no `..`, no leading `/`, no backslash, at most 200
/// bytes, only ASCII letters, digits, `.`, `_` and `-` in each segment.
fn asset_path(path: &str) -> Option<String> {
    (!path.is_empty()
        && path.len() <= MAX_ASSET_PATH
        && path.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        }))
    .then(|| path.to_owned())
}

impl LibraryAssets {
    fn from_app(app: &Value) -> Self {
        let full = app.get("common").and_then(|c| c.get("library_assets_full"));
        let kind = |name: &str| {
            let images = full?.get(name)?.get("image")?.as_object()?;
            let path = images
                .get("english")
                .or_else(|| images.values().next())?
                .as_str()?;
            asset_path(path)
        };
        let common = app.get("common");
        let id = |value: Option<&Value>| {
            value?
                .as_str()?
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|id| *id != 0)
        };
        let parent = id(common.and_then(|c| c.get("parent"))).or_else(|| {
            id(app
                .get("extended")
                .and_then(|extended| extended.get("demoofappid")))
        });
        let header = kind("library_header")
            .or_else(|| {
                let images = common?.get("header_image")?.as_object()?;
                let path = images
                    .get("english")
                    .or_else(|| images.values().next())?
                    .as_str()?;
                asset_path(path)
            })
            .filter(|path| !path.ends_with("library_600x900.jpg"));
        let demo = app_type(app).is_some_and(|kind| kind.eq_ignore_ascii_case("demo"));
        let demo_of = id(app
            .get("extended")
            .and_then(|extended| extended.get("demoofappid")))
        .is_some();
        Self {
            capsule: kind("library_capsule"),
            hero: kind("library_hero"),
            logo: kind("library_logo"),
            parent,
            header,
            demo,
            demo_of,
        }
    }
}

/// The library art each of `apps` names in `root`'s `appcache/appinfo.vdf`, from one pass.
/// Only apps whose record was found are in the map. An app left out (the cache is stale,
/// missing or unreadable) has unknown art, so callers keep their older behaviour for it;
/// that is not the same as a record that names no file.
pub fn library_assets(root: &Path, apps: &BTreeSet<u32>) -> BTreeMap<u32, LibraryAssets> {
    if apps.is_empty() || !root.join("appcache/appinfo.vdf").is_file() {
        return BTreeMap::new();
    }
    read_records(root, &BTreeSet::new(), &BTreeSet::new(), apps)
        .map(|selected| selected.assets)
        .unwrap_or_default()
}

fn app_type(app: &Value) -> Option<String> {
    app.get("common")?
        .get("type")?
        .as_str()
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
        .map(str::to_owned)
}

/// Like `read_apps`, and also reads only the type of the apps in `types`. Type-only
/// records are not retained and do not count toward the selected-size limit; a
/// type-only record that does not decode is skipped (its type stays unknown).
pub(crate) fn read_selected(
    root: &Path,
    app_ids: &BTreeSet<u32>,
    types: &BTreeSet<u32>,
) -> Result<Selected> {
    read_records(root, app_ids, types, &BTreeSet::new())
}

/// `read_selected`, and also the library art of the apps in `assets`, which (like
/// type-only records) are decoded, reduced to their art paths and not retained.
fn read_records(
    root: &Path,
    app_ids: &BTreeSet<u32>,
    types: &BTreeSet<u32>,
    assets: &BTreeSet<u32>,
) -> Result<Selected> {
    if app_ids.is_empty() && types.is_empty() && assets.is_empty() {
        return Ok(Selected::default());
    }
    ensure!(
        app_ids.len() + types.len() + assets.len() <= 200_000
            && !app_ids.contains(&0)
            && !types.contains(&0)
            && !assets.contains(&0),
        "Invalid local Steam app selection"
    );
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(root.join("appcache/appinfo.vdf"))
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Selected::default());
        }
        Err(error) => return Err(error).context("Steam local app metadata is unavailable"),
    };
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() <= MAX_FILE,
        "Steam local app metadata is too large or invalid"
    );
    let length = metadata.len();
    let mut reader = BufReader::new(file);
    let version = match u32_read(&mut reader)? {
        0x07564427 => 39,
        0x07564428 => 40,
        0x07564429 => 41,
        _ => bail!("Unsupported Steam local app metadata version"),
    };
    let _universe = u32_read(&mut reader)?;
    let header_length = if version == 41 { 16 } else { 8 };
    let (records_end, strings) = if version == 41 {
        let offset = u64_read(&mut reader)?;
        ensure!(
            offset >= header_length + 4 && offset <= length.saturating_sub(4),
            "Invalid Steam app metadata string table offset"
        );
        let table_length = usize::try_from(length - offset)?;
        ensure!(
            table_length <= MAX_TABLE,
            "Steam app metadata string table is too large"
        );
        reader.seek(SeekFrom::Start(offset))?;
        let mut bytes = vec![0; table_length];
        reader.read_exact(&mut bytes)?;
        let mut parser = Binary {
            bytes: &bytes,
            position: 0,
            strings: None,
            keys: 0,
        };
        let count = parser.u32()? as usize;
        ensure!(
            count <= MAX_STRINGS && count <= bytes.len().saturating_sub(4),
            "Invalid Steam app metadata string count"
        );
        let mut strings = Vec::with_capacity(count);
        for _ in 0..count {
            strings.push(parser.string()?);
        }
        ensure!(
            parser.position == bytes.len(),
            "Unexpected Steam app metadata string table data"
        );
        (offset, Some(strings))
    } else {
        (length, None)
    };
    reader.seek(SeekFrom::Start(header_length))?;
    let mut result = Selected::default();
    let mut selected_bytes = 0usize;
    let fixed = if version >= 40 { 60 } else { 40 };
    for _ in 0..1_000_000 {
        ensure!(
            reader
                .stream_position()?
                .checked_add(4)
                .is_some_and(|end| end <= records_end),
            "Truncated Steam local app metadata"
        );
        let id = u32_read(&mut reader)?;
        if id == 0 {
            ensure!(
                reader.stream_position()? == records_end,
                "Unexpected Steam app metadata footer data"
            );
            return Ok(result);
        }
        let size = u32_read(&mut reader)? as usize;
        let body = reader.stream_position()?;
        let end = body
            .checked_add(size as u64)
            .context("Steam app metadata record overflow")?;
        ensure!(
            size > fixed && end <= records_end,
            "Invalid Steam app metadata record length"
        );
        let light = types.contains(&id) || assets.contains(&id);
        if !app_ids.contains(&id) && light {
            let payload_size = size - fixed;
            ensure!(
                !result.types.contains_key(&id) && !result.assets.contains_key(&id),
                "Duplicate Steam app metadata identity"
            );
            if payload_size <= MAX_RECORD {
                reader.seek(SeekFrom::Current(fixed as i64))?;
                let mut bytes = vec![0; payload_size];
                reader.read_exact(&mut bytes)?;
                let mut parser = Binary {
                    bytes: &bytes,
                    position: 0,
                    strings: strings.as_deref(),
                    keys: 0,
                };
                let app = parser
                    .object(0)
                    .ok()
                    .filter(|_| parser.position == bytes.len())
                    .and_then(|mut value| value.remove("appinfo"))
                    .filter(|app| {
                        app.get("appid").is_none_or(|identity| {
                            identity.as_str().and_then(|v| v.parse::<u32>().ok()) == Some(id)
                        })
                    });
                if let Some(app) = app {
                    if types.contains(&id)
                        && let Some(kind) = app_type(&app)
                    {
                        result.types.insert(id, kind);
                    }
                    if assets.contains(&id) {
                        result.assets.insert(id, LibraryAssets::from_app(&app));
                    }
                }
            }
        } else if app_ids.contains(&id) {
            let payload_size = size - fixed;
            selected_bytes = selected_bytes
                .checked_add(payload_size)
                .context("Steam app metadata selection overflow")?;
            ensure!(
                payload_size <= MAX_RECORD && selected_bytes <= MAX_SELECTED,
                "Selected Steam app metadata is too large"
            );
            ensure!(
                !result.apps.contains_key(&id),
                "Duplicate Steam app metadata identity"
            );
            reader.seek(SeekFrom::Current(fixed as i64))?;
            let mut bytes = vec![0; payload_size];
            reader.read_exact(&mut bytes)?;
            let mut parser = Binary {
                bytes: &bytes,
                position: 0,
                strings: strings.as_deref(),
                keys: 0,
            };
            let mut value = parser.object(0)?;
            ensure!(
                parser.position == bytes.len(),
                "Unexpected Steam app metadata payload data"
            );
            let app = value
                .remove("appinfo")
                .filter(Value::is_object)
                .context("Steam app metadata root is invalid")?;
            ensure!(value.is_empty(), "Unexpected Steam app metadata root");
            if let Some(identity) = app.get("appid") {
                ensure!(
                    identity
                        .as_str()
                        .and_then(|value| value.parse::<u32>().ok())
                        == Some(id),
                    "Steam app metadata identity changed"
                );
            }
            if let Some(kind) = app_type(&app) {
                result.types.insert(id, kind);
            }
            if assets.contains(&id) {
                result.assets.insert(id, LibraryAssets::from_app(&app));
            }
            result.apps.insert(id, app);
        }
        reader.seek(SeekFrom::Start(end))?;
    }
    bail!("Steam local app metadata has too many records")
}

#[cfg(test)]
fn read_app(root: &Path, app_id: &str) -> Result<Option<Value>> {
    crate::valid_app(app_id)?;
    let id = app_id.parse()?;
    Ok(read_apps(root, &BTreeSet::from([id]))?.remove(&id))
}
fn u32_read(reader: &mut impl Read) -> Result<u32> {
    let mut bytes = [0; 4];
    reader
        .read_exact(&mut bytes)
        .context("Truncated Steam local app metadata")?;
    Ok(u32::from_le_bytes(bytes))
}
fn u64_read(reader: &mut impl Read) -> Result<u64> {
    let mut bytes = [0; 8];
    reader
        .read_exact(&mut bytes)
        .context("Truncated Steam local app metadata")?;
    Ok(u64::from_le_bytes(bytes))
}
struct Binary<'a> {
    bytes: &'a [u8],
    position: usize,
    strings: Option<&'a [String]>,
    keys: usize,
}
impl Binary<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N]> {
        let end = self
            .position
            .checked_add(N)
            .context("Steam app metadata offset overflow")?;
        let bytes = self
            .bytes
            .get(self.position..end)
            .context("Truncated Steam app metadata value")?;
        self.position = end;
        Ok(bytes.try_into().unwrap())
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take()?))
    }
    fn string(&mut self) -> Result<String> {
        let bytes = self
            .bytes
            .get(self.position..)
            .context("Truncated Steam app metadata string")?;
        let length = bytes
            .iter()
            .take(MAX_STRING + 1)
            .position(|byte| *byte == 0)
            .context("Steam app metadata string is too long or truncated")?;
        self.position += length + 1;
        Ok(std::str::from_utf8(&bytes[..length])
            .context("Steam app metadata string is not UTF-8")?
            .to_owned())
    }
    fn key(&mut self) -> Result<String> {
        match self.strings {
            Some(strings) => {
                let index = self.u32()? as usize;
                strings
                    .get(index)
                    .cloned()
                    .context("Steam app metadata key index is invalid")
            }
            None => self.string(),
        }
    }
    fn object(&mut self, depth: usize) -> Result<Map<String, Value>> {
        ensure!(depth <= MAX_DEPTH, "Steam app metadata nesting is too deep");
        let mut object = Map::new();
        loop {
            let kind = self.take::<1>()?[0];
            if matches!(kind, 8 | 11) {
                return Ok(object);
            }
            self.keys += 1;
            ensure!(
                self.keys <= MAX_KEYS,
                "Steam app metadata has too many keys"
            );
            let key = self.key()?;
            ensure!(
                !key.is_empty() && !object.contains_key(&key),
                "Steam app metadata key is empty or repeated"
            );
            let value = match kind {
                0 => Value::Object(self.object(depth + 1)?),
                1 => Value::String(self.string()?),
                2 | 4 | 6 => Value::String(i32::from_le_bytes(self.take()?).to_string()),
                3 => {
                    let float = f32::from_le_bytes(self.take()?);
                    ensure!(float.is_finite(), "Steam app metadata float is invalid");
                    Value::String(float.to_string())
                }
                7 => Value::String(u64::from_le_bytes(self.take()?).to_string()),
                10 => Value::String(i64::from_le_bytes(self.take()?).to_string()),
                _ => bail!("Unsupported Steam app metadata value type"),
            };
            object.insert(key, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{fs, io::Write};

    fn sample() -> Value {
        json!({"appinfo":{"appid":"620","common":{"name":"Fixture"},"config":{"launch":{"0":{"executable":"bin/game.exe","arguments":"-windowed","workingdir":"bin","config":{"oslist":"windows","osarch":"64"}}}}}})
    }
    fn encode(value: &Value, table: Option<&BTreeMap<String, u32>>, out: &mut Vec<u8>) {
        for (key, value) in value.as_object().unwrap() {
            out.push(if value.is_object() { 0 } else { 1 });
            if let Some(table) = table {
                out.extend(table[key].to_le_bytes());
            } else {
                out.extend(key.as_bytes());
                out.push(0);
            }
            if value.is_object() {
                encode(value, table, out);
            } else {
                out.extend(value.as_str().unwrap().as_bytes());
                out.push(0);
            }
        }
        out.push(8);
    }
    fn keys(value: &Value, keys: &mut BTreeSet<String>) {
        for (key, value) in value.as_object().unwrap() {
            keys.insert(key.clone());
            if value.is_object() {
                self::keys(value, keys);
            }
        }
    }
    fn fixture(version: u8) -> Vec<u8> {
        let value = sample();
        let mut names = BTreeSet::new();
        keys(&value, &mut names);
        let names: BTreeMap<String, u32> = names
            .into_iter()
            .enumerate()
            .map(|(i, key)| (key, i as u32))
            .collect();
        let mut payload = vec![];
        encode(&value, (version == 41).then_some(&names), &mut payload);
        let mut file = vec![];
        file.extend((0x07564400u32 + u32::from(version)).to_le_bytes());
        file.extend(1u32.to_le_bytes());
        if version == 41 {
            file.extend(0u64.to_le_bytes());
        }
        file.extend(620u32.to_le_bytes());
        file.extend(((if version >= 40 { 60 } else { 40 }) + payload.len() as u32).to_le_bytes());
        file.extend([0u8; 40]);
        if version >= 40 {
            file.extend([0u8; 20]);
        }
        file.extend(payload);
        file.extend(0u32.to_le_bytes());
        if version == 41 {
            let offset = file.len() as u64;
            file[8..16].copy_from_slice(&offset.to_le_bytes());
            file.extend((names.len() as u32).to_le_bytes());
            for key in names.keys() {
                file.extend(key.as_bytes());
                file.push(0);
            }
        }
        file
    }
    fn cache(root: &Path, bytes: &[u8]) {
        fs::create_dir_all(root.join("appcache")).unwrap();
        fs::File::create(root.join("appcache/appinfo.vdf"))
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }
    #[test]
    fn reads_installed_launch_metadata_in_each_supported_cache_format() {
        let temp = tempfile::tempdir().unwrap();
        for version in [39, 40, 41] {
            cache(temp.path(), &fixture(version));
            let apps = read_apps(temp.path(), &BTreeSet::from([620, 730])).unwrap();
            assert_eq!(apps.len(), 1, "version {version}");
            assert_eq!(apps[&620], sample()["appinfo"]);
            assert_eq!(
                read_app(temp.path(), "620").unwrap(),
                Some(sample()["appinfo"].clone())
            );
        }
    }
    #[test]
    fn missing_cache_is_optional_but_invalid_selected_data_is_not_a_recipe() {
        let temp = tempfile::tempdir().unwrap();
        assert!(
            read_apps(temp.path(), &BTreeSet::from([620]))
                .unwrap()
                .is_empty()
        );
        let mut bytes = fixture(41);
        bytes[16 + 8 + 60 + 1..16 + 8 + 60 + 5].copy_from_slice(&u32::MAX.to_le_bytes());
        cache(temp.path(), &bytes);
        assert!(read_app(temp.path(), "620").is_err());
        assert!(read_app(temp.path(), "../620").is_err());
    }
    #[test]
    fn rejects_truncation_offsets_lengths_and_unsupported_versions() {
        let temp = tempfile::tempdir().unwrap();
        for version in [39, 40, 41] {
            let bytes = fixture(version);
            for end in 0..bytes.len() {
                cache(temp.path(), &bytes[..end]);
                assert!(
                    read_app(temp.path(), "620").is_err(),
                    "accepted version{version} at {end}"
                );
            }
        }
        let mut bytes = fixture(41);
        bytes[8..16].copy_from_slice(&u64::MAX.to_le_bytes());
        cache(temp.path(), &bytes);
        assert!(read_app(temp.path(), "620").is_err());
        let mut bytes = fixture(40);
        bytes[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        cache(temp.path(), &bytes);
        assert!(read_app(temp.path(), "620").is_err());
        let mut bytes = fixture(40);
        bytes[..4].copy_from_slice(&0x0756442au32.to_le_bytes());
        cache(temp.path(), &bytes);
        assert!(read_app(temp.path(), "620").is_err());
    }
    #[test]
    fn skips_unrequested_payloads_and_reads_multiple_requested_records_once() {
        let temp = tempfile::tempdir().unwrap();
        let normal = fixture(40);
        let mut bytes = normal[..8].to_vec();
        bytes.extend(730u32.to_le_bytes());
        bytes.extend(61u32.to_le_bytes());
        bytes.extend([0; 60]);
        bytes.push(99); // Deliberately invalid binary KV, outside requested app.
        bytes.extend(&normal[8..]);
        cache(temp.path(), &bytes);
        let selected = read_apps(temp.path(), &BTreeSet::from([620, 999])).unwrap();
        assert_eq!(selected[&620], sample()["appinfo"]);
        assert_eq!(selected.len(), 1);
        assert!(read_apps(temp.path(), &BTreeSet::from([620, 730])).is_err());
        // The same well-formed second app can be returned in the same scan.
        let mut second = normal[8..normal.len() - 4].to_vec();
        second[..4].copy_from_slice(&730u32.to_le_bytes());
        let location = second.windows(4).position(|s| s == b"620\0").unwrap();
        second[location..location + 3].copy_from_slice(b"730");
        let mut combined = normal[..normal.len() - 4].to_vec();
        combined.extend(second);
        combined.extend(0u32.to_le_bytes());
        cache(temp.path(), &combined);
        let selected = read_apps(temp.path(), &BTreeSet::from([620, 730])).unwrap();
        assert_eq!(selected.len(), 2);
        assert_eq!(selected[&730]["appid"], "730");
    }
    #[test]
    fn reads_types_without_retaining_type_only_records() {
        let temp = tempfile::tempdir().unwrap();
        let normal = fixture(40);
        // 730 is type-only and undecodable: skipped, not an error.
        let mut bytes = normal[..8].to_vec();
        bytes.extend(730u32.to_le_bytes());
        bytes.extend(61u32.to_le_bytes());
        bytes.extend([0; 60]);
        bytes.push(99);
        bytes.extend(&normal[8..]);
        cache(temp.path(), &bytes);
        let selected =
            read_selected(temp.path(), &BTreeSet::new(), &BTreeSet::from([620, 730])).unwrap();
        assert!(selected.apps.is_empty());
        assert!(selected.types.is_empty(), "fixture 620 has no type");
        let mut value = sample();
        value["appinfo"]["common"]["type"] = json!("Application");
        let mut payload = vec![];
        encode(&value, None, &mut payload);
        let mut bytes = normal[..8].to_vec();
        bytes.extend(620u32.to_le_bytes());
        bytes.extend((60 + payload.len() as u32).to_le_bytes());
        bytes.extend([0; 60]);
        bytes.extend(payload);
        bytes.extend(0u32.to_le_bytes());
        cache(temp.path(), &bytes);
        let types_only =
            read_selected(temp.path(), &BTreeSet::new(), &BTreeSet::from([620])).unwrap();
        assert!(types_only.apps.is_empty());
        assert_eq!(types_only.types[&620], "Application");
        let full = read_selected(temp.path(), &BTreeSet::from([620]), &BTreeSet::new()).unwrap();
        assert_eq!(full.apps[&620], value["appinfo"]);
        assert_eq!(full.types[&620], "Application");
    }
    /// A version 40 cache (inline keys) holding `records` in order.
    fn records_file(records: &[(u32, Value)]) -> Vec<u8> {
        let mut file = vec![];
        file.extend(0x07564428u32.to_le_bytes());
        file.extend(1u32.to_le_bytes());
        for (id, value) in records {
            let mut payload = vec![];
            encode(&json!({ "appinfo": value }), None, &mut payload);
            file.extend(id.to_le_bytes());
            file.extend((60 + payload.len() as u32).to_le_bytes());
            file.extend([0u8; 60]);
            file.extend(payload);
        }
        file.extend(0u32.to_le_bytes());
        file
    }
    fn with_assets(id: u32, assets: Value) -> (u32, Value) {
        (
            id,
            json!({"appid": id.to_string(), "common": {"name": "Fixture", "library_assets_full": assets}}),
        )
    }
    #[test]
    fn library_assets_reads_plain_and_hashed_capsule() {
        let temp = tempfile::tempdir().unwrap();
        cache(
            temp.path(),
            &records_file(&[
                with_assets(
                    620,
                    json!({
                        "library_capsule": {"image": {"english": "library_600x900.jpg"}},
                        "library_hero": {"image": {"english": "library_hero.jpg"}},
                        "library_logo": {"image": {"english": "logo.png"}},
                    }),
                ),
                with_assets(
                    993090,
                    json!({
                        "library_capsule": {"image": {"english": "abc/library_capsule.jpg"}},
                        // No English image: the first language present is used.
                        "library_hero": {"image": {"schinese": "def/library_hero.jpg"}},
                    }),
                ),
            ]),
        );
        let assets = library_assets(temp.path(), &BTreeSet::from([620, 993090]));
        assert_eq!(
            assets[&620],
            LibraryAssets {
                capsule: Some("library_600x900.jpg".into()),
                hero: Some("library_hero.jpg".into()),
                logo: Some("logo.png".into()),
                ..Default::default()
            }
        );
        assert_eq!(
            assets[&993090],
            LibraryAssets {
                capsule: Some("abc/library_capsule.jpg".into()),
                hero: Some("def/library_hero.jpg".into()),
                logo: None,
                ..Default::default()
            }
        );
    }
    /// Shapes of the owner's records: a demo names its full game in
    /// `common.parent` and `extended.demoofappid`; a test server names none; the header is
    /// `common.header_image`, or `library_header` for newer apps.
    #[test]
    fn library_assets_reads_parent_and_header() {
        let temp = tempfile::tempdir().unwrap();
        cache(
            temp.path(),
            &records_file(&[
                (
                    22150,
                    json!({"appid": "22150", "common": {"name": "Europa Universalis III Demo",
                        "type": "Demo", "parent": "25800",
                        "header_image": {"english": "header.jpg"}},
                        "extended": {"demoofappid": "25800"}}),
                ),
                (
                    410,
                    json!({"appid": "410", "common": {"name": "Portal: First Slice",
                        "header_image": {"english": "header.jpg"}},
                        "extended": {"demoofappid": "400"}}),
                ),
                (
                    813000,
                    json!({"appid": "813000", "common": {"name": "PUBG: Experimental Server",
                        "header_image": {"english": "header.jpg"}}}),
                ),
                (
                    578080,
                    json!({"appid": "578080", "common": {"name": "PUBG",
                        "parent": "0",
                        "header_image": {"english": "abc/header.jpg"},
                        "library_assets_full": {
                            "library_header": {"image": {"english": "def/library_header.jpg"}}}}}),
                ),
                (
                    1,
                    json!({"appid": "1", "common": {"name": "Bad", "parent": "x",
                        "header_image": {"english": "../header.jpg"}}}),
                ),
                (480, json!({"appid": "480", "common": {"name": "Spacewar"}})),
            ]),
        );
        let assets = library_assets(
            temp.path(),
            &BTreeSet::from([22150, 410, 813000, 578080, 1, 480]),
        );
        let pair = |app: u32| (assets[&app].parent, assets[&app].header.clone());
        assert_eq!(pair(22150), (Some(25800), Some("header.jpg".into())));
        assert_eq!(pair(410), (Some(400), Some("header.jpg".into())));
        assert_eq!(pair(813000), (None, Some("header.jpg".into())));
        assert_eq!(pair(578080), (None, Some("def/library_header.jpg".into())));
        assert_eq!(pair(1), (None, None));
        assert_eq!(pair(480), (None, None));
    }
    /// The owner's records: demos say `"type": "Demo"` and name their
    /// full game in `common.parent`; test and experimental servers and Spacewar say "Game"
    /// and name none.
    #[test]
    fn variant_kind_from_record_and_name() {
        let temp = tempfile::tempdir().unwrap();
        cache(
            temp.path(),
            &records_file(&[
                (
                    219,
                    json!({"appid": "219", "common": {"name": "Half-Life 2: Demo",
                        "type": "Demo", "parent": "220"}}),
                ),
                (
                    410,
                    json!({"appid": "410", "common": {"name": "Portal: First Slice",
                        "type": "demo", "parent": "400"}}),
                ),
                (
                    9001,
                    json!({"appid": "9001", "common": {"name": "Old Demo", "type": "Demo"}}),
                ),
                (
                    9002,
                    json!({"appid": "9002", "common": {"name": "Odd", "type": "Game",
                        "parent": "9003"}}),
                ),
                (
                    439700,
                    json!({"appid": "439700", "common": {"name": "H1Z1: Test Server",
                        "type": "Game"}}),
                ),
                (
                    9004,
                    json!({"appid": "9004", "common": {"name": "Game Playtest",
                        "type": "Beta", "parent": "9005"}}),
                ),
                (
                    9006,
                    json!({"appid": "9006", "common": {"name": "Linked", "type": "Game"},
                        "extended": {"demoofappid": "9007"}}),
                ),
                (
                    9008,
                    json!({"appid": "9008", "common": {"name": "Linked Playtest",
                        "type": "Game"}, "extended": {"demoofappid": "9009"}}),
                ),
                (
                    578080,
                    json!({"appid": "578080", "common": {"name": "PUBG", "type": "Game",
                        "parent": "0"}}),
                ),
                (
                    480,
                    json!({"appid": "480", "common": {"name": "Spacewar", "type": "Game"}}),
                ),
            ]),
        );
        let assets = library_assets(
            temp.path(),
            &BTreeSet::from([219, 410, 9001, 9002, 9004, 9006, 9008, 439700, 578080, 480]),
        );
        let kind = |app: u32, name: &str| variant_kind(app, name, assets.get(&app));
        assert!(assets[&219].demo && assets[&410].demo && assets[&9001].demo);
        // `common.parent` only links a demo to its game; it does not make one.
        assert!(!assets[&9002].demo && !assets[&9004].demo);
        assert_eq!(kind(9002, "Odd"), None);
        assert_eq!(assets[&9002].parent, Some(9003));
        // A playtest with a parent is a test version, not a demo.
        assert_eq!(kind(9004, "Game Playtest"), Some(VariantKind::Test));
        // `extended.demoofappid` makes a demo, after the test name rules.
        assert!(assets[&9006].demo_of && !assets[&9006].demo);
        assert_eq!(kind(9006, "Linked"), Some(VariantKind::Demo));
        assert_eq!(kind(9008, "Linked Playtest"), Some(VariantKind::Test));
        assert!(!assets[&439700].demo && !assets[&578080].demo && !assets[&480].demo);
        assert_eq!(kind(219, "Half-Life 2: Demo"), Some(VariantKind::Demo));
        assert_eq!(kind(410, "Portal: First Slice"), Some(VariantKind::Demo));
        assert_eq!(kind(9001, "Old Demo"), Some(VariantKind::Demo));
        assert_eq!(kind(439700, "H1Z1: Test Server"), Some(VariantKind::Test));
        assert_eq!(kind(480, "Spacewar"), Some(VariantKind::Test));
        assert_eq!(kind(578080, "PUBG"), None);
        assert_eq!(assets[&219].parent, Some(220));
        assert_eq!(VariantKind::Demo.as_str(), "demo");
        assert_eq!(VariantKind::Test.as_str(), "test");
    }
    #[test]
    fn variant_kind_by_name_alone() {
        let test = |name: &str| variant_kind(1, name, None);
        for name in [
            "PUBG: Test Server",
            "PUBG: Experimental Server",
            "Realm Royale - Test Server",
            "Some Game Test Server",
            "Game: Public Test",
            "Game - PTS",
            "game pts",
            "Game Playtest",
            "Game: PLAYTEST",
            "Game Benchmark",
            "Game Dedicated Server",
        ] {
            assert_eq!(test(name), Some(VariantKind::Test), "{name}");
        }
        for name in [
            "Concepts",
            "Playtester",
            "Benchmarks of Doom",
            "Test Server",
            "Dedicated Server Simulator",
            "Half-Life 2",
            "",
        ] {
            assert_eq!(test(name), None, "{name}");
        }
        assert_eq!(variant_kind(480, "Anything", None), Some(VariantKind::Test));
    }
    #[test]
    fn library_assets_none_without_record() {
        let temp = tempfile::tempdir().unwrap();
        assert!(
            library_assets(temp.path(), &BTreeSet::from([219])).is_empty(),
            "no cache: nothing was read"
        );
        cache(
            temp.path(),
            &records_file(&[(219, json!({"appid": "219", "common": {"name": "Demo"}}))]),
        );
        let assets = library_assets(temp.path(), &BTreeSet::from([219, 440]));
        assert_eq!(assets[&219], LibraryAssets::default());
        cache(temp.path(), b"not a cache");
        assert!(library_assets(temp.path(), &BTreeSet::from([219])).is_empty());
    }
    #[test]
    fn library_assets_omits_apps_without_a_record() {
        // A stale cache (Steam client not run since a purchase) lacks the app: nothing is
        // known about its art, which is not the same as "no cover".
        let temp = tempfile::tempdir().unwrap();
        cache(
            temp.path(),
            &records_file(&[with_assets(
                620,
                json!({"library_capsule": {"image": {"english": "library_600x900.jpg"}}}),
            )]),
        );
        let assets = library_assets(temp.path(), &BTreeSet::from([620, 440]));
        assert!(assets.contains_key(&620));
        assert!(!assets.contains_key(&440), "{assets:?}");
    }
    #[test]
    fn library_assets_rejects_unsafe_paths() {
        let temp = tempfile::tempdir().unwrap();
        let long = format!("{}/library_capsule.jpg", "a".repeat(200));
        let unsafe_paths = [
            "../library_capsule.jpg",
            "abc/../../library_capsule.jpg",
            "/etc/library_capsule.jpg",
            "abc\\library_capsule.jpg",
            long.as_str(),
        ];
        let mut records: Vec<_> = unsafe_paths
            .iter()
            .enumerate()
            .map(|(i, path)| {
                with_assets(
                    100 + i as u32,
                    json!({"library_capsule": {"image": {"english": path}}}),
                )
            })
            .collect();
        // A safe sibling in the same file proves the records were parsed at all.
        records.push(with_assets(
            99,
            json!({"library_capsule": {"image": {"english": "abc/library_capsule.jpg"}}}),
        ));
        cache(temp.path(), &records_file(&records));
        let apps = (99..100 + unsafe_paths.len() as u32).collect();
        let mut found = library_assets(temp.path(), &apps);
        assert_eq!(
            found
                .remove(&99)
                .and_then(|assets| assets.capsule)
                .as_deref(),
            Some("abc/library_capsule.jpg")
        );
        assert_eq!(found.len(), unsafe_paths.len());
        for (app, assets) in found {
            assert_eq!(assets.capsule, None, "app {app}");
        }
    }
    #[test]
    fn rejects_oversized_files_records_strings_and_key_nesting() {
        let temp = tempfile::tempdir().unwrap();
        cache(temp.path(), &fixture(40));
        OpenOptions::new()
            .write(true)
            .open(temp.path().join("appcache/appinfo.vdf"))
            .unwrap()
            .set_len(MAX_FILE + 1)
            .unwrap();
        assert!(
            read_app(temp.path(), "620")
                .unwrap_err()
                .to_string()
                .contains("too large")
        );
        let mut bytes = fixture(41);
        let offset = u64::from_le_bytes(bytes[8..16].try_into().unwrap()) as usize;
        bytes[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        cache(temp.path(), &bytes);
        assert!(read_app(temp.path(), "620").is_err());
        let mut bytes = vec![b'a'; MAX_STRING + 1];
        bytes.push(0);
        assert!(
            Binary {
                bytes: &bytes,
                position: 0,
                strings: None,
                keys: 0
            }
            .string()
            .is_err()
        );
        let mut bytes = vec![];
        for _ in 0..MAX_DEPTH + 2 {
            bytes.extend([0, b'x', 0]);
        }
        bytes.extend(std::iter::repeat_n(8, MAX_DEPTH + 3));
        assert!(
            Binary {
                bytes: &bytes,
                position: 0,
                strings: None,
                keys: 0
            }
            .object(0)
            .is_err()
        );
    }
}
