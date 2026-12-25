//! Which files in a game's folder are Amazon's, so an uninstall leaves everything else. nile
//! keeps Amazon's file list of the installed build. Its own uninstall deletes every
//! listed file without looking at it, a changed config included, and it cannot forget a game
//! without doing so; the files and its two records are removed here instead. How nile reads
//! and keeps them was studied in its source (GPL-3.0, 1.2.0: `models/manifest.py`,
//! `utils/uninstall.py`, `utils/config.py`); none of its code is here.
use crate::files::{self, Data, VERSION};
use anyhow::{Context, Result};
use mygs_store_contract::own_files::{self, StoreFile, Sum};
use mygs_store_contract::protobuf::{Field, fields};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};

/// More than any real list unpacked; a damaged one must not fill the memory.
const LIMIT: u64 = 256 * 1024 * 1024;

fn first<'a>(message: &'a [u8], id: u64) -> Option<Field<'a>> {
    fields(message)?
        .into_iter()
        .find_map(|(found, field)| (found == id).then_some(field))
}

/// Amazon's list: the header's length, the header (which names the packing), then the list.
/// Only SHA-256 sums prove a file; one with another sum is left out, so it stays.
fn listed(raw: &[u8]) -> Option<Vec<StoreFile>> {
    let (length, rest) = raw.split_at_checked(4)?;
    let length = u32::from_be_bytes(length.try_into().ok()?);
    let (header, body) = rest.split_at_checked(usize::try_from(length).ok()?)?;
    let packing = first(header, 1).and_then(|settings| first(settings.bytes()?, 1)?.number());
    let list = match packing.unwrap_or(0) {
        0 => body.to_vec(),
        1 => {
            let decoder = xz2::stream::Stream::new_auto_decoder(LIMIT, 0).ok()?;
            let mut list = Vec::new();
            xz2::read::XzDecoder::new_stream(body, decoder)
                .take(LIMIT + 1)
                .read_to_end(&mut list)
                .ok()?;
            (list.len() as u64 <= LIMIT).then_some(list)?
        }
        _ => return None,
    };
    // nile installs the first package.
    let package = first(&list, 1)?.bytes()?;
    let mut out = Vec::new();
    for (id, file) in fields(package)? {
        if id != 2 {
            continue;
        }
        let (mut path, mut size, mut sum) = (None, 0, None);
        for (id, field) in fields(file.bytes()?)? {
            match id {
                1 => path = Some(std::str::from_utf8(field.bytes()?).ok()?),
                3 => size = field.number()?,
                5 => {
                    let hash = field.bytes()?;
                    let sha256 = first(hash, 1).is_none_or(|kind| kind.number() == Some(0));
                    let value = first(hash, 2).and_then(|value| value.bytes());
                    sum = value.filter(|value| sha256 && value.len() == 32);
                }
                _ => {}
            }
        }
        if let (Some(path), Some(sum)) = (path, sum) {
            let sum = sum.iter().map(|b| format!("{b:02x}")).collect();
            let path = path.replace('\\', "/");
            out.push(StoreFile::whole(path, size, Sum::Sha256(sum)));
        }
    }
    Some(out)
}

impl Data {
    fn nile_list(&self, game: &str) -> PathBuf {
        self.nile_dir().join(format!("manifests/{game}.raw"))
    }

    fn saved_list(&self, game: &str) -> PathBuf {
        self.0.join("lists").join(format!("{game}.json"))
    }

    /// Everything known to be Amazon's in the game's folder: nile's list, and with it the one
    /// saved before an update, a check or an uninstall that did not finish. `None` without any.
    fn own_files(&self, game: &str) -> Option<Vec<StoreFile>> {
        let mut own = files::read_bytes(&self.nile_list(game))
            .and_then(|raw| listed(&raw))
            .unwrap_or_default();
        if let Some(mut saved) = files::read(&self.saved_list(game))
            && let Ok(saved) = serde_json::from_value::<Vec<StoreFile>>(saved["files"].take())
        {
            own.extend(saved);
        }
        own.sort();
        own.dedup();
        (!own.is_empty()).then_some(own)
    }

    /// `own_files`, saved before nile or an uninstall changes the folder. nile's own list
    /// changes under a check too: it then takes the newest build's.
    // shortcut: the files a stopped update already brought are in no list on this machine
    // (Amazon gives it only to a signed-in nile) and stay after an uninstall. Upgrade if nile
    // ever writes the new list before the files.
    pub fn note_own_files(&self, game: &str, begun: bool) -> Result<Option<Vec<StoreFile>>> {
        let own = self.own_files(game);
        if let Some(own) = &own {
            files::write(
                &self.saved_list(game),
                &json!({"version": VERSION, "begun": begun, "files": own}),
            )?;
        }
        Ok(own)
    }

    /// Whether an uninstall of the installed copy has begun to remove files.
    pub fn uninstall_begun(&self, game: &str) -> bool {
        files::read(&self.saved_list(game)).is_some_and(|saved| saved["begun"] == true)
    }

    /// The saved list belongs to a copy that is gone.
    pub fn forget_saved_list(&self, game: &str) {
        let _ = std::fs::remove_file(self.saved_list(game));
    }

    /// Before a new download: nile takes a game whose list is there for complete.
    pub fn forget_lists(&self, game: &str) {
        let _ = std::fs::remove_file(self.nile_list(game));
        self.forget_saved_list(game);
    }

    fn forgotten(&self) -> PathBuf {
        self.0.join("forgotten")
    }

    /// Whether the game was uninstalled and not installed since, whatever nile's file says.
    pub fn is_forgotten(&self, game: &str) -> bool {
        self.forgotten().join(game).exists()
    }

    /// Makes nile forget the game, as its uninstall does last: its record, then its list. The
    /// saved list stays until the next download, so an uninstall cut short here can finish.
    ///
    /// A nile that runs for another game keeps the records it read at its start and writes
    /// them back at its end, so the game is marked too, and `Inner::drop_forgotten` follows
    /// this and each run.
    pub fn forget_game(&self, game: &str) -> Result<()> {
        files::write(&self.forgotten().join(game), &json!({"version": VERSION}))?;
        match std::fs::remove_file(self.nile_list(game)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(e).context("nile's list was not removed")
            }
            _ => Ok(()),
        }
    }

    /// Takes the uninstalled games out of nile's records, but not those in `installing`: their
    /// nile may have written the new record already. A file nile is writing now is left for the
    /// next run's end; until then the mark hides the game.
    pub fn drop_forgotten(&self, installing: &BTreeSet<String>) {
        let path = self.nile("installed.json");
        let Some(Value::Array(mut games)) = files::read(&path) else {
            return;
        };
        let before = games.len();
        games.retain(|entry| {
            entry["id"]
                .as_str()
                .is_none_or(|id| installing.contains(id) || !self.is_forgotten(id))
        });
        if games.len() < before
            && let Err(e) = files::write(&path, &Value::Array(games))
        {
            mygs_library::log::line("amazon", &format!("nile's records not updated: {e:#}"));
        }
    }

    /// nile installed or imported the game in `folder`: its record counts again. One that names
    /// another place is the old one, written back by a run that started before the uninstall.
    pub fn remember_game(&self, game: &str, folder: &Path) {
        let recorded = files::read(&self.nile("installed.json")).is_some_and(|games| {
            games.as_array().is_some_and(|games| {
                games.iter().any(|entry| {
                    entry["id"] == game
                        && entry["path"]
                            .as_str()
                            .is_some_and(|path| Path::new(path) == folder)
                })
            })
        });
        if recorded {
            let _ = std::fs::remove_file(self.forgotten().join(game));
        }
    }

    fn kept_path(&self, game: &str) -> PathBuf {
        self.0.join("kept").join(format!("{game}.json"))
    }

    /// What `remember` wrote: `left_alone` names each folder by its identity, `paths` by the path
    /// alone (no creation times there, or an older entry).
    fn kept(&self, game: &str) -> Value {
        let kept = files::read(&self.kept_path(game));
        kept.filter(Value::is_object).unwrap_or_else(|| json!({}))
    }

    fn remember(&self, game: &str, list: &str, entry: Value) -> Result<()> {
        let mut kept = self.kept(game);
        kept["version"] = json!(VERSION);
        let mut entries = kept[list].as_array().cloned().unwrap_or_default();
        if !entries.contains(&entry) {
            entries.push(entry);
        }
        kept[list] = json!(entries);
        files::write(&self.kept_path(game), &kept)
    }

    /// An uninstall or a cancel left files in `folder`: a new download may go there, but not into
    /// another folder at that path later. An empty one needs no record.
    pub fn keep_folder(&self, game: &str, folder: &Path) -> Result<()> {
        if own_files::is_empty_folder(folder) {
            return Ok(());
        }
        match own_files::folder_identity(folder) {
            Some(identity) => {
                let entry = json!({"path": folder, "identity": identity});
                self.remember(game, "left_alone", entry)
            }
            None => self.remember(game, "paths", json!(folder)),
        }
    }

    /// A discard found `folder` missing, or not to be the one its download's `marker` names. A
    /// new download may fill it only once it is that folder. A marker that cannot tell counts
    /// for the folder that is there now, and for none that comes later.
    pub fn keep_left_alone(&self, game: &str, folder: &Path, marker: &Value) -> Result<()> {
        match &marker["identity"] {
            Value::String(identity) => {
                let entry = json!({"path": folder, "identity": identity});
                self.remember(game, "left_alone", entry)
            }
            _ if folder.exists() => self.keep_folder(game, folder),
            _ => Ok(()),
        }
    }

    /// A download run ended early. One that brought no file leaves no marker, so that nothing
    /// put into its folder later counts as the download's.
    pub fn drop_empty_download(&self, game: &str) -> Result<()> {
        let marker = files::read(&self.partial(game)).unwrap_or_default();
        let Some(folder) = marker["path"].as_str().map(PathBuf::from) else {
            return Ok(());
        };
        if !own_files::brought_nothing(&marker, &folder) {
            return Ok(());
        }
        if folder.exists() {
            self.keep_folder(game, &folder)?;
        }
        std::fs::remove_file(self.partial(game)).context("the marker was not removed")
    }

    /// Whether a download of `game` may write into `folder`: nothing is there, it is the folder an
    /// unfinished download of it made (a marker that cannot tell counts by its path), or an uninstall or a cancel of the game left it.
    pub fn may_fill(&self, game: &str, folder: &Path) -> bool {
        let kept = self.kept(game);
        let list = |name: &str| kept[name].as_array().into_iter().flatten();
        let names = |entry: &Value| {
            entry.as_str().map(Path::new).is_some_and(|kept| {
                kept == folder
                    || matches!((kept.canonicalize(), folder.canonicalize()),
                        (Ok(a), Ok(b)) if a == b)
            })
        };
        !folder.exists()
            || own_files::is_empty_folder(folder)
            || files::read(&self.partial(game)).is_some_and(|marker| {
                let identity = marker["identity"].as_str();
                marker["path"].as_str().map(Path::new) == Some(folder)
                    && identity.is_none_or(|identity| own_files::made_at(identity, folder))
            })
            || list("paths").any(names)
            || list("left_alone").any(|entry| {
                names(&entry["path"])
                    && entry["identity"]
                        .as_str()
                        .is_some_and(|identity| own_files::made_at(identity, folder))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn field(id: u8, bytes: &[u8]) -> Vec<u8> {
        assert!(bytes.len() < 128);
        [&[id << 3 | 2, bytes.len() as u8], bytes].concat()
    }

    fn list() -> Vec<u8> {
        let hash = |kind: u8| [&[8, kind][..], &field(2, &[0xab; 32])].concat();
        let own = [field(1, b"bin\\x/a"), vec![3 << 3, 9], field(5, &hash(0))].concat();
        let other = [field(1, b"b"), vec![3 << 3, 9], field(5, &hash(1))].concat();
        let package = [field(1, b"p"), field(2, &own)].concat();
        let package = [package, field(2, &other)].concat();
        field(1, &package)
    }

    fn packed(packing: u8, body: &[u8]) -> Vec<u8> {
        let header = field(1, &[8, packing]);
        [&(header.len() as u32).to_be_bytes()[..], &header, body].concat()
    }

    #[test]
    fn amazons_list_is_read_plain_and_packed() {
        let mut xz = xz2::write::XzEncoder::new(vec![], 6);
        xz.write_all(&list()).unwrap();
        let options = xz2::stream::LzmaOptions::new_preset(6).unwrap();
        let old = xz2::stream::Stream::new_lzma_encoder(&options).unwrap();
        let mut lzma = xz2::write::XzEncoder::new_stream(vec![], old);
        lzma.write_all(&list()).unwrap();
        let want = [StoreFile::whole("bin/x/a", 9, Sum::Sha256("ab".repeat(32)))];
        for raw in [
            packed(0, &list()),
            packed(1, &xz.finish().unwrap()),
            packed(1, &lzma.finish().unwrap()),
        ] {
            assert_eq!(listed(&raw).unwrap(), want);
            assert!(listed(&raw[..raw.len() - 9]).is_none(), "cut short");
        }
        assert!(listed(&packed(2, &list())).is_none());
        assert!(listed(b"").is_none());
    }
}
