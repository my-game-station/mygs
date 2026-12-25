//! Hash-aware MyGS content removal using Legendary's public `list-files --json` format.
//! No provider implementation is embedded. The caller holds its exclusive content lease.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::{
    collections::BTreeSet,
    ffi::{CString, OsStr},
    fs::{self, File, OpenOptions},
    io::Read,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        },
    },
    path::{Component, Path, PathBuf},
};

const MAX_MANIFEST: usize = 32 * 1024 * 1024;
const MAX_FILES: usize = 200_000;
const MAX_FILE: u64 = 512 * 1024 * 1024 * 1024;
const PLAN: &str = "uninstall-plan.json";
const PROGRESS: &str = "uninstall-progress.json";

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UninstallSummary {
    pub removed: u64,
    pub preserved: u64,
    pub missing: u64,
    pub reclaimed_bytes: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    device: u64,
    inode: u64,
}
impl Identity {
    fn of(file: &File) -> Result<Self> {
        let m = file.metadata()?;
        Ok(Self {
            device: m.dev(),
            inode: m.ino(),
        })
    }
    fn of_stat(s: &libc::stat) -> Self {
        Self {
            device: s.st_dev,
            inode: s.st_ino,
        }
    }
}
#[derive(Deserialize)]
struct ManifestFile {
    filename: String,
    sha_hash: String,
    file_size: u64,
    #[serde(default)]
    install_tags: Vec<String>,
    #[serde(default)]
    flags: u32,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    filename: String,
    sha1: String,
    size: u64,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u32,
    transaction: String,
    app: String,
    install_dir: PathBuf,
    root: Identity,
    files: Vec<Entry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    registration_hash: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ActiveRemoval {
    index: usize,
    parent: Identity,
    original: Identity,
    temporary: String,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Progress {
    transaction: String,
    next: usize,
    active: Option<ActiveRemoval>,
    files_applied: bool,
    summary: UninstallSummary,
}

fn remove_progress(journal: &Path) -> Result<()> {
    match fs::remove_file(journal.join(PROGRESS)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub struct UninstallPlan {
    journal_dir: PathBuf,
    record: Record,
    progress: Progress,
}
impl UninstallPlan {
    /// Reuses existing authority before considering a new manifest. A retry must
    /// never replace the originally installed file hashes with a newer release.
    pub fn prepare(
        journal_dir: &Path,
        app: &str,
        install_dir: &Path,
        manifest: &[u8],
        selected_tags: &[String],
    ) -> Result<Self> {
        Self::prepare_inner(journal_dir, app, install_dir, manifest, selected_tags, None)
    }
    fn prepare_inner(
        journal_dir: &Path,
        app: &str,
        install_dir: &Path,
        manifest: &[u8],
        selected_tags: &[String],
        registration: Option<&serde_json::Value>,
    ) -> Result<Self> {
        valid_app(app)?;
        ensure!(
            !journal_dir.starts_with(install_dir),
            "Epic uninstall journal must be separate from game content"
        );
        let registration_hash = registration.map(registration_digest).transpose()?;
        if let Some(plan) = Self::load(journal_dir, app)? {
            ensure!(
                plan.install_dir() == install_dir,
                // The store contract code installation-changed depends on this text (contract.rs `classify`).
                "Epic uninstall installation changed; original plan retained"
            );
            if let Some(registration) = registration {
                plan.validate_registration(registration)?;
            }
            return Ok(plan);
        }
        ensure!(
            manifest.len() <= MAX_MANIFEST,
            "Epic uninstall manifest is too large"
        );
        let incoming: Vec<ManifestFile> =
            serde_json::from_slice(manifest).context("Invalid Epic uninstall manifest")?;
        ensure!(
            incoming.len() <= MAX_FILES && selected_tags.len() <= 1024,
            "Epic uninstall manifest exceeds its limits"
        );
        for tag in selected_tags {
            valid_tag(tag)?;
        }
        let mut names = BTreeSet::new();
        let mut files = Vec::new();
        let mut total = 0u64;
        for entry in incoming {
            valid_relative(&entry.filename)?;
            ensure!(
                names.insert(entry.filename.to_lowercase()),
                "Epic uninstall manifest has duplicate file paths"
            );
            ensure!(
                valid_hash(&entry.sha_hash)
                    && entry.file_size <= MAX_FILE
                    && entry.flags <= 255
                    && entry.install_tags.len() <= 1024,
                "Invalid Epic uninstall file metadata"
            );
            for tag in &entry.install_tags {
                valid_tag(tag)?;
            }
            total = total
                .checked_add(entry.file_size)
                .context("Epic uninstall manifest exceeds its limits")?;
            ensure!(
                total <= 2 * 1024 * 1024 * 1024 * 1024,
                "Epic uninstall manifest exceeds its limits"
            );
            if entry.install_tags.is_empty()
                || entry
                    .install_tags
                    .iter()
                    .any(|tag| selected_tags.contains(tag))
            {
                files.push(Entry {
                    filename: entry.filename,
                    sha1: entry.sha_hash.to_ascii_lowercase(),
                    size: entry.file_size,
                });
            }
        }
        let root = open_absolute_directory(install_dir)?;
        ensure!(
            root.metadata()?.uid() == unsafe { libc::geteuid() },
            "Epic installation belongs to another user"
        );
        let mut nonce = [0u8; 16];
        File::open("/dev/urandom")?.read_exact(&mut nonce)?;
        let transaction = nonce.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let record = Record {
            version: 1,
            transaction: transaction.clone(),
            app: app.into(),
            install_dir: install_dir.into(),
            root: Identity::of(&root)?,
            files,
            registration_hash,
        };
        let progress = Progress {
            transaction,
            ..Default::default()
        };
        private_journal(journal_dir, true)?;
        // Serialize the immutable authority before any payload file can change.
        ensure!(
            !journal_dir.join(PLAN).try_exists()?,
            "Another Epic uninstall plan appeared; retry"
        );
        // Completion can leave a checkpoint behind after durably retiring its plan.
        // Remove it before publishing new authority with a different transaction.
        remove_progress(journal_dir)?;
        File::open(journal_dir)?.sync_all()?;
        crate::files::write_json(&journal_dir.join(PLAN), &record)?;
        File::open(journal_dir)?.sync_all()?;
        let plan = Self {
            journal_dir: journal_dir.into(),
            record,
            progress,
        };
        plan.persist()?;
        Ok(plan)
    }
    pub fn prepare_registered(
        journal_dir: &Path,
        app: &str,
        install_dir: &Path,
        manifest: &[u8],
        selected_tags: &[String],
        registration: &serde_json::Value,
    ) -> Result<Self> {
        Self::prepare_inner(
            journal_dir,
            app,
            install_dir,
            manifest,
            selected_tags,
            Some(registration),
        )
    }
    pub fn validate_registration(&self, registration: &serde_json::Value) -> Result<()> {
        let expected=self.record.registration_hash.as_deref().context("Epic uninstall plan has no reviewed registration identity; original files were retained")?;
        ensure!(
            registration_digest(registration)? == expected,
            "Epic installation registration changed; original uninstall authority was retained"
        );
        Ok(())
    }
    pub fn registration_pinned(&self) -> bool {
        self.record.registration_hash.is_some()
    }
    pub fn load(journal_dir: &Path, app: &str) -> Result<Option<Self>> {
        valid_app(app)?;
        if !private_journal(journal_dir, false)? {
            return Ok(None);
        }
        let Some(record) = read_private::<Record>(&journal_dir.join(PLAN))? else {
            return Ok(None);
        };
        ensure!(
            record.version == 1
                && record.app == app
                && valid_transaction(&record.transaction)
                && record.files.len() <= MAX_FILES
                && record.registration_hash.as_ref().is_none_or(
                    |hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                ),
            "Epic uninstall authority is invalid"
        );
        validate_absolute(&record.install_dir)?;
        ensure!(
            !journal_dir.starts_with(&record.install_dir),
            "Epic uninstall journal must be separate from game content"
        );
        let mut names = BTreeSet::new();
        let mut total = 0u64;
        for entry in &record.files {
            valid_relative(&entry.filename)?;
            ensure!(
                valid_hash(&entry.sha1)
                    && entry.size <= MAX_FILE
                    && names.insert(entry.filename.to_lowercase()),
                "Epic uninstall authority contains invalid files"
            );
            total = total
                .checked_add(entry.size)
                .context("Epic uninstall authority exceeds its limits")?;
            ensure!(
                total <= 2 * 1024 * 1024 * 1024 * 1024,
                "Epic uninstall authority exceeds its limits"
            );
        }
        let progress =
            read_private::<Progress>(&journal_dir.join(PROGRESS))?.unwrap_or_else(|| Progress {
                transaction: record.transaction.clone(),
                ..Default::default()
            });
        ensure!(
            progress.transaction == record.transaction
                && progress.next <= record.files.len()
                && progress.summary.reclaimed_bytes
                    <= record
                        .files
                        .iter()
                        .take(progress.next)
                        .map(|entry| entry.size)
                        .sum::<u64>()
                && progress
                    .summary
                    .removed
                    .checked_add(progress.summary.preserved)
                    .and_then(|n| n.checked_add(progress.summary.missing))
                    == Some(progress.next as u64)
                && (!progress.files_applied
                    || (progress.next == record.files.len() && progress.active.is_none())),
            "Epic uninstall progress is invalid"
        );
        if let Some(active) = &progress.active {
            ensure!(
                active.index == progress.next
                    && active.index < record.files.len()
                    && active.temporary == temporary_name(&record.transaction, active.index),
                "Epic uninstall recovery identity changed"
            );
        }
        Ok(Some(Self {
            journal_dir: journal_dir.into(),
            record,
            progress,
        }))
    }
    pub fn app(&self) -> &str {
        &self.record.app
    }
    pub fn install_dir(&self) -> &Path {
        &self.record.install_dir
    }
    pub fn files_applied(&self) -> bool {
        self.progress.files_applied
    }
    pub fn apply(&mut self, cancelled: &dyn Fn() -> bool) -> Result<UninstallSummary> {
        self.apply_with_hook(cancelled, &mut || {})
    }
    fn apply_with_hook(
        &mut self,
        cancelled: &dyn Fn() -> bool,
        hook: &mut dyn FnMut(),
    ) -> Result<UninstallSummary> {
        ensure!(
            !cancelled(),
            "Epic uninstall cancelled; original plan retained"
        );
        match self.open_root() {
            Ok(_) => {}
            Err(error) if self.progress.files_applied && self.can_prune() && missing(&error) => {}
            Err(error) => return Err(error),
        }
        if self.progress.files_applied {
            return Ok(self.progress.summary.clone());
        }
        while self.progress.next < self.record.files.len() {
            ensure!(
                !cancelled(),
                "Epic uninstall cancelled; original plan retained"
            );
            let entry = self.record.files[self.progress.next].clone();
            let outcome = if let Some(active) = self.progress.active.clone() {
                self.finish_active(&entry, &active, cancelled)?
            } else {
                self.remove_entry(&entry, cancelled, hook)?
            };
            match outcome {
                Outcome::Removed => {
                    self.progress.summary.removed += 1;
                    self.progress.summary.reclaimed_bytes += entry.size;
                }
                Outcome::Preserved => self.progress.summary.preserved += 1,
                Outcome::Missing => self.progress.summary.missing += 1,
            }
            self.progress.next += 1;
            self.progress.active = None;
            self.persist()?;
        }
        self.progress.files_applied = true;
        self.persist()?;
        Ok(self.progress.summary.clone())
    }
    /// Call only after Legendary `--keep-files` and canonical registry publication
    /// have both succeeded.
    pub fn complete(self) -> Result<()> {
        self.complete_with_hook(|| {})
    }
    fn complete_with_hook(self, between_removals: impl FnOnce()) -> Result<()> {
        ensure!(
            self.progress.files_applied && self.progress.active.is_none(),
            "Epic uninstall files are not settled"
        );
        let current = Self::load(&self.journal_dir, &self.record.app)?
            .context("Epic uninstall plan disappeared")?;
        ensure!(
            current.record.transaction == self.record.transaction
                && current.progress.files_applied
                && current.progress.active.is_none(),
            "Epic uninstall plan changed before completion"
        );
        if current.can_prune() {
            current.prune_empty_directories()?;
        }
        // Retire deletion authority before losing the checkpoint that says it was applied.
        fs::remove_file(self.journal_dir.join(PLAN))?;
        File::open(&self.journal_dir)?.sync_all()?;
        between_removals();
        remove_progress(&self.journal_dir)?;
        File::open(&self.journal_dir)?.sync_all()?;
        Ok(())
    }
    fn can_prune(&self) -> bool {
        self.progress.summary.removed > 0 || self.progress.summary.missing > 0
    }
    fn prune_empty_directories(&self) -> Result<()> {
        // Keep the reviewed inode open until the root's directory entry is checked.
        let _root = match self.open_root() {
            Ok(root) => root,
            Err(error) if missing(&error) => return Ok(()),
            Err(error) => return Err(error),
        };
        let mut directories = BTreeSet::new();
        for entry in &self.record.files {
            for (depth, (end, _)) in entry.filename.match_indices('/').enumerate() {
                directories.insert((depth, &entry.filename[..end]));
            }
        }
        for (_, relative) in directories.into_iter().rev() {
            match self.parent(relative) {
                Ok((parent, name)) => remove_empty_directory_at(&parent, &name)?,
                Err(error) if directory_removal_skips(&error) => {}
                Err(error) => return Err(error),
            }
        }
        let install_dir = &self.record.install_dir;
        if let (Some(parent), Some(name)) = (install_dir.parent(), install_dir.file_name()) {
            let parent = match open_absolute_directory(parent) {
                Ok(parent) => parent,
                Err(error) if missing(&error) => return Ok(()),
                Err(error) => return Err(error),
            };
            let name = cstring(name)?;
            if let Some(stat) = stat_at(&parent, &name)? {
                ensure!(
                    Identity::of_stat(&stat) == self.record.root,
                    "Epic installation moved or changed; uninstall plan retained"
                );
                remove_empty_directory_at(&parent, &name)?;
            }
        }
        Ok(())
    }
    fn persist(&self) -> Result<()> {
        private_journal(&self.journal_dir, false)?;
        crate::files::write_json(&self.journal_dir.join(PROGRESS), &self.progress)?;
        File::open(&self.journal_dir)?.sync_all()?;
        Ok(())
    }
    fn open_root(&self) -> Result<File> {
        let root = open_absolute_directory(&self.record.install_dir)?;
        ensure!(
            Identity::of(&root)? == self.record.root,
            "Epic installation moved or changed; uninstall plan retained"
        );
        Ok(root)
    }
    fn parent(&self, relative: &str) -> Result<(File, CString)> {
        let mut directory = self.open_root()?;
        let parts = relative.split('/').collect::<Vec<_>>();
        for part in &parts[..parts.len() - 1] {
            directory = open_directory_at(&directory, OsStr::new(part))?;
        }
        Ok((directory, cstring(OsStr::new(parts.last().unwrap()))?))
    }
    fn remove_entry(
        &mut self,
        entry: &Entry,
        cancelled: &dyn Fn() -> bool,
        hook: &mut dyn FnMut(),
    ) -> Result<Outcome> {
        let (parent, name) = match self.parent(&entry.filename) {
            Ok(parent) => parent,
            Err(e) if missing(&e) => return Ok(Outcome::Missing),
            Err(e) if link_or_nondirectory(&e) => return Ok(Outcome::Preserved),
            Err(e) => return Err(e),
        };
        let Some(before) = stat_at(&parent, &name)? else {
            return Ok(Outcome::Missing);
        };
        if !regular(&before) || before.st_nlink != 1 {
            return Ok(Outcome::Preserved);
        }
        let mut file = match open_file_at(&parent, &name) {
            Ok(file) => file,
            Err(e) if missing(&e) => return Ok(Outcome::Missing),
            Err(e) if link_or_nondirectory(&e) => return Ok(Outcome::Preserved),
            Err(e) => return Err(e),
        };
        let Some(verified) = hash_matches(&mut file, entry, cancelled)? else {
            return Ok(Outcome::Preserved);
        };
        if signature(&before) != signature(&verified) {
            return Ok(Outcome::Preserved);
        }
        hook();
        let (fresh_parent, fresh_name) = self.parent(&entry.filename)?;
        ensure!(
            Identity::of(&fresh_parent)? == Identity::of(&parent)?,
            "Epic uninstall directory changed; files retained"
        );
        let Some(current) = stat_at(&fresh_parent, &fresh_name)? else {
            return Ok(Outcome::Missing);
        };
        if signature(&current) != signature(&verified) {
            return Ok(Outcome::Preserved);
        }
        let active = ActiveRemoval {
            index: self.progress.next,
            parent: Identity::of(&fresh_parent)?,
            original: Identity::of_stat(&verified),
            temporary: temporary_name(&self.record.transaction, self.progress.next),
        };
        self.progress.active = Some(active.clone());
        self.persist()?;
        ensure!(
            !cancelled(),
            "Epic uninstall cancelled; original plan retained"
        );
        rename_noreplace(
            &fresh_parent,
            &fresh_name,
            &cstring(OsStr::new(&active.temporary))?,
        )?;
        fresh_parent.sync_all()?;
        self.finish_active(entry, &active, cancelled)
    }
    fn finish_active(
        &mut self,
        entry: &Entry,
        active: &ActiveRemoval,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Outcome> {
        let (parent, original) = self.parent(&entry.filename)?;
        ensure!(
            Identity::of(&parent)? == active.parent,
            "Epic uninstall recovery directory changed; files retained"
        );
        let temporary = cstring(OsStr::new(&active.temporary))?;
        let Some(metadata) = stat_at(&parent, &temporary)? else {
            // Either rename never happened, or unlink finished before its checkpoint.
            self.progress.active = None;
            self.persist()?;
            return if stat_at(&parent, &original)?.is_some() {
                self.remove_entry(entry, cancelled, &mut || {})
            } else {
                Ok(Outcome::Missing)
            };
        };
        ensure!(
            Identity::of_stat(&metadata) == active.original,
            "Unexpected Epic uninstall recovery file was retained; review the game directory before continuing"
        );
        let verified = if regular(&metadata) && metadata.st_nlink == 1 {
            let mut file = open_file_at(&parent, &temporary)?;
            hash_matches(&mut file, entry, cancelled)?
        } else {
            None
        };
        let Some(verified) = verified else {
            // Never overwrite a newer original. Both names remain recoverable if
            // another application created a replacement while the file was moved.
            if stat_at(&parent, &original)?.is_none() {
                rename_noreplace(&parent, &temporary, &original)?;
                parent.sync_all()?;
                return Ok(Outcome::Preserved);
            }
            bail!(
                "A file changed during Epic uninstall. Both versions were retained; stop other file writers before recovery"
            );
        };
        let (fresh_parent, _) = self.parent(&entry.filename)?;
        ensure!(
            Identity::of(&fresh_parent)? == active.parent,
            "Epic uninstall recovery directory moved; files retained"
        );
        let current = stat_at(&fresh_parent, &temporary)?
            .context("Epic uninstall recovery file disappeared")?;
        ensure!(
            signature(&current) == signature(&verified),
            "Epic uninstall recovery file changed; files retained"
        );
        ensure!(
            !cancelled(),
            "Epic uninstall cancelled; original plan retained"
        );
        if unsafe { libc::unlinkat(fresh_parent.as_raw_fd(), temporary.as_ptr(), 0) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        fresh_parent.sync_all()?;
        Ok(Outcome::Removed)
    }
}
#[derive(Clone, Copy)]
enum Outcome {
    Removed,
    Preserved,
    Missing,
}
fn registration_digest(registration: &serde_json::Value) -> Result<String> {
    ensure!(
        registration.is_object(),
        "Invalid Epic installation registration"
    );
    let bytes = serde_json::to_vec(registration)?;
    ensure!(
        bytes.len() <= 1024 * 1024,
        "Epic installation registration exceeds its limit"
    );
    Ok(format!("{:x}", sha2::Sha256::digest(bytes)))
}
fn valid_app(app: &str) -> Result<()> {
    ensure!(
        !app.is_empty()
            && app.len() <= 256
            && app != "."
            && app != ".."
            && !app.starts_with('-')
            && app
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        "Invalid Epic uninstall identity"
    );
    Ok(())
}
fn valid_tag(tag: &str) -> Result<()> {
    ensure!(
        tag.len() <= 256 && !tag.chars().any(char::is_control),
        "Invalid Epic install tag"
    );
    Ok(())
}
fn valid_hash(hash: &str) -> bool {
    hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}
fn valid_transaction(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}
fn temporary_name(transaction: &str, index: usize) -> String {
    format!(".mygs-uninstall-{transaction}-{index}")
}
fn valid_relative(path: &str) -> Result<()> {
    ensure!(
        !path.is_empty()
            && path.len() <= 4096
            && !path.contains(['\\', ':'])
            && !path.chars().any(char::is_control),
        "Invalid Epic uninstall file path"
    );
    let parts = path.split('/').collect::<Vec<_>>();
    ensure!(
        parts.len() <= 64
            && parts.iter().all(|part| !part.is_empty()
                && *part != "."
                && *part != ".."
                && part.len() <= 255
                && !part.starts_with(".mygs-uninstall-")),
        "Invalid Epic uninstall file path"
    );
    Ok(())
}
fn validate_absolute(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute()
            && path.as_os_str().len() <= 4096
            && !path
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::CurDir)),
        "Invalid Epic uninstall directory"
    );
    Ok(())
}
fn private_journal(path: &Path, create: bool) -> Result<bool> {
    validate_absolute(path)?;
    for ancestor in path.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(m) => ensure!(
                !m.file_type().is_symlink(),
                "Epic uninstall journal cannot follow links"
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    if !path.try_exists()? {
        if !create {
            return Ok(false);
        }
        crate::files::private_dir(path)?;
    }
    let m = fs::symlink_metadata(path)?;
    ensure!(
        m.is_dir() && m.uid() == unsafe { libc::geteuid() } && m.permissions().mode() & 0o077 == 0,
        "Epic uninstall journal must be private and user-owned"
    );
    Ok(true)
}
fn read_private<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Option<T>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let m = file.metadata()?;
    ensure!(
        m.is_file()
            && m.uid() == unsafe { libc::geteuid() }
            && m.permissions().mode() & 0o077 == 0
            && m.len() <= MAX_MANIFEST as u64,
        "Invalid Epic uninstall journal"
    );
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_MANIFEST,
        "Epic uninstall journal is too large"
    );
    Ok(Some(
        serde_json::from_slice(&bytes).context("Invalid Epic uninstall journal")?,
    ))
}
fn cstring(value: &OsStr) -> Result<CString> {
    CString::new(value.as_bytes()).context("Invalid Epic uninstall path")
}
fn open_absolute_directory(path: &Path) -> Result<File> {
    validate_absolute(path)?;
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open("/")?;
    for part in path.components() {
        if let Component::Normal(name) = part {
            file = open_directory_at(&file, name)?;
        }
    }
    Ok(file)
}
fn open_directory_at(parent: &File, name: &OsStr) -> Result<File> {
    let name = cstring(name)?;
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        Err(std::io::Error::last_os_error().into())
    } else {
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}
fn open_file_at(parent: &File, name: &CString) -> Result<File> {
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        Err(std::io::Error::last_os_error().into())
    } else {
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}
fn remove_empty_directory_at(parent: &File, name: &CString) -> Result<()> {
    if unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) } != 0 {
        let error = std::io::Error::last_os_error().into();
        if !directory_removal_skips(&error) {
            return Err(error);
        }
    }
    Ok(())
}
fn directory_removal_skips(error: &anyhow::Error) -> bool {
    error.downcast_ref::<std::io::Error>().is_some_and(|error| {
        matches!(
            error.raw_os_error(),
            Some(libc::ENOTEMPTY | libc::EEXIST | libc::ENOTDIR | libc::ENOENT)
        )
    })
}
fn stat_at(parent: &File, name: &CString) -> Result<Option<libc::stat>> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    if unsafe {
        libc::fstatat(
            parent.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        let error = std::io::Error::last_os_error();
        if error.kind() == std::io::ErrorKind::NotFound {
            return Ok(None);
        }
        return Err(error.into());
    }
    Ok(Some(unsafe { stat.assume_init() }))
}
fn regular(stat: &libc::stat) -> bool {
    stat.st_mode & libc::S_IFMT == libc::S_IFREG
}
fn signature(stat: &libc::stat) -> (u64, u64, i64, i64, i64, i64, i64, u32, u64) {
    (
        stat.st_dev,
        stat.st_ino,
        stat.st_size,
        stat.st_mtime,
        stat.st_mtime_nsec,
        stat.st_ctime,
        stat.st_ctime_nsec,
        stat.st_mode,
        stat.st_nlink,
    )
}
fn hash_matches(
    file: &mut File,
    entry: &Entry,
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<libc::stat>> {
    let stat = |file: &File| -> Result<libc::stat> {
        let mut value = std::mem::MaybeUninit::<libc::stat>::uninit();
        ensure!(
            unsafe { libc::fstat(file.as_raw_fd(), value.as_mut_ptr()) } == 0,
            "Could not inspect Epic content file"
        );
        Ok(unsafe { value.assume_init() })
    };
    let before = stat(file)?;
    if !regular(&before)
        || before.st_nlink != 1
        || before.st_size < 0
        || before.st_size as u64 != entry.size
    {
        return Ok(None);
    }
    let mut hash = Sha1::new();
    let mut bytes = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        ensure!(
            !cancelled(),
            "Epic uninstall cancelled; original plan retained"
        );
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        bytes += count as u64;
        if bytes > entry.size {
            return Ok(None);
        }
        hash.update(&buffer[..count]);
    }
    let after = stat(file)?;
    Ok((bytes == entry.size
        && format!("{:x}", hash.finalize()) == entry.sha1
        && signature(&before) == signature(&after))
    .then_some(after))
}
fn rename_noreplace(parent: &File, from: &CString, to: &CString) -> Result<()> {
    if unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            parent.as_raw_fd(),
            from.as_ptr(),
            parent.as_raw_fd(),
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}
fn missing(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}
fn link_or_nondirectory(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|e| matches!(e.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sha1::{Digest, Sha1};
    use std::fs;
    fn manifest(entries: &[(&str, &str)]) -> Vec<u8> {
        serde_json::to_vec(&entries.iter().map(|(path,data)|json!({"filename":path,"sha_hash":format!("{:x}",Sha1::digest(data.as_bytes())),"file_size":data.len(),"install_tags":[],"flags":0})).collect::<Vec<_>>()).unwrap()
    }
    #[test]
    fn removes_only_original_bytes_and_keeps_modified_and_untracked_progress() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("game");
        fs::create_dir(&game).unwrap();
        fs::write(game.join("game.bin"), b"original").unwrap();
        fs::write(game.join("config.dat"), b"new progress").unwrap();
        fs::write(game.join("untracked.save"), b"latest").unwrap();
        let mut plan = UninstallPlan::prepare(
            &dir.path().join("journal"),
            "fixture",
            &game,
            &manifest(&[("game.bin", "original"), ("config.dat", "default")]),
            &[],
        )
        .unwrap();
        let result = plan.apply(&|| false).unwrap();
        assert!(!game.join("game.bin").exists());
        assert_eq!(fs::read(game.join("config.dat")).unwrap(), b"new progress");
        assert_eq!(fs::read(game.join("untracked.save")).unwrap(), b"latest");
        assert_eq!(result.removed, 1);
        assert_eq!(result.preserved, 1);
        assert_eq!(result.reclaimed_bytes, 8);
    }
    #[test]
    fn cancellation_retains_authority_until_registry_publication_is_confirmed() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("game");
        fs::create_dir(&game).unwrap();
        fs::write(game.join("game.bin"), b"original").unwrap();
        let journal = dir.path().join("journal");
        let mut plan = UninstallPlan::prepare(
            &journal,
            "fixture",
            &game,
            &manifest(&[("game.bin", "original")]),
            &[],
        )
        .unwrap();
        assert!(plan.apply(&|| true).is_err());
        assert!(game.join("game.bin").exists());
        let mut resumed = UninstallPlan::load(&journal, "fixture").unwrap().unwrap();
        resumed.apply(&|| false).unwrap();
        assert!(
            UninstallPlan::load(&journal, "fixture").unwrap().is_some(),
            "registry failure may not discard original deletion authority"
        );
        resumed.complete().unwrap();
        assert!(UninstallPlan::load(&journal, "fixture").unwrap().is_none());
    }
    #[test]
    fn interrupted_uninstall_completion_cannot_replay_deletion_plan() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("game");
        fs::create_dir(&game).unwrap();
        let file = game.join("game.bin");
        fs::write(&file, b"original").unwrap();
        fs::write(game.join("untracked.save"), b"progress").unwrap();
        let journal = dir.path().join("journal");
        let bytes = manifest(&[("game.bin", "original")]);
        let mut plan = UninstallPlan::prepare(&journal, "fixture", &game, &bytes, &[]).unwrap();
        plan.apply(&|| false).unwrap();

        let interrupted = std::panic::catch_unwind(|| {
            let _ = plan.complete_with_hook(|| panic!("interrupted between journal removals"));
        });
        assert!(interrupted.is_err());
        // A later reinstall may write the same payload back under the same root.
        fs::write(&file, b"original").unwrap();
        if let Some(mut replay) = UninstallPlan::load(&journal, "fixture").unwrap() {
            replay.apply(&|| false).unwrap();
        }
        assert_eq!(fs::read(&file).unwrap(), b"original");
        // A stale checkpoint must not interfere with a new uninstall.
        UninstallPlan::prepare(&journal, "fixture", &game, &bytes, &[]).unwrap();
        assert!(UninstallPlan::load(&journal, "fixture").unwrap().is_some());
    }

    #[test]
    fn validates_the_entire_manifest_before_deleting_any_file() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("game");
        fs::create_dir(&game).unwrap();
        fs::write(game.join("good"), b"a").unwrap();
        for path in [
            "../escape",
            "/absolute",
            "a/../../escape",
            "C:/save",
            "folder\\save",
            "a//b",
            ".",
            "dir/./file",
        ] {
            assert!(
                UninstallPlan::prepare(
                    &dir.path().join("journal"),
                    "fixture",
                    &game,
                    &manifest(&[("good", "a"), (path, "x")]),
                    &[]
                )
                .is_err(),
                "invalid path accepted: {path}"
            );
            assert_eq!(fs::read(game.join("good")).unwrap(), b"a");
        }
    }
}

#[cfg(test)]
mod boundary_tests {
    use super::*;
    use serde_json::json;
    use std::{cell::Cell, os::unix::fs::symlink};
    fn data(path: &str, contents: &[u8], tags: &[&str]) -> serde_json::Value {
        json!({"filename":path,"sha_hash":format!("{:x}",Sha1::digest(contents)),"file_size":contents.len(),"install_tags":tags,"flags":0})
    }
    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let game = temp.path().join("game");
        fs::create_dir(&game).unwrap();
        let journal = temp.path().join("journal");
        (temp, game, journal)
    }
    fn plan(journal: &Path, game: &Path, files: Vec<serde_json::Value>) -> UninstallPlan {
        UninstallPlan::prepare(
            journal,
            "fixture",
            game,
            &serde_json::to_vec(&files).unwrap(),
            &[],
        )
        .unwrap()
    }
    fn quarantine(game: &Path) -> Option<PathBuf> {
        fs::read_dir(game)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".mygs-uninstall-")
            })
            .map(|entry| entry.path())
    }
    #[test]
    fn uninstall_removes_nested_empty_directories_and_the_install_root() {
        let (_temp, game, journal) = setup();
        fs::create_dir_all(game.join("content/deep")).unwrap();
        fs::write(game.join("content/deep/game.bin"), b"original").unwrap();
        fs::write(game.join("content/index"), b"index").unwrap();
        let mut plan = plan(
            &journal,
            &game,
            vec![
                data("content/deep/game.bin", b"original", &[]),
                data("content/index", b"index", &[]),
            ],
        );
        plan.apply(&|| false).unwrap();
        plan.complete().unwrap();
        assert!(!game.exists());
    }
    #[test]
    fn uninstall_keeps_nested_saves_and_prunes_empty_siblings() {
        let (_temp, game, journal) = setup();
        fs::create_dir_all(game.join("content/saves")).unwrap();
        fs::create_dir(game.join("content/cache")).unwrap();
        fs::write(game.join("content/saves/config"), b"updated").unwrap();
        fs::write(game.join("content/saves/local.save"), b"progress").unwrap();
        fs::write(game.join("content/saves/game.bin"), b"original").unwrap();
        fs::write(game.join("content/cache/game.bin"), b"original").unwrap();
        let mut plan = plan(
            &journal,
            &game,
            vec![
                data("content/saves/config", b"default", &[]),
                data("content/saves/game.bin", b"original", &[]),
                data("content/cache/game.bin", b"original", &[]),
            ],
        );
        plan.apply(&|| false).unwrap();
        plan.complete().unwrap();
        assert!(!game.join("content/cache").exists());
        assert!(!game.join("content/saves/game.bin").exists());
        assert_eq!(
            fs::read(game.join("content/saves/config")).unwrap(),
            b"updated"
        );
        assert_eq!(
            fs::read(game.join("content/saves/local.save")).unwrap(),
            b"progress"
        );
    }
    #[test]
    fn directory_cleanup_leaves_symlinks_and_their_targets_untouched() {
        let (temp, game, journal) = setup();
        let outside = temp.path().join("outside");
        fs::create_dir_all(outside.join("empty")).unwrap();
        fs::write(outside.join("save"), b"progress").unwrap();
        symlink(&outside, game.join("link")).unwrap();
        fs::create_dir(game.join("content")).unwrap();
        fs::write(game.join("content/game.bin"), b"original").unwrap();
        let mut plan = plan(
            &journal,
            &game,
            vec![
                data("link/empty/game.bin", b"original", &[]),
                data("content/game.bin", b"original", &[]),
            ],
        );
        plan.apply(&|| false).unwrap();
        plan.complete().unwrap();
        assert!(!game.join("content").exists());
        assert!(game.join("link").is_symlink());
        assert!(outside.join("empty").is_dir());
        assert_eq!(fs::read(outside.join("save")).unwrap(), b"progress");
    }
    #[test]
    fn a_cancelled_plan_leaves_empty_directories_for_a_retry() {
        let (_temp, game, journal) = setup();
        fs::create_dir(game.join("content")).unwrap();
        let mut plan = plan(
            &journal,
            &game,
            vec![data("content/missing.bin", b"original", &[])],
        );
        assert!(plan.apply(&|| true).is_err());
        assert!(game.join("content").is_dir());
        assert_eq!(plan.apply(&|| false).unwrap().missing, 1);
        plan.complete().unwrap();
        assert!(!game.exists());
    }
    #[test]
    fn retry_can_finish_after_the_root_was_pruned() {
        let (_temp, game, journal) = setup();
        fs::write(game.join("game.bin"), b"original").unwrap();
        let mut plan = plan(&journal, &game, vec![data("game.bin", b"original", &[])]);
        plan.apply(&|| false).unwrap();
        plan.prune_empty_directories().unwrap();
        assert!(!game.exists());
        let mut resumed = UninstallPlan::load(&journal, "fixture").unwrap().unwrap();
        assert_eq!(resumed.apply(&|| false).unwrap().removed, 1);
        resumed.complete().unwrap();
        assert!(UninstallPlan::load(&journal, "fixture").unwrap().is_none());
    }
    #[test]
    fn tagged_content_only_belongs_to_the_recorded_install_selection() {
        let (_temp, game, journal) = setup();
        for name in ["base", "chosen", "other"] {
            fs::write(game.join(name), name).unwrap();
        }
        let manifest = serde_json::to_vec(&vec![
            data("base", b"base", &[]),
            data("chosen", b"chosen", &["chosen-tag"]),
            data("other", b"other", &["unselected-tag"]),
        ])
        .unwrap();
        let mut plan = UninstallPlan::prepare(
            &journal,
            "fixture",
            &game,
            &manifest,
            &["chosen-tag".into()],
        )
        .unwrap();
        plan.apply(&|| false).unwrap();
        assert!(!game.join("base").exists());
        assert!(!game.join("chosen").exists());
        assert_eq!(fs::read(game.join("other")).unwrap(), b"other");
    }
    #[test]
    fn links_and_hardlinks_never_authorize_deleting_target_or_shared_bytes() {
        let (temp, game, journal) = setup();
        let outside = temp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("save"), b"progress").unwrap();
        symlink(outside.join("save"), game.join("link.save")).unwrap();
        symlink(&outside, game.join("folder")).unwrap();
        fs::hard_link(outside.join("save"), game.join("hard.save")).unwrap();
        let mut plan = plan(
            &journal,
            &game,
            vec![
                data("link.save", b"progress", &[]),
                data("folder/save", b"progress", &[]),
                data("hard.save", b"progress", &[]),
            ],
        );
        let summary = plan.apply(&|| false).unwrap();
        assert_eq!(summary.preserved, 3);
        assert!(game.join("link.save").is_symlink());
        assert!(game.join("folder").is_symlink());
        assert!(game.join("hard.save").exists());
        assert_eq!(fs::read(outside.join("save")).unwrap(), b"progress");
    }
    #[test]
    fn changed_bytes_between_hash_and_rename_are_preserved() {
        let (_temp, game, journal) = setup();
        fs::write(game.join("save"), b"original").unwrap();
        let mut plan = plan(&journal, &game, vec![data("save", b"original", &[])]);
        let mut change = || fs::write(game.join("save"), b"updated!").unwrap();
        let result = plan.apply_with_hook(&|| false, &mut change).unwrap();
        assert_eq!(result.preserved, 1);
        assert_eq!(fs::read(game.join("save")).unwrap(), b"updated!");
    }
    #[test]
    fn parent_replaced_with_symlink_after_hash_cannot_escape_the_installation() {
        let (temp, game, journal) = setup();
        fs::create_dir(game.join("sub")).unwrap();
        fs::write(game.join("sub/save"), b"original").unwrap();
        let outside = temp.path().join("moved");
        let mut plan = plan(&journal, &game, vec![data("sub/save", b"original", &[])]);
        let mut swap = || {
            fs::rename(game.join("sub"), &outside).unwrap();
            symlink(&outside, game.join("sub")).unwrap();
        };
        assert!(plan.apply_with_hook(&|| false, &mut swap).is_err());
        assert_eq!(fs::read(outside.join("save")).unwrap(), b"original");
        assert!(UninstallPlan::load(&journal, "fixture").unwrap().is_some());
    }
    #[test]
    fn changed_parent_inode_is_refused_even_without_a_symlink() {
        let (_temp, game, journal) = setup();
        fs::create_dir(game.join("sub")).unwrap();
        fs::write(game.join("sub/save"), b"original").unwrap();
        let mut plan = plan(&journal, &game, vec![data("sub/save", b"original", &[])]);
        let mut swap = || {
            fs::rename(game.join("sub"), game.join("retained")).unwrap();
            fs::create_dir(game.join("sub")).unwrap();
            fs::write(game.join("sub/save"), b"original").unwrap();
        };
        assert!(plan.apply_with_hook(&|| false, &mut swap).is_err());
        assert!(game.join("retained/save").exists());
        assert!(game.join("sub/save").exists());
    }
    #[test]
    fn interruption_after_quarantine_replays_without_fresh_manifest() {
        let (_temp, game, journal) = setup();
        fs::write(game.join("game"), b"original").unwrap();
        let mut initial = plan(&journal, &game, vec![data("game", b"original", &[])]);
        assert!(initial.apply(&|| quarantine(&game).is_some()).is_err());
        assert!(!game.join("game").exists());
        assert!(quarantine(&game).is_some());
        drop(initial);
        let mut resumed =
            UninstallPlan::prepare(&journal, "fixture", &game, b"not a new authority", &[])
                .unwrap();
        let result = resumed.apply(&|| false).unwrap();
        assert_eq!(result.removed, 1);
        assert!(quarantine(&game).is_none());
        assert!(UninstallPlan::load(&journal, "fixture").unwrap().is_some());
        resumed.complete().unwrap();
    }
    #[test]
    fn modified_recovery_bytes_are_restored_or_both_versions_are_retained() {
        for replacement in [false, true] {
            let (_temp, game, journal) = setup();
            fs::write(game.join("save"), b"original").unwrap();
            let mut initial = plan(&journal, &game, vec![data("save", b"original", &[])]);
            assert!(initial.apply(&|| quarantine(&game).is_some()).is_err());
            let kept = quarantine(&game).unwrap();
            fs::write(&kept, b"new progress").unwrap();
            if replacement {
                fs::write(game.join("save"), b"even newer progress").unwrap();
            }
            let mut resumed = UninstallPlan::load(&journal, "fixture").unwrap().unwrap();
            let result = resumed.apply(&|| false);
            if replacement {
                assert!(result.is_err());
                assert_eq!(fs::read(kept).unwrap(), b"new progress");
                assert_eq!(fs::read(game.join("save")).unwrap(), b"even newer progress");
            } else {
                assert_eq!(result.unwrap().preserved, 1);
                assert_eq!(fs::read(game.join("save")).unwrap(), b"new progress");
                assert!(!kept.exists());
            }
        }
    }
    #[test]
    fn cancellation_between_files_keeps_completed_checkpoint_and_original_authority() {
        let (_temp, game, journal) = setup();
        fs::write(game.join("a"), b"a").unwrap();
        fs::write(game.join("b"), b"b").unwrap();
        let mut plan = plan(
            &journal,
            &game,
            vec![data("a", b"a", &[]), data("b", b"b", &[])],
        );
        let cancel = Cell::new(false);
        let mut after_hash = || {
            if !game.join("a").exists() {
                cancel.set(true);
            }
        };
        assert!(
            plan.apply_with_hook(&|| cancel.get(), &mut after_hash)
                .is_err()
        );
        assert!(!game.join("a").exists());
        assert!(game.join("b").exists());
        let mut resumed = UninstallPlan::load(&journal, "fixture").unwrap().unwrap();
        let summary = resumed.apply(&|| false).unwrap();
        assert_eq!(summary.removed, 2);
        assert!(!game.join("b").exists());
    }
    #[test]
    fn invalid_duplicate_or_oversized_manifests_never_create_authority() {
        let (_temp, game, journal) = setup();
        fs::write(game.join("game"), b"original").unwrap();
        let bads = vec![
            vec![data("same", b"a", &[]), data("SAME", b"b", &[])],
            vec![json!({"filename":"game","sha_hash":"not a hash","file_size":8})],
            vec![json!({"filename":"game","sha_hash":"0".repeat(40),"file_size":u64::MAX})],
        ];
        for files in bads {
            assert!(
                UninstallPlan::prepare(
                    &journal,
                    "fixture",
                    &game,
                    &serde_json::to_vec(&files).unwrap(),
                    &[]
                )
                .is_err()
            );
            assert!(UninstallPlan::load(&journal, "fixture").unwrap().is_none());
        }
        assert!(
            UninstallPlan::prepare(
                &journal,
                "fixture",
                &game,
                &vec![b' '; MAX_MANIFEST + 1],
                &[]
            )
            .is_err()
        );
        assert_eq!(fs::read(game.join("game")).unwrap(), b"original");
    }
    #[test]
    fn incomplete_or_tampered_journals_cannot_be_completed() {
        let (_temp, game, journal) = setup();
        fs::write(game.join("game"), b"original").unwrap();
        let initial = plan(&journal, &game, vec![data("game", b"original", &[])]);
        assert!(initial.complete().is_err());
        let path = journal.join(PROGRESS);
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        value["summary"]["removed"] = json!(u64::MAX);
        value["summary"]["preserved"] = json!(1);
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(UninstallPlan::load(&journal, "fixture").is_err());
        assert!(game.join("game").exists());
    }
    #[test]
    fn completed_file_phase_still_revalidates_the_reviewed_installation_before_registry_retry() {
        let (temp, game, journal) = setup();
        fs::write(game.join("game"), b"original").unwrap();
        let mut initial = plan(&journal, &game, vec![data("game", b"original", &[])]);
        initial.apply(&|| false).unwrap();
        fs::rename(&game, temp.path().join("old-game")).unwrap();
        fs::create_dir(&game).unwrap();
        fs::write(game.join("game"), b"newer installation").unwrap();
        let mut resumed = UninstallPlan::load(&journal, "fixture").unwrap().unwrap();
        assert!(resumed.apply(&|| false).is_err());
        assert_eq!(fs::read(game.join("game")).unwrap(), b"newer installation");
        assert!(journal.join(PLAN).exists());
    }
    #[test]
    fn registration_revision_is_pinned_without_persisting_raw_provider_metadata() {
        let (_temp, game, journal) = setup();
        fs::write(game.join("game"), b"original").unwrap();
        let metadata = json!({"app_name":"fixture","version":"1","install_path":game,"private":"synthetic-sensitive-marker"});
        let bytes = serde_json::to_vec(&vec![data("game", b"original", &[])]).unwrap();
        let mut initial =
            UninstallPlan::prepare_registered(&journal, "fixture", &game, &bytes, &[], &metadata)
                .unwrap();
        initial.validate_registration(&metadata).unwrap();
        initial.apply(&|| false).unwrap();
        let resumed = UninstallPlan::load(&journal, "fixture").unwrap().unwrap();
        let mut changed = metadata.clone();
        changed["version"] = json!("2");
        assert!(resumed.validate_registration(&changed).is_err());
        assert!(
            UninstallPlan::prepare_registered(&journal, "fixture", &game, &bytes, &[], &changed)
                .is_err()
        );
        assert!(
            !fs::read_to_string(journal.join(PLAN))
                .unwrap()
                .contains("synthetic-sensitive-marker")
        );
    }
    #[test]
    fn production_preparation_never_attaches_new_registration_authority_to_a_legacy_plan() {
        let (_temp, game, journal) = setup();
        fs::write(game.join("game"), b"original").unwrap();
        let initial = plan(&journal, &game, vec![data("game", b"original", &[])]);
        drop(initial);
        let metadata = json!({"version":"1","install_path":game});
        assert!(
            UninstallPlan::prepare_registered(&journal, "fixture", &game, b"[]", &[], &metadata)
                .is_err()
        );
        assert!(game.join("game").exists());
    }
    #[test]
    fn a_modified_same_size_save_is_kept_by_its_hash() {
        let (_temp, game, journal) = setup();
        fs::write(game.join("save"), b"new-data").unwrap();
        let mut plan = plan(&journal, &game, vec![data("save", b"old-data", &[])]);
        let summary = plan.apply(&|| false).unwrap();
        assert_eq!(summary.preserved, 1);
        assert_eq!(summary.removed, 0);
        assert_eq!(fs::read(game.join("save")).unwrap(), b"new-data");
    }
    #[test]
    fn journal_files_cannot_overlap_selected_game_payloads() {
        let (_temp, game, _journal) = setup();
        fs::write(game.join("save"), b"original").unwrap();
        let bytes = serde_json::to_vec(&vec![data("save", b"original", &[])]).unwrap();
        for location in [&game, &game.join("state")] {
            assert!(UninstallPlan::prepare(location, "fixture", &game, &bytes, &[]).is_err());
        }
        assert!(!game.join("state").exists());
        assert_eq!(fs::read(game.join("save")).unwrap(), b"original");
    }
}
