//! Account-bound cloud decisions. This journal contains no account credentials or save bytes.
use anyhow::{Context, Result, ensure};
use mygs_library::cloud_record::{
    ConflictFacts, Decision, Direction, Exit, RecordStore, Sides, SyncRecord, decide, newest,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudState {
    Disabled,
    UpToDate,
    Syncing,
    Conflict,
    PendingUpload,
    Failed,
    Unavailable,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudStatus {
    pub state: CloudState,
    pub reason: Option<String>,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudBackend {
    #[default]
    Standalone,
    Hybrid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudPlatform {
    LinuxNative,
    Proton,
}
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudDirection {
    Download,
    Upload,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudChoice {
    Local,
    Remote,
}

/// A decision for one launch. It never changes the account or global Cloud preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudAction {
    Sync,
    Retry,
    Local,
    UseLocal,
    UseRemote,
    /// A Steam-app copy with unfinished MyGS progress plays with Steam's saves.
    UseSteam,
}
impl CloudAction {
    pub fn from_launch_action(action: Option<&str>) -> Result<Self> {
        match action {
            None => Ok(Self::Sync),
            Some("cloud-retry") => Ok(Self::Retry),
            Some("cloud-local") => Ok(Self::Local),
            Some("cloud-use-local") => Ok(Self::UseLocal),
            Some("cloud-use-remote") => Ok(Self::UseRemote),
            Some("cloud-steam") => Ok(Self::UseSteam),
            _ => anyhow::bail!("invalid-launch-action"),
        }
    }
    fn conflict_choice(self) -> Option<CloudChoice> {
        match self {
            Self::UseLocal => Some(CloudChoice::Local),
            Self::UseRemote => Some(CloudChoice::Remote),
            _ => None,
        }
    }
}

/// Only stable public codes cross the launch boundary, never core diagnostics or save paths.
pub(crate) fn public_reason(status: &CloudStatus) -> &str {
    match status.reason.as_deref() {
        Some(
            code @ ("local_changes"
            | "download_required"
            | "state_uninitialized"
            | "core_cloud_unavailable"
            | "cloud_setup_unavailable"
            | "baseline_verification_timeout"
            | "baseline_verification_failed"
            | "cloud_capability_unavailable"
            | "app_license_unverified"
            | "cloud_unsupported"
            | "cloud_preference_disabled"
            | "invalid_binding"
            | "invalid_direction"
            | "invalid_choice"
            | "game_running"
            | "playing_elsewhere"
            | "sync_timeout"
            | "sync_interrupted"
            | "download_interrupted"
            | "download_interrupted_close_steam"
            | "mygs_progress_unfinished"
            | "mygs_progress_close_steam"
            | "transfer_direction_unknown"
            | "sync_cancelled"
            | "sync_failed"
            | "sync_rejected"
            | "sync_not_confirmed"
            | "sync_outcome_unknown"
            | "sync_already_running"
            | "account_unavailable"
            | "account_mismatch"
            | "prefix_mapping_unverified"
            | "home_mapping_unverified"
            | "content_mapping_unverified"
            | "content_not_registered"
            | "versions_diverged"
            | "conflict_preservation_unavailable"
            | "journal_unavailable"
            | "cloud_compare_unavailable"
            | "conflict_snapshot_changed"
            | "conflict_preservation_timeout"
            | "conflict_preservation_failed"
            | "conflict_resolution_rejected"
            | "conflict_changed"
            | "backend_mismatch"
            | "official_client_version_unsupported"
            | "official_client_not_running"
            | "official_client_mapping_unverified"
            | "official_client_library_unverified"
            | "official_client_replaced"
            | "official_client_xdg_mapping_unverified"
            | "official_client_account_unavailable"
            | "official_client_cloud_unavailable"),
        ) => code,
        _ => match status.state {
            CloudState::PendingUpload => "pending_upload",
            CloudState::Conflict => "versions_diverged",
            _ => "cloud_unavailable",
        },
    }
}
pub fn action_required(status: &CloudStatus) -> anyhow::Error {
    let code = public_reason(status);
    let actions: &[&str] = if code == "download_interrupted" {
        &["cloud-retry"]
    } else if code == "download_interrupted_close_steam" {
        // The relaunch after closing the Steam app goes standalone and restores it.
        &["cloud-retry"]
    } else if code == "mygs_progress_unfinished" {
        &["cloud-retry", "cloud-steam"]
    } else if code == "mygs_progress_close_steam" {
        &["cloud-steam"]
    } else if status.state == CloudState::Conflict {
        &["cloud-use-local", "cloud-use-remote", "cloud-local"]
    } else {
        &["cloud-retry", "cloud-local"]
    };
    anyhow::anyhow!(
        "cloud-action-required:{}",
        serde_json::json!({
            "code":code, "state":status.state, "actions":actions
        })
    )
}

/// The reason code (`public_reason`) an [`action_required`] failure carries, if `error` is one.
pub fn action_reason(error: &anyhow::Error) -> Option<String> {
    error.chain().find_map(|cause| {
        let facts: serde_json::Value = cause
            .to_string()
            .strip_prefix("cloud-action-required:")?
            .parse()
            .ok()?;
        facts["code"].as_str().map(str::to_owned)
    })
}

#[derive(Debug)]
pub struct CloudSetupUnavailable {
    stage: Option<String>,
}
impl CloudSetupUnavailable {
    pub fn stage(&self) -> Option<&str> {
        self.stage.as_deref()
    }
}
impl std::fmt::Display for CloudSetupUnavailable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("cloud_setup_unavailable")
    }
}
impl std::error::Error for CloudSetupUnavailable {}
pub(crate) fn setup_unavailable() -> anyhow::Error {
    setup_at("")
}
/// `setup_at` after logging the cause, which the reply never carries.
pub(crate) fn setup_failed(stage: &str, cause: impl std::fmt::Display) -> anyhow::Error {
    mygs_library::log::line(
        "steam",
        &format!("Steam Cloud setup failed at {stage}: {cause:#}"),
    );
    setup_at(stage)
}
pub(crate) fn setup_at(stage: &str) -> anyhow::Error {
    let stage = matches!(
        stage,
        "reference_plan"
            | "reference_validate"
            | "reference_prepare"
            | "startup_archive"
            | "startup_manifest"
            | "startup_revalidate"
            | "reference_mounts"
            | "startup_baseline"
            | "reference_software"
    )
    .then(|| stage.to_owned());
    let mut issue = serde_json::json!({"code":"cloud_setup_unavailable","state":"unavailable",
        "actions":["cloud-retry","cloud-local"]});
    if let Some(stage) = stage.as_ref() {
        issue["stage"] = stage.clone().into();
    }
    anyhow::Error::new(CloudSetupUnavailable { stage })
        .context(format!("cloud-action-required:{issue}"))
}
#[derive(Clone)]
pub(crate) struct StartupProof {
    pub manifest: PathBuf,
    pub sha256: String,
    pub remote_version: String,
}
impl StartupProof {
    pub fn capture(archive: &serde_json::Value, binding: &CloudBinding) -> Result<Self> {
        use sha2::{Digest, Sha256};
        require_startup_baseline(archive)?;
        let manifest = PathBuf::from(archive["manifest"].as_str().unwrap());
        for parent in manifest.ancestors() {
            if fs::symlink_metadata(parent)?.file_type().is_symlink() {
                return Err(setup_unavailable());
            }
        }
        let bytes = crate::state_files::read_bytes(&manifest, 32 * 1024 * 1024, true)?
            .ok_or_else(setup_unavailable)?;
        let value: serde_json::Value = serde_json::from_slice(&bytes)?;
        ensure!(
            value["format"] == 1
                && value["appId"] == binding.app_id
                && value["steamId"] == binding.steam_id
                && value["backend"] == serde_json::to_value(binding.backend)?
                && value["platform"] == serde_json::to_value(binding.platform)?
                && value["home"] == serde_json::to_value(&binding.home)?
                && value["contentPath"] == serde_json::to_value(&binding.content_path)?
                && value["compatDataPath"] == serde_json::to_value(&binding.compat_data_path)?
                && value["localRules"].is_array()
                && value["remoteVersion"] == archive["remoteVersion"],
            setup_unavailable()
        );
        Ok(Self {
            manifest,
            sha256: format!("{:x}", Sha256::digest(&bytes)),
            remote_version: archive["remoteVersion"].as_str().unwrap().to_owned(),
        })
    }
}
pub(crate) fn require_startup_baseline(archive: &serde_json::Value) -> Result<()> {
    ensure!(
        archive["verified"] == true
            && archive["manifest"]
                .as_str()
                .is_some_and(|path| Path::new(path).is_absolute())
            && archive["remoteVersion"]
                .as_str()
                .is_some_and(|version| !version.is_empty()),
        setup_unavailable()
    );
    Ok(())
}

/// What a baseline start learned that a later launch reuses without a core:
/// the save rules the pinned core resolved and, with a compatibility tool, the software
/// it depends on. Valid only for the reference plan fingerprint it was saved with.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StartupRules {
    version: u32,
    fingerprint: String,
    dependencies: Option<Vec<u32>>,
    local_roots: serde_json::Value,
    local_rules: serde_json::Value,
}
fn startup_rules_path(source: &Path, binding: &CloudBinding) -> Result<PathBuf> {
    binding.validate()?;
    Ok(source
        .join("cloud-startup")
        .join(&binding.steam_id)
        .join(format!("{}.json", binding.app_id)))
}
pub(crate) fn save_startup_rules(
    source: &Path,
    binding: &CloudBinding,
    fingerprint: &str,
    dependencies: Option<Vec<u32>>,
    local_roots: serde_json::Value,
    local_rules: serde_json::Value,
) -> Result<()> {
    let path = startup_rules_path(source, binding)?;
    let parent = path.parent().context("Cloud startup rules unavailable")?;
    for directory in [parent.parent().unwrap(), parent] {
        match DirBuilder::new().mode(0o700).create(directory) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
            _ => {}
        }
        let meta = fs::symlink_metadata(directory)?;
        ensure!(
            meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
            "Cloud startup rules directory is not private"
        );
    }
    crate::state_files::write_json(
        &path,
        &StartupRules {
            version: 1,
            fingerprint: fingerprint.into(),
            dependencies,
            local_roots,
            local_rules,
        },
    )
}
/// Keep the rules of a baseline archive for the next launch of the same plan.
pub(crate) fn save_startup_rules_from(
    source: &Path,
    binding: &CloudBinding,
    fingerprint: &str,
    dependencies: Option<Vec<u32>>,
    proof: &StartupProof,
) -> Result<()> {
    let bytes = crate::state_files::read_bytes(&proof.manifest, 32 * 1024 * 1024, true)?
        .context("Cloud startup manifest unavailable")?;
    let mut manifest: serde_json::Value = serde_json::from_slice(&bytes)?;
    save_startup_rules(
        source,
        binding,
        fingerprint,
        dependencies,
        manifest["localRoots"].take(),
        manifest["localRules"].take(),
    )
}

/// One save rule as `CloudLocalRule` serializes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LocalRule {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "Root")]
    root: PathBuf,
    #[serde(rename = "Pattern")]
    pattern: String,
    #[serde(rename = "Recursive")]
    recursive: bool,
    #[serde(rename = "StorageRoot", default = "default_storage")]
    storage_root: String,
    #[serde(rename = "Relative", default)]
    relative: String,
}
fn default_storage() -> String {
    "Default".into()
}
/// `FileSystemName.MatchesSimpleExpression(pattern, name, ignoreCase: true)` over ASCII.
fn simple_match(pattern: &str, name: &str) -> bool {
    let (pattern, name) = (pattern.as_bytes(), name.as_bytes());
    let (mut p, mut n) = (0, 0);
    let mut star = None;
    while n < name.len() {
        match pattern.get(p) {
            Some(b'*') => {
                p += 1;
                star = Some((p, n));
            }
            Some(c) if *c == b'?' || c.eq_ignore_ascii_case(&name[n]) => {
                p += 1;
                n += 1;
            }
            _ => {
                let Some((after_star, consumed)) = &mut star else {
                    return false;
                };
                // Earlier stars need no further reconsideration. Only extend the last one.
                *consumed += 1;
                (p, n) = (*after_star, *consumed);
            }
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}
/// `CloudMapping.CloudName` then `Normalize`.
fn cloud_name(rule: &LocalRule, relative: &str) -> String {
    if rule.storage_root == "Default" {
        return relative.into();
    }
    let folder = if rule.relative.is_empty() {
        String::new()
    } else {
        format!("{}/", rule.relative)
    };
    format!(
        "%{}%{folder}{relative}",
        rule.storage_root.to_ascii_lowercase()
    )
}
/// The local side as the pinned core's `LocalCloudReader` lists it, as (local name, file
/// in Cloud names). `None` wherever the two listings could disagree (links, non-ASCII
/// names, escapes, limits); the caller then starts the baseline as before.
fn list_local(
    rules: &[LocalRule],
) -> Result<Option<Vec<(String, mygs_library::cloud_record::CloudFile)>>> {
    use sha1::{Digest, Sha1};
    const MAX_FILES: usize = 4096;
    const MAX_FILE: u64 = 256 * 1024 * 1024;
    const MAX_TOTAL: u64 = 1024 * 1024 * 1024;
    let plain = |s: &str| s.is_ascii() && !s.bytes().any(|b| b.is_ascii_control());
    let mut files = vec![];
    let mut total = 0u64;
    for rule in rules {
        if !rule.root.is_absolute()
            || !plain(&rule.name)
            || !plain(&rule.storage_root)
            || !plain(&rule.relative)
            || !plain(&rule.pattern)
            || rule.pattern.contains('\\')
        {
            return Ok(None);
        }
        for ancestor in rule.root.ancestors() {
            match fs::symlink_metadata(ancestor) {
                Ok(meta) if meta.file_type().is_symlink() => return Ok(None),
                _ => {}
            }
        }
        if !fs::symlink_metadata(&rule.root).is_ok_and(|meta| meta.is_dir()) {
            continue;
        }
        let mut directories = std::collections::VecDeque::from([rule.root.clone()]);
        let mut scheduled = 1;
        while let Some(directory) = directories.pop_front() {
            for entry in fs::read_dir(&directory)? {
                let entry = entry?;
                let kind = entry.file_type()?;
                let path = entry.path();
                if kind.is_symlink() {
                    return Ok(None);
                }
                if kind.is_dir() {
                    if rule.recursive {
                        if scheduled == MAX_FILES {
                            return Ok(None);
                        }
                        scheduled += 1;
                        directories.push_back(path);
                    }
                    continue;
                }
                let Some(name) = entry
                    .file_name()
                    .to_str()
                    .filter(|n| plain(n))
                    .map(str::to_owned)
                else {
                    return Ok(None);
                };
                if !simple_match(&rule.pattern, &name) {
                    continue;
                }
                if !kind.is_file() || files.len() >= MAX_FILES {
                    return Ok(None);
                }
                let mut file = OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
                    .open(&path)?;
                let size = file.metadata()?.len();
                total += size;
                if size > MAX_FILE || total > MAX_TOTAL {
                    return Ok(None);
                }
                let mut hash = Sha1::new();
                if std::io::copy(&mut (&mut file).take(size + 1), &mut hash)? != size {
                    return Ok(None);
                }
                let relative = path
                    .strip_prefix(&rule.root)?
                    .to_str()
                    .context("Save name unavailable")?
                    .to_owned();
                files.push((
                    format!("{}/{relative}", rule.name),
                    mygs_library::cloud_record::CloudFile {
                        name: cloud_name(rule, &relative),
                        size,
                        sha1: format!("{:x}", hash.finalize()),
                    },
                ));
            }
        }
    }
    let mut names = std::collections::BTreeSet::new();
    Ok(files
        .iter()
        .all(|(_, file)| names.insert(file.name.clone()))
        .then_some(files))
}

/// When this account's last confirmed sync lists exactly the local files, the
/// local side is proven without a baseline core. Writes the startup manifest the sandboxed
/// core verifies before loading Steam and returns it with the saved dependencies. `None`
/// (no record, local changes, pending Cloud work, another plan) keeps the baseline.
pub(crate) fn recorded_startup(
    source: &Path,
    binding: &CloudBinding,
    fingerprint: &str,
    compat_tool: bool,
    save_roots: &[crate::core_reference::SaveRoot],
) -> Option<(StartupProof, Option<Vec<u32>>)> {
    match recorded_startup_inner(source, binding, fingerprint, compat_tool, save_roots) {
        Ok(found) => found,
        Err(error) => {
            mygs_library::log::line(
                "steam",
                &format!("Cloud record startup unavailable: {error:#}"),
            );
            None
        }
    }
}
fn recorded_startup_inner(
    source: &Path,
    binding: &CloudBinding,
    fingerprint: &str,
    compat_tool: bool,
    save_roots: &[crate::core_reference::SaveRoot],
) -> Result<Option<(StartupProof, Option<Vec<u32>>)>> {
    let Some(record) = records_at(source).get(
        RECORD_STORE,
        &binding.steam_id,
        &record_game_id(binding.app_id),
    )?
    else {
        return Ok(None);
    };
    if record.local_newer
        || record.remote_version.is_empty()
        || SaveJournal::new(source.join("cloud-journal"))
            .load(binding)?
            .is_some()
    {
        return Ok(None);
    }
    let Some(rules) = crate::state_files::read_json::<StartupRules>(
        &startup_rules_path(source, binding)?,
        32 * 1024 * 1024,
        true,
    )?
    else {
        return Ok(None);
    };
    if rules.version != 1
        || rules.fingerprint != fingerprint
        || rules.dependencies.is_some() != compat_tool
    {
        return Ok(None);
    }
    let mut parsed: Vec<LocalRule> = serde_json::from_value(rules.local_rules.clone())?;
    // The rules name the core's paths; the host reads the files where they really are.
    for rule in &mut parsed {
        rule.root = crate::core_reference::host_path(save_roots, &rule.root);
    }
    let Some(local) = list_local(&parsed)? else {
        return Ok(None);
    };
    let sides = Sides {
        remote_version: record.remote_version.clone(),
        local: local.iter().map(|(_, file)| file.clone()).collect(),
        remote: record.files.clone(),
        ..Sides::default()
    };
    if decide(Some(&record), &sides, &binding.steam_id) != Decision::InSync {
        return Ok(None);
    }
    // The sandbox mounts this directory, as for baseline archives.
    let archive = binding
        .home
        .parent()
        .context("Cloud archive unavailable")?
        .join("cloud-conflicts");
    if !fs::symlink_metadata(&archive).is_ok_and(|meta| meta.is_dir()) {
        return Ok(None);
    }
    let entry = |side: &str, name: &str, file: &mygs_library::cloud_record::CloudFile| serde_json::json!({"Side":side,"Name":name,"Size":file.size,"Sha1":file.sha1,"Deleted":false});
    let files = local
        .iter()
        .map(|(name, file)| entry("local", name, file))
        .chain(
            record
                .files
                .iter()
                .map(|file| entry("remote", &file.name, file)),
        )
        .collect::<Vec<_>>();
    let manifest = archive.join(format!("startup-{}.json", binding.app_id));
    crate::state_files::write_json(
        &manifest,
        &serde_json::json!({
            "format": 1, "appId": binding.app_id, "steamId": binding.steam_id,
            "backend": binding.backend, "platform": binding.platform, "home": binding.home,
            "contentPath": binding.content_path, "compatDataPath": binding.compat_data_path,
            "localRoots": rules.local_roots, "localRules": rules.local_rules,
            "localVersion": "local", "remoteVersion": record.remote_version, "files": files,
        }),
    )?;
    let proof = StartupProof::capture(
        &serde_json::json!({"verified":true,"manifest":manifest,"remoteVersion":record.remote_version}),
        binding,
    )?;
    Ok(Some((proof, rules.dependencies)))
}
/// `CloudMapping.Normalize`: the root marker of a Cloud name in lower case.
fn normalize(name: &str) -> String {
    match name.strip_prefix('%').and_then(|rest| rest.split_once('%')) {
        Some((root, rest)) if !root.is_empty() => {
            format!("%{}%{rest}", root.to_ascii_lowercase())
        }
        _ => name.into(),
    }
}
/// Early agreement: a verified baseline archive whose two sides hold the same files is a
/// confirmed equality, recorded when this account has no record yet, so the next launch
/// has something to decide from. Nothing else is written before a launch. `false` when
/// nothing was written (a record exists, the sides differ, or a name cannot be mapped).
pub(crate) fn record_equal_baseline(
    source: &Path,
    binding: &CloudBinding,
    proof: &StartupProof,
) -> Result<bool> {
    use sha2::{Digest, Sha256};
    #[derive(Deserialize)]
    struct Entry {
        #[serde(rename = "Side")]
        side: String,
        #[serde(rename = "Name")]
        name: String,
        #[serde(rename = "Size")]
        size: u64,
        #[serde(rename = "Sha1")]
        sha1: String,
        #[serde(rename = "Deleted", default)]
        deleted: bool,
    }
    #[derive(Deserialize)]
    struct Manifest {
        #[serde(rename = "localRules")]
        local_rules: Vec<LocalRule>,
        files: Vec<Entry>,
    }
    let records = records_at(source);
    let game_id = record_game_id(binding.app_id);
    if records
        .get(RECORD_STORE, &binding.steam_id, &game_id)?
        .is_some()
    {
        return Ok(false);
    }
    let bytes = crate::state_files::read_bytes(&proof.manifest, 32 * 1024 * 1024, true)?
        .context("Cloud startup manifest unavailable")?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == proof.sha256,
        "Cloud startup manifest changed"
    );
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    let mut sides = Sides {
        remote_version: proof.remote_version.clone(),
        ..Sides::default()
    };
    for entry in manifest.files.iter().filter(|entry| !entry.deleted) {
        if !entry.name.is_ascii() {
            return Ok(false);
        }
        let (side, name) = match entry.side.as_str() {
            "remote" => (&mut sides.remote, normalize(&entry.name)),
            "local" => {
                // A local name is `<rule>/<relative>`; only its rule gives the Cloud name.
                let mut rules = entry
                    .name
                    .split_once('/')
                    .into_iter()
                    .flat_map(|(rule, _)| {
                        manifest.local_rules.iter().filter(move |r| r.name == rule)
                    });
                let (Some(rule), None) = (rules.next(), rules.next()) else {
                    return Ok(false);
                };
                let relative = &entry.name[rule.name.len() + 1..];
                (&mut sides.local, cloud_name(rule, relative))
            }
            _ => return Ok(false),
        };
        side.push(mygs_library::cloud_record::CloudFile {
            name,
            size: entry.size,
            sha1: entry.sha1.clone(),
        });
    }
    if decide(None, &sides, &binding.steam_id) != Decision::InSync {
        return Ok(false);
    }
    records.confirm(
        &game_id,
        &SyncRecord::confirmed(
            RECORD_STORE,
            &record_game(binding),
            &binding.steam_id,
            &sides,
            Direction::InSync,
            None,
        ),
    )?;
    Ok(true)
}
pub fn launch_timeout() -> anyhow::Error {
    action_required(&CloudStatus {
        state: CloudState::Failed,
        reason: Some("sync_timeout".into()),
    })
}

/// Foreground save authority for one attempt. This path never enters the bulk download queue.
pub struct CloudSession {
    binding: CloudBinding,
    journal: SaveJournal,
    records: RecordStore,
    upload: bool,
    status: CloudStatus,
    authority: Option<(mygs_library::content_lease::ContentLease, JournalLock)>,
    /// The journal before preparation, restored when the game never starts.
    before: Option<Record>,
    /// Where the losing side of a decision is kept.
    copy: SaveCopy<'static>,
    /// This launch confirmed a sync: a game that never starts leaves that result.
    confirmed: std::cell::Cell<bool>,
}

pub(crate) const RECORD_STORE: &str = "steam";
fn record_game(binding: &CloudBinding) -> String {
    format!("steam:{}", binding.app_id)
}
/// The library id of a Steam game, `sha256("steam:<app>")`.
pub fn record_game_id(app_id: u32) -> String {
    mygs_library::sha256_hex(&format!("steam:{app_id}"))
}
fn journal_unavailable_from(cause: &anyhow::Error) -> anyhow::Error {
    mygs_library::log::line("steam", &format!("Cloud journal unavailable: {cause:#}"));
    journal_unavailable()
}
fn compare_unavailable_from(cause: &anyhow::Error) -> anyhow::Error {
    mygs_library::log::line("steam", &format!("Cloud compare unavailable: {cause:#}"));
    compare_unavailable()
}
fn journal_unavailable() -> anyhow::Error {
    action_required(&CloudStatus {
        state: CloudState::Unavailable,
        reason: Some("journal_unavailable".into()),
    })
}
fn compare_unavailable() -> anyhow::Error {
    action_required(&CloudStatus {
        state: CloudState::Unavailable,
        reason: Some("cloud_compare_unavailable".into()),
    })
}

/// The shared launch-time choice: Use Cloud, Use this host, or Cancel. The old
/// `code`/`state`/`actions` fields stay for one release (ENGINEERING 6).
pub fn conflict_choice(facts: &ConflictFacts, other_account: bool) -> anyhow::Error {
    let code = if other_account {
        "other_account"
    } else {
        "versions_diverged"
    };
    conflict_question(code, facts, other_account)
}
/// An answer whose replaced side could not be kept: nothing moved, and it is asked again.
fn not_kept(decision: &Decision) -> anyhow::Error {
    const CODE: &str = "conflict_preservation_failed";
    match decision {
        Decision::Conflict(facts) => conflict_question(CODE, facts, false),
        Decision::OtherAccount(facts) => conflict_question(CODE, facts, true),
        _ => action_required(&CloudStatus {
            state: CloudState::Conflict,
            reason: Some(CODE.into()),
        }),
    }
}
fn conflict_question(code: &str, facts: &ConflictFacts, other_account: bool) -> anyhow::Error {
    let account = other_account
        .then_some(facts.account_label.as_ref())
        .flatten()
        .map(|label| format!("Steam account {label}"));
    anyhow::anyhow!(
        "cloud-action-required:{}",
        serde_json::json!({
            "code": code,
            "state": "conflict",
            "actions": ["cloud-use-remote", "cloud-use-local", "cancel"],
            // The answers that keep the side they replace first.
            "backup": ["cloud-use-remote", "cloud-use-local"],
            "choice": "cloud_conflict",
            "local": {"saved": facts.local_saved, "bytes": facts.local_bytes, "device": "this host"},
            "remote": {"saved": facts.remote_saved, "bytes": facts.remote_bytes, "device": facts.remote_device},
            "account": account,
        })
    )
}

/// The core's verified archive taken before a download, and the rules that place
/// its local files on this host. The archive's manifest path is the backup's identity.
#[derive(Clone, Debug)]
pub(crate) struct DownloadBackup {
    manifest: PathBuf,
    /// The manifest as it was taken: the restore uses only that one.
    sha256: String,
    rules: Vec<LocalRule>,
    /// The newest time of this host's saves then: restored files get it back, so a
    /// restore never makes old saves look new.
    saved: Option<u64>,
}

/// Why the host keeps a copy of save files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyReason {
    /// The losing side of an automatic decision, or progress MyGS never uploaded: kept
    /// whatever the backup limits say.
    Pinned,
    /// What a restore replaced or removed.
    BeforeRestore,
}
/// The host's progress backup of chosen files (relative to `root`) of a game's saves. It
/// fails when no backup was made.
pub type SaveCopy<'a> = &'a (dyn Fn(u32, CopyReason, &Path, &[PathBuf]) -> Result<()> + Sync);
/// No backup store here: anything that needs a copy does not happen.
pub fn no_copy(_: u32, _: CopyReason, _: &Path, _: &[PathBuf]) -> Result<()> {
    anyhow::bail!("No progress backup is available here")
}

/// A conflict because Cloud listed nothing where a sync is recorded: that listing may be a
/// failed one, so this host's saves are never uploaded over it.
fn empty_cloud_over_records(decision: &Decision, sides: &Sides) -> bool {
    matches!(decision, Decision::Conflict(_)) && sides.remote.is_empty() && !sides.local.is_empty()
}

/// Which side a decision keeps, never a question.
/// A conflict keeps the newest save; a tie or an unknown time keeps this host's, except an
/// empty listed side over files the listing left out, where Cloud's save wins.
fn choice_for(decision: &Decision, sides: &Sides) -> CloudChoice {
    match decision {
        Decision::Upload => CloudChoice::Local,
        Decision::Download | Decision::InSync => CloudChoice::Remote,
        // Another account's saves are never uploaded over this account's Cloud by time:
        // Cloud's files win (this host's kept pinned first).
        Decision::OtherAccount(_) => CloudChoice::Remote,
        Decision::Conflict(facts) => {
            if sides.local.is_empty() || newest(facts) == Direction::Download {
                CloudChoice::Remote
            } else {
                CloudChoice::Local
            }
        }
    }
}

/// The side a transfer would replace, kept pinned before it moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pin {
    Local,
    Cloud,
    /// Nothing listed loses, but the download may write over files here: the archive is taken
    /// so an interrupted one can be undone (a redownload or restore of it keeps what it
    /// replaces pinned then).
    Archive,
}
/// What the gate lets happen after one comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plan {
    /// Exactly the saves from before an interrupted download come back.
    Restore,
    /// No transfer: this host's saves stay pending.
    Stay,
    /// `choice` goes ahead once `pin` (the side it replaces) is kept.
    Take {
        choice: CloudChoice,
        pin: Option<Pin>,
    },
}
/// The one gate in front of every transfer, in this order:
/// 1. a partly restored download (the Download phase) is restored from Cloud, or exactly
///    from its archive when this host's side is asked for: it is never played or uploaded,
///    and what lies there is kept pinned first;
/// 2. an empty Cloud listing where a sync is recorded moves nothing (it may be a failed one);
/// 3. a download the record proves, or any one-sided change, takes its side;
/// 4. a true conflict keeps the newest save (`newest`);
/// 5. the side that loses is named, to be kept pinned before anything moves.
///
/// `explicit` is an older device's answer, honoured within the same rules.
fn plan(
    decision: &Decision,
    sides: &Sides,
    native: bool,
    restoring: bool,
    explicit: Option<CloudChoice>,
) -> Plan {
    if restoring {
        // What lies on an interrupted download may be progress (a game played on it, or
        // another account's on a shared prefix): it is kept pinned before Cloud's comes again.
        return if explicit == Some(CloudChoice::Local) {
            Plan::Restore
        } else {
            Plan::Take {
                choice: CloudChoice::Remote,
                pin: (!sides.local.is_empty() || sides.local_unlisted).then_some(Pin::Local),
            }
        };
    }
    // An empty listing over recorded saves, or another account's saves over an empty Cloud
    // of this account, moves nothing.
    if empty_cloud_over_records(decision, sides)
        || (matches!(decision, Decision::OtherAccount(_)) && sides.remote.is_empty())
    {
        return Plan::Stay;
    }
    let choice = explicit.unwrap_or_else(|| choice_for(decision, sides));
    let cloud_loses = choice == CloudChoice::Local
        && (native
            || matches!(
                decision,
                Decision::Conflict(_) | Decision::OtherAccount(_) | Decision::Download
            ));
    let local_loses = choice == CloudChoice::Remote && *decision != Decision::InSync;
    // Equal listed sides lose nothing: the core looks once more right before Steam's launch
    // sync and copies both sides itself when one moved. Where Steam reports a conflict or the
    // listing left files out, the download is archived first (nothing pinned).
    let writes_local = choice == CloudChoice::Remote
        && ((native && !sides.local.is_empty()) || sides.local_unlisted);
    Plan::Take {
        choice,
        pin: if local_loses {
            Some(Pin::Local)
        } else if cloud_loses {
            Some(Pin::Cloud)
        } else if writes_local {
            Some(Pin::Archive)
        } else {
            None
        },
    }
}
/// What the gate decided, with the losing side kept.
enum Gate {
    Restore,
    Stay,
    /// The player's answer would replace a side that could not be kept.
    NotKept,
    /// The archive is the one a download replaces this host's saves with.
    Take(CloudChoice, Option<DownloadBackup>),
}
/// Whether the core refused a transfer before asking Steam for it: its baseline check runs
/// first and is the only step that answers with these reasons (`Cloud.cs`, `Sync`).
/// The core answers `unavailable` only from its checks before a transfer (setup, mapping,
/// baseline); a transfer that began answers `failed` (Cloud.cs `Sync` and `Transfer`).
fn refused_before_transfer(status: &CloudStatus) -> bool {
    status.state == CloudState::Unavailable
}
/// [`plan`], then the losing side kept pinned (this host's saves, the listed ones or every
/// file under the rule roots when the listing left some out, or Cloud's copy from the
/// core's archive). A failed pin moves nothing, unless nothing could be lost (an empty
/// listed side and nothing left out).
#[allow(clippy::too_many_arguments)]
async fn gate(
    runtime: &mut super::Runtime,
    binding: &CloudBinding,
    sides: &Sides,
    decision: &Decision,
    native: bool,
    restoring: Option<&Record>,
    explicit: Option<CloudChoice>,
    copy: SaveCopy<'_>,
) -> Result<Gate> {
    let planned = plan(decision, sides, native, restoring.is_some(), explicit);
    if let (Decision::Conflict(facts) | Decision::OtherAccount(facts), Plan::Take { choice, .. }) =
        (decision, planned)
    {
        log_auto(
            binding.app_id,
            choice,
            facts.local_saved,
            facts.remote_saved,
        );
    }
    let (choice, pin) = match planned {
        Plan::Restore => return Ok(Gate::Restore),
        Plan::Stay => {
            mygs_library::log::line(
                "steam",
                &format!(
                    "cloud listing app={} is empty over recorded saves, nothing moves",
                    binding.app_id
                ),
            );
            return Ok(Gate::Stay);
        }
        Plan::Take { choice, pin: None } => return Ok(Gate::Take(choice, None)),
        Plan::Take {
            choice,
            pin: Some(pin),
        } => (choice, pin),
    };
    // A redownload keeps the archive from before the interrupted download (no new one): every
    // file it replaces and the archive's own local side are kept pinned. Without that copy
    // nothing downloads; the exact restore comes instead.
    if let Some(record) = restoring
        && record.backup.is_some()
    {
        return Ok(match pin_interrupted(record, copy) {
            Ok(()) => Gate::Take(choice, None),
            Err(error) => {
                mygs_library::log::line(
                    "steam",
                    &format!(
                        "cloud backup app={} failed, restoring instead: {error:#}",
                        binding.app_id
                    ),
                );
                Gate::Restore
            }
        });
    }
    let kept = async {
        let backup = archive_local(runtime, binding).await?;
        match pin {
            Pin::Local => pin_local(binding, &backup, sides.local_unlisted, copy)?,
            Pin::Cloud => pin_cloud(binding, &backup, sides, copy)?,
            Pin::Archive => {}
        }
        Ok::<_, anyhow::Error>(backup)
    }
    .await;
    let replaces = !sides.local.is_empty() || sides.local_unlisted;
    match kept {
        Ok(backup) => Ok(Gate::Take(choice, (pin != Pin::Cloud).then_some(backup))),
        Err(error) if pin != Pin::Cloud && !replaces => {
            mygs_library::log::line(
                "steam",
                &format!("cloud backup app={} skipped: {error:#}", binding.app_id),
            );
            Ok(Gate::Take(choice, None))
        }
        Err(error) if explicit.is_some() && restoring.is_none() => {
            mygs_library::log::line(
                "steam",
                &format!(
                    "cloud backup app={} failed, answer refused: {error:#}",
                    binding.app_id
                ),
            );
            Ok(Gate::NotKept)
        }
        // A half download is never played: no copy, no download, the exact restore instead.
        Err(error) if restoring.is_some() => {
            mygs_library::log::line(
                "steam",
                &format!(
                    "cloud backup app={} failed, restoring instead: {error:#}",
                    binding.app_id
                ),
            );
            Ok(Gate::Restore)
        }
        Err(error) => {
            mygs_library::log::line(
                "steam",
                &format!(
                    "cloud backup app={} failed, keeping local without a transfer: {error:#}",
                    binding.app_id
                ),
            );
            Ok(Gate::Stay)
        }
    }
}
/// This host's saves under the archive's rules, as a pinned backup.
fn pin_local(
    binding: &CloudBinding,
    backup: &DownloadBackup,
    unlisted: bool,
    copy: SaveCopy,
) -> Result<()> {
    // Files the listing left out are where a download would write: every file there.
    let rules: Vec<LocalRule> = backup
        .rules
        .iter()
        .map(|rule| LocalRule {
            pattern: if unlisted {
                "*".into()
            } else {
                rule.pattern.clone()
            },
            recursive: rule.recursive || unlisted,
            ..rule.clone()
        })
        .collect();
    let listed = list_local(&rules)?.context("This host's Cloud saves cannot be listed")?;
    let mut files: std::collections::BTreeMap<PathBuf, Vec<PathBuf>> = Default::default();
    for (name, _) in &listed {
        let (root, relative) = placed(&rules, name)?;
        files.entry(root).or_default().push(relative);
    }
    for (root, files) in &files {
        copy(binding.app_id, CopyReason::Pinned, root, files)?;
    }
    Ok(())
}
/// Cloud's copy in the core's archive (its manifest and Cloud-side files), as a pinned
/// backup restorable by hand from that manifest.
fn pin_cloud(
    binding: &CloudBinding,
    backup: &DownloadBackup,
    sides: &Sides,
    copy: SaveCopy,
) -> Result<()> {
    let (value, _) = read_archive(&backup.manifest, binding, Some(&backup.sha256))?;
    let entries = value["files"].as_array();
    let archived = |sha1: &str| {
        entries.into_iter().flatten().any(|entry| {
            entry["Side"] == "remote"
                && entry["Deleted"] != true
                && entry["Sha1"]
                    .as_str()
                    .is_some_and(|held| held.eq_ignore_ascii_case(sha1))
        })
    };
    ensure!(
        sides.remote.iter().all(|file| archived(&file.sha1))
            // After play Cloud's side was not listed: the archive alone says what it holds.
            && (!sides.remote_version.is_empty()
                || entries
                    .into_iter()
                    .flatten()
                    .any(|entry| entry["Side"] == "remote" && entry["Deleted"] != true)),
        "The Cloud archive does not hold Cloud's saves"
    );
    pin_archived(binding, &backup.manifest, &backup.sha256, "remote", copy)
}
/// One side (`local` or `remote`) of the core's archive with its manifest, as a pinned
/// backup.
fn pin_archived(
    binding: &CloudBinding,
    manifest: &Path,
    sha256: &str,
    side: &str,
    copy: SaveCopy,
) -> Result<()> {
    let (value, _) = read_archive(manifest, binding, Some(sha256))?;
    let snapshot = manifest.parent().context("Cloud archive is invalid")?;
    let mut files = vec![PathBuf::from("manifest.json")];
    for entry in value["files"]
        .as_array()
        .context("Cloud archive is invalid")?
    {
        if entry["Side"] == side && entry["Deleted"] != true {
            let blob = entry["Blob"].as_str().context("Cloud archive is invalid")?;
            ensure!(
                !blob.is_empty()
                    && !blob.starts_with('.')
                    && blob.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.'),
                "Cloud archive is invalid"
            );
            files.push(blob.into());
        }
    }
    copy(binding.app_id, CopyReason::Pinned, snapshot, &files)
}

/// The core's save rules with their roots on this host, each inside this binding's own save
/// places.
fn rules_here(
    runtime: &super::Runtime,
    binding: &CloudBinding,
    rules: serde_json::Value,
) -> Result<Vec<LocalRule>> {
    let mut rules: Vec<LocalRule> =
        serde_json::from_value(rules).context("Cloud archive has no save rules")?;
    let home = binding.home.as_path();
    let mut places: Vec<PathBuf> = runtime.save_root_sources();
    places.extend([binding.home.clone(), binding.content_path.clone()]);
    places.extend(binding.compat_data_path.clone());
    for rule in &mut rules {
        rule.root = runtime.host_path(&rule.root, &[home])?;
        ensure!(
            valid_rule(rule) && places.iter().any(|place| rule.root.starts_with(place)),
            "Cloud save rule is outside this game's save places"
        );
    }
    Ok(rules)
}
/// This host's saves before a launch sync that nothing was archived for: the rules that list
/// them and the hash of that listing.
struct Untouched {
    rules: Vec<LocalRule>,
    sha256: String,
}
fn listing_sha256(
    mut listed: Vec<(String, mygs_library::cloud_record::CloudFile)>,
) -> Result<String> {
    listed.sort();
    Ok(mygs_library::sha256_hex(&serde_json::to_string(&listed)?))
}

/// The core archives both sides; the local side, placed by its rules, must be exactly
/// what this host holds at those roots, or the archive is no backup of it. The core is
/// less trusted than the host: its archive must lie in the account's archive folder, every
/// rule root inside this binding's own save places, and the manifest is pinned by hash.
async fn archive_local(
    runtime: &mut super::Runtime,
    binding: &CloudBinding,
) -> Result<DownloadBackup> {
    let reply = runtime.cloud_archive(binding).await?;
    ensure!(reply["verified"] == true, "Cloud archive is unverified");
    let archives = archive_root(binding)?;
    let manifest = runtime.host_path(
        Path::new(
            reply["manifest"]
                .as_str()
                .context("Cloud archive has no manifest")?,
        ),
        &[&archives],
    )?;
    ensure!(
        plain_path(&manifest)
            && manifest.parent().and_then(Path::parent) == Some(archives.as_path())
            && manifest.file_name() == Some("manifest.json".as_ref()),
        "Cloud archive is outside this account's archive folder"
    );
    let (value, sha256) = read_archive(&manifest, binding, None)?;
    let rules = rules_here(runtime, binding, value["localRules"].clone())?;
    let here = list_local(&rules)?
        .context("This host's Cloud saves cannot be listed")?
        .into_iter()
        .map(|(name, file)| (name, file.sha1.to_ascii_lowercase()))
        .collect::<std::collections::BTreeSet<_>>();
    let archived = archived_local(&value, &rules)?
        .into_iter()
        .map(|(name, sha1, _)| (name, sha1))
        .collect::<std::collections::BTreeSet<_>>();
    ensure!(
        here == archived,
        "The Cloud archive does not hold this host's saves"
    );
    let mut saved = None;
    for (name, _) in &here {
        let (root, relative) = placed(&rules, name)?;
        let modified = fs::symlink_metadata(root.join(relative))?
            .modified()?
            .duration_since(UNIX_EPOCH)?
            .as_secs();
        saved = saved.max(Some(modified));
    }
    Ok(DownloadBackup {
        manifest,
        sha256,
        rules,
        saved,
    })
}
/// The account's archive folder, where the core keeps both sides of a game's saves.
fn archive_root(binding: &CloudBinding) -> Result<PathBuf> {
    Ok(binding
        .home
        .parent()
        .context("Cloud archive unavailable")?
        .join("cloud-conflicts"))
}
/// Absolute, with no `.` or `..` part.
fn plain_path(path: &Path) -> bool {
    path.is_absolute()
        && path.components().all(|c| {
            matches!(
                c,
                std::path::Component::RootDir | std::path::Component::Normal(_)
            )
        })
}
/// The manifest and its SHA-256; with `pinned`, only the manifest recorded earlier.
fn read_archive(
    manifest: &Path,
    binding: &CloudBinding,
    pinned: Option<&str>,
) -> Result<(serde_json::Value, String)> {
    use sha2::{Digest, Sha256};
    ensure!(plain_path(manifest), "Cloud archive path is invalid");
    for ancestor in manifest.ancestors() {
        ensure!(
            !fs::symlink_metadata(ancestor).is_ok_and(|meta| meta.file_type().is_symlink()),
            "Cloud archive path is a link"
        );
    }
    let bytes = crate::state_files::read_bytes(manifest, 32 * 1024 * 1024, true)?
        .context("Cloud archive is gone")?;
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    ensure!(
        pinned.is_none_or(|pinned| pinned == sha256),
        "Cloud archive changed since it was taken"
    );
    let value: serde_json::Value = serde_json::from_slice(&bytes)?;
    ensure!(
        value["format"] == 1
            && value["appId"] == binding.app_id
            && value["steamId"] == binding.steam_id,
        "Cloud archive belongs to another account or game"
    );
    Ok((value, sha256))
}
/// The archive's local files: (name, SHA-1, blob name). Every name must be one its rule
/// would list.
fn archived_local(
    value: &serde_json::Value,
    rules: &[LocalRule],
) -> Result<Vec<(String, String, String)>> {
    let mut files = vec![];
    for entry in value["files"]
        .as_array()
        .context("Cloud archive is invalid")?
    {
        if entry["Side"] != "local" || entry["Deleted"] == true {
            continue;
        }
        let text = |key: &str| {
            entry[key]
                .as_str()
                .map(str::to_owned)
                .context("Cloud archive is invalid")
        };
        let blob = text("Blob")?;
        ensure!(
            !blob.is_empty()
                && !blob.starts_with('.')
                && blob.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.'),
            "Cloud archive is invalid"
        );
        let name = text("Name")?;
        placed(rules, &name)?;
        files.push((name, text("Sha1")?.to_ascii_lowercase(), blob));
    }
    Ok(files)
}
/// `<rule>/<relative>` to the file on this host: only a name the rule itself would list.
fn placed(rules: &[LocalRule], name: &str) -> Result<(PathBuf, PathBuf)> {
    let (rule, relative) = name.split_once('/').context("Cloud save name is invalid")?;
    let rule = rules
        .iter()
        .find(|r| r.name == rule)
        .context("Cloud save rule is gone")?;
    let relative = PathBuf::from(relative);
    let parts = relative.components().count();
    ensure!(
        parts > 0
            && (rule.recursive || parts == 1)
            && !relative.to_string_lossy().contains('\\')
            && relative
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            && relative
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| simple_match(&rule.pattern, name)),
        "Cloud save name is invalid"
    );
    Ok((rule.root.clone(), relative))
}
/// The save file `relative` under `root`, with every directory on the way created without
/// following a link and still inside `root`.
fn safe_target(root: &Path, relative: &Path) -> Result<PathBuf> {
    let target = root.join(relative);
    let parent = target.parent().context("Cloud save path is invalid")?;
    mygs_runners::create_directory_no_symlinks(parent)?;
    let canonical = fs::canonicalize(root)?;
    ensure!(
        canonical == root && fs::canonicalize(parent)?.starts_with(&canonical),
        "Cloud save path leaves its root"
    );
    match fs::symlink_metadata(&target) {
        Ok(meta) => ensure!(meta.is_file(), "Cloud save path is not a plain file"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(target)
}
/// This host's saves against an archive: the files the archive holds (name to SHA-1 and
/// blob), and each file here that differs or that the archive lacks, by rule root.
struct AgainstArchive {
    wanted: std::collections::BTreeMap<String, (String, PathBuf)>,
    present: Vec<(String, mygs_library::cloud_record::CloudFile)>,
    aside: std::collections::BTreeMap<PathBuf, Vec<PathBuf>>,
}
fn against_archive(
    binding: &CloudBinding,
    manifest: &Path,
    sha256: &str,
    rules: &[LocalRule],
) -> Result<AgainstArchive> {
    let (value, _) = read_archive(manifest, binding, Some(sha256))?;
    let directory = manifest.parent().context("Cloud archive is invalid")?;
    let wanted = archived_local(&value, rules)?
        .into_iter()
        .map(|(name, sha1, blob)| (name, (sha1, directory.join(blob))))
        .collect::<std::collections::BTreeMap<_, _>>();
    let present = list_local(rules)?.context("This host's Cloud saves cannot be listed")?;
    let mut aside: std::collections::BTreeMap<PathBuf, Vec<PathBuf>> = Default::default();
    for (name, file) in &present {
        if wanted.get(name).map(|(sha1, _)| sha1) != Some(&file.sha1.to_ascii_lowercase()) {
            let (root, relative) = placed(rules, name)?;
            aside.entry(root).or_default().push(relative);
        }
    }
    Ok(AgainstArchive {
        wanted,
        present,
        aside,
    })
}
/// Before an interrupted download is downloaded again, every file on it is kept pinned: it
/// may be progress played on it, and what the redownload replaces is never kept only in the
/// core's archive.
fn pin_interrupted(record: &Record, copy: SaveCopy) -> Result<()> {
    let rules = record
        .rules
        .as_ref()
        .context("This interrupted Cloud download has no save rules")?;
    let listed = list_local(rules)?.context("This host's Cloud saves cannot be listed")?;
    let mut files: std::collections::BTreeMap<PathBuf, Vec<PathBuf>> = Default::default();
    for (name, _) in &listed {
        let (root, relative) = placed(rules, name)?;
        files.entry(root).or_default().push(relative);
    }
    for (root, files) in &files {
        copy(record.binding.app_id, CopyReason::Pinned, root, files)?;
    }
    // The saves from before the download, which this redownload also replaces for good.
    if let (Some(manifest), Some(sha256)) = (&record.backup, &record.backup_sha256) {
        if fs::symlink_metadata(manifest).is_ok() {
            pin_archived(&record.binding, manifest, sha256, "local", copy)?;
        } else {
            mygs_library::log::line(
                "steam",
                &format!(
                    "cloud archive app={} is gone; its redownload keeps this host's saves only",
                    record.binding.app_id
                ),
            );
        }
    }
    Ok(())
}
/// Puts this host's saves back exactly as the archive holds them, within the rules' roots:
/// every file there that differs or that the archive lacks is first kept pinned (it may be
/// progress played on the download), then replaced or removed.
fn restore_archive(
    binding: &CloudBinding,
    manifest: &Path,
    sha256: &str,
    rules: &[LocalRule],
    saved: Option<u64>,
    copy: SaveCopy,
) -> Result<()> {
    use sha1::{Digest, Sha1};
    let AgainstArchive {
        wanted,
        present,
        aside,
    } = against_archive(binding, manifest, sha256, rules)?;
    let mut stale = vec![];
    for (name, file) in &present {
        if wanted.get(name).map(|(sha1, _)| sha1) != Some(&file.sha1.to_ascii_lowercase()) {
            let (root, relative) = placed(rules, name)?;
            stale.push((root, relative, wanted.contains_key(name)));
        }
    }
    // Every path is checked before anything is copied or changed.
    let mut writes = vec![];
    let present: std::collections::BTreeMap<_, _> = present
        .into_iter()
        .map(|(name, file)| (name, file.sha1.to_ascii_lowercase()))
        .collect();
    for (name, (sha1, blob)) in &wanted {
        if present.get(name) != Some(sha1) {
            let (root, relative) = placed(rules, name)?;
            writes.push((safe_target(&root, &relative)?, sha1, blob));
        }
    }
    let mut removals = vec![];
    for (root, relative, replaced) in &stale {
        if !replaced {
            removals.push(safe_target(root, relative)?);
        }
    }
    for (root, files) in &aside {
        copy(binding.app_id, CopyReason::Pinned, root, files)?;
    }
    for path in removals {
        fs::remove_file(path)?;
    }
    for (target, sha1, blob) in writes {
        let bytes = fs::read(blob)?;
        ensure!(
            format!("{:x}", Sha1::digest(&bytes)) == *sha1,
            "Cloud archive changed"
        );
        let parent = target.parent().context("Cloud save path is invalid")?;
        let temporary = parent.join(format!(".mygs-restore-{}", std::process::id()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&temporary)?;
        file.write_all(&bytes)?;
        // Old saves keep an old time, so they never look newer than Cloud's.
        if let Some(saved) = saved {
            file.set_modified(UNIX_EPOCH + std::time::Duration::from_secs(saved))?;
        }
        file.sync_all()?;
        fs::rename(&temporary, &target)?;
    }
    Ok(())
}

fn log_auto(app: u32, choice: CloudChoice, local: Option<u64>, remote: Option<u64>) {
    let saved = |time: Option<u64>| time.map_or("unknown".into(), |t| t.to_string());
    mygs_library::log::line(
        "steam",
        &format!(
            "cloud auto app={app} kept={} local_saved={} remote_saved={}",
            if choice == CloudChoice::Remote {
                "cloud"
            } else {
                "local"
            },
            saved(local),
            saved(remote)
        ),
    );
}

/// The decision before play: the record of this account (or the newest of another), the
/// listed sides, and an interrupted download that must be restored again. `journal` tells
/// whether this host's saves are this account's own progress ([`own_progress`]).
fn decision(
    records: &RecordStore,
    binding: &CloudBinding,
    sides: &Sides,
    restoring_download: bool,
    journal: &SaveJournal,
) -> Result<(Decision, Option<SyncRecord>)> {
    let record = records
        .for_decision(
            RECORD_STORE,
            &binding.steam_id,
            &record_game_id(binding.app_id),
        )
        .map_err(|e| journal_unavailable_from(&e))?;
    let mut decision = decide(record.as_ref(), sides, &binding.steam_id);
    // A download the record proves (or Cloud holding all of this host's listed saves)
    // stays Cloud's win when files the listing left out are at stake: they are kept
    // pinned first, never settled by time.
    if sides.local_unlisted
        && matches!(decision, Decision::Conflict(_))
        && decide(
            record.as_ref(),
            &Sides {
                local_unlisted: false,
                ..sides.clone()
            },
            &binding.steam_id,
        ) == Decision::Download
    {
        decision = Decision::Download;
    }
    // Another account's record, but this host's saves are this account's own progress.
    // Newest wins.
    if let (Decision::OtherAccount(facts), Some(other)) = (&decision, &record)
        && own_progress(journal, binding, other).map_err(|e| journal_unavailable_from(&e))?
    {
        // That record is no sync of this account's Cloud: its own empty Cloud takes the
        // upload, it is no failed listing over recorded saves.
        decision = if sides.remote.is_empty() && !sides.local.is_empty() {
            Decision::Upload
        } else {
            Decision::Conflict(ConflictFacts {
                account_label: None,
                ..facts.clone()
            })
        };
    }
    if restoring_download
        && matches!(
            decision,
            Decision::Upload | Decision::Conflict(_) | Decision::OtherAccount(_)
        )
    {
        // Nobody played on a partially restored copy: its bytes are the broken download.
        decision = Decision::Download;
    }
    Ok((decision, record))
}

/// Whether this host's saves are this account's own progress although `other` (another
/// account's record) describes them: this account's pending upload holds a session of its
/// own that ended after everything `other` shows (its sync, its last session's end), and
/// that account has no offline play and no entry of its own for the game. A status MyGS wrote
/// on a failed or refused launch, a download, a restore or a retry is no progress.
fn own_progress(journal: &SaveJournal, binding: &CloudBinding, other: &SyncRecord) -> Result<bool> {
    if other.local_newer {
        return Ok(false);
    }
    let since = other
        .confirmed
        .max(other.exit.as_ref().map_or(0, |exit| exit.ended));
    let mut own = false;
    for record in journal.inventory(Some(binding.app_id))? {
        if record.binding.steam_id == other.account {
            return Ok(false);
        }
        own |= record.binding.steam_id == binding.steam_id
            && record.status.state == CloudState::PendingUpload
            && record.phase != Some(TransferPhase::Download)
            && record.played_unix.is_some_and(|played| played > since);
    }
    Ok(own)
}

/// A decision about to be carried out.
struct Settling {
    status: CloudStatus,
    sides: Sides,
    decision: Decision,
    record: Option<SyncRecord>,
    /// An older device's answer, if any; the gate decides within it.
    explicit: Option<CloudChoice>,
    /// The local side is a partly restored download.
    restoring: bool,
    /// The journal held nothing before this launch.
    fresh: bool,
}
enum Transferred {
    Done,
    /// Cloud moved since the comparison; nothing was transferred.
    Moved,
    /// Nothing may be transferred: this host's saves stay and upload later.
    KeepLocal,
    /// The interrupted download is restored exactly by the host, never played on.
    Interrupted,
}

impl CloudSession {
    /// Records what both sides hold after a confirmed transfer or equality. A failed write
    /// only costs a question later (equal sides need no record), so it never fails the launch.
    fn confirm(&self, sides: &Sides, direction: Direction, previous: Option<&SyncRecord>) {
        self.confirm_with(sides, direction, previous, None);
    }
    fn confirm_with(
        &self,
        sides: &Sides,
        direction: Direction,
        previous: Option<&SyncRecord>,
        exit: Option<Exit>,
    ) {
        self.confirmed.set(true);
        let mut sides = sides.clone();
        if direction == Direction::Upload {
            sides.remote = sides.local.clone();
        }
        let mut record = SyncRecord::confirmed(
            RECORD_STORE,
            &record_game(&self.binding),
            &self.binding.steam_id,
            &sides,
            direction,
            previous,
        );
        record.exit = exit;
        if let Err(error) = self
            .records
            .confirm(&record_game_id(self.binding.app_id), &record)
        {
            mygs_library::log::line(
                "steam",
                &format!(
                    "Cloud record for app {} not written: {error:#}",
                    self.binding.app_id
                ),
            );
        }
    }

    /// [`Self::prepare_with`] for tests, keeping no copies.
    #[cfg(test)]
    pub async fn prepare(
        runtime: &mut super::Runtime,
        binding: CloudBinding,
        journal: SaveJournal,
        records: RecordStore,
        action: CloudAction,
    ) -> Result<Self> {
        Self::prepare_with(
            runtime,
            binding,
            journal,
            records,
            action,
            &tests::keep_nothing,
        )
        .await
    }

    pub async fn prepare_with(
        runtime: &mut super::Runtime,
        binding: CloudBinding,
        journal: SaveJournal,
        records: RecordStore,
        action: CloudAction,
        copy: SaveCopy<'static>,
    ) -> Result<Self> {
        // Steam is unreachable: play locally and keep the progress pending.
        // Any requested transfer or conflict choice waits for the next online launch.
        let action = if runtime.is_offline() {
            CloudAction::Local
        } else {
            action
        };
        let authority = journal
            .authority(&binding)
            .map_err(|e| journal_unavailable_from(&e))?;
        let previous = journal
            .load(&binding)
            .map_err(|e| journal_unavailable_from(&e))?;
        let previous_phase = journal.phase(&binding)?;
        let before = journal
            .load_record(&binding)
            .map_err(|e| journal_unavailable_from(&e))?;
        if runtime.confirmed_cloud_unsupported() {
            // Native support metadata is independent evidence, unlike a preference toggle.
            // Preserve every old journal record for future recovery; no transfer is authorized.
            // A pending upload can never happen for a game without Cloud, so the record stops
            // counting as pending (it would otherwise hold every exit at the Cloud question).
            let unsupported = CloudStatus {
                state: CloudState::Disabled,
                reason: Some("cloud_unsupported".into()),
            };
            if previous
                .as_ref()
                .is_some_and(|status| status.state == CloudState::PendingUpload)
            {
                journal.mark(&binding, unsupported.clone())?;
            }
            return Ok(Self {
                binding,
                journal,
                records,
                upload: false,
                status: CloudStatus {
                    state: CloudState::Disabled,
                    reason: Some("cloud_unsupported".into()),
                },
                authority: Some(authority),
                before: None,
                copy,
                confirmed: Default::default(),
            });
        }
        let mut session = Self {
            binding,
            journal,
            records,
            upload: false,
            status: CloudStatus {
                state: CloudState::PendingUpload,
                reason: None,
            },
            authority: Some(authority),
            before,
            copy,
            confirmed: Default::default(),
        };
        if action == CloudAction::Local {
            if previous_phase == Some(TransferPhase::Download) {
                return Err(action_required(&CloudStatus {
                    state: CloudState::Failed,
                    reason: Some("download_interrupted".into()),
                }));
            }
            // A game Steam showed has no Cloud has nothing to upload later.
            if previous.as_ref().is_some_and(|status| {
                status.state == CloudState::Disabled
                    && status.reason.as_deref() == Some("cloud_unsupported")
            }) {
                session.status = previous.unwrap();
                return Ok(session);
            }
            // Through the Steam app, whose own sync may replace them: MyGS's unfinished
            // progress is backed up first, or it asks.
            if runtime.is_attached()
                && let Some(source) = session.journal.root.parent()
                && let Err(error) = back_up_unfinished(
                    source,
                    session.binding.app_id,
                    session.copy,
                    &host_places(session.binding.app_id),
                )
            {
                mygs_library::log::line(
                    "steam",
                    &format!(
                        "cloud backup app={} failed, asking: {error:#}",
                        session.binding.app_id
                    ),
                );
                return Err(action_required(&CloudStatus {
                    state: CloudState::Unavailable,
                    reason: Some("official_client_cloud_unavailable".into()),
                }));
            }
            // Offline or "keep local": native and Proton alike stay pending, and the next
            // online launch uploads by itself when Cloud has not moved.
            session.journal.mark_pending(&session.binding)?;
            session.journal.note_offline(&session.binding)?;
            if let Err(error) = session.records.mark_local_newer(
                RECORD_STORE,
                &session.binding.steam_id,
                &record_game_id(session.binding.app_id),
            ) {
                mygs_library::log::line(
                    "steam",
                    &format!("Cloud record not marked for offline play: {error:#}"),
                );
            }
            return Ok(session);
        }
        if previous.is_none() {
            session.journal.mark(
                &session.binding,
                CloudStatus {
                    state: CloudState::Failed,
                    reason: Some("sync_interrupted".into()),
                },
            )?;
        }
        let status = runtime
            .cloud_status(&session.binding)
            .await
            .unwrap_or_else(|error| {
                mygs_library::log::line("steam", &format!("Cloud status unavailable: {error:#}"));
                CloudStatus {
                    state: CloudState::Unavailable,
                    reason: None,
                }
            });
        if !matches!(status.state, CloudState::UpToDate | CloudState::Disabled) {
            mygs_library::log::line(
                "steam",
                &format!(
                    "Cloud status of app {}: {:?} {:?}",
                    session.binding.app_id, status.state, status.reason
                ),
            );
        }
        if status.state == CloudState::Disabled {
            mygs_library::log::line(
                "steam",
                &format!(
                    "Cloud status of app {}: Disabled {:?}{}",
                    session.binding.app_id,
                    status.reason,
                    if previous.is_some() {
                        ", older record kept"
                    } else {
                        ""
                    }
                ),
            );
            // Disabled Cloud does not authorize deleting an older pending record: it stays in
            // the journal for when Cloud is on again, but this session has nothing to upload,
            // so its end asks nothing (seen on Tricky Towers after an index bug).
            if previous.is_none() {
                session.journal.clear(&session.binding)?;
            }
            session.status = status;
            return Ok(session);
        }
        let restoring_download = previous_phase == Some(TransferPhase::Download);
        if status.state == CloudState::Syncing
            || (status.state == CloudState::Failed && !restoring_download)
            || (status.state == CloudState::Unavailable
                && !matches!(
                    status.reason.as_deref(),
                    Some("download_required" | "state_uninitialized")
                ))
        {
            if !previous
                .as_ref()
                .is_some_and(|p| p.state == CloudState::PendingUpload)
            {
                session.journal.mark(&session.binding, status.clone())?;
            }
            return Err(action_required(&status));
        }
        let sides = runtime
            .cloud_compare(&session.binding)
            .await
            .map_err(|e| compare_unavailable_from(&e))?;
        session.journal.note_reachable(&session.binding);
        let (decision, record) = decision(
            &session.records,
            &session.binding,
            &sides,
            restoring_download,
            &session.journal,
        )?;
        let conflict = status.state == CloudState::Conflict
            || matches!(decision, Decision::Conflict(_) | Decision::OtherAccount(_));
        // A choice for a conflict that is gone is stale: the launch syncs as usual. An
        // interrupted download stays a choice: "Use this host" restores it exactly.
        let explicit = action
            .conflict_choice()
            .filter(|_| conflict || restoring_download);
        session
            .settle(
                runtime,
                Settling {
                    status,
                    sides,
                    decision,
                    record,
                    explicit,
                    restoring: restoring_download,
                    fresh: previous.is_none(),
                },
            )
            .await
    }

    /// Carries out the side chosen. When Cloud moved between the comparison and the
    /// transfer, both sides are compared and settled once more; when it moves again, the
    /// game plays this host's saves and uploads later.
    async fn settle(mut self, runtime: &mut super::Runtime, mut now: Settling) -> Result<Self> {
        for attempt in 0..2 {
            match self.transfer(runtime, &now).await? {
                Transferred::Done => return Ok(self),
                Transferred::KeepLocal => {
                    return self.keep_local("conflict_preservation_unavailable");
                }
                Transferred::Interrupted => break,
                Transferred::Moved if attempt == 0 => {
                    let status = runtime
                        .cloud_status(&self.binding)
                        .await
                        .unwrap_or(CloudStatus {
                            state: CloudState::Unavailable,
                            reason: None,
                        });
                    let sides = runtime
                        .cloud_compare(&self.binding)
                        .await
                        .map_err(|e| compare_unavailable_from(&e))?;
                    // The same gate decides again; a partly restored side stays one.
                    let (decision, record) = decision(
                        &self.records,
                        &self.binding,
                        &sides,
                        now.restoring,
                        &self.journal,
                    )?;
                    now = Settling {
                        status,
                        sides,
                        decision,
                        record,
                        explicit: None,
                        restoring: now.restoring,
                        fresh: now.fresh,
                    };
                }
                Transferred::Moved => {}
            }
        }
        if now.restoring {
            // The Download phase and its archive stay: the host restores them exactly.
            return Err(action_required(&CloudStatus {
                state: CloudState::Failed,
                reason: Some("download_interrupted".into()),
            }));
        }
        self.keep_local("conflict_changed")
    }

    /// No transfer this launch: the game plays this host's saves, which stay pending.
    fn keep_local(mut self, reason: &str) -> Result<Self> {
        mygs_library::log::line(
            "steam",
            &format!(
                "cloud unavailable app={} reason={reason}, playing local, upload later",
                self.binding.app_id
            ),
        );
        self.journal.mark_pending(&self.binding)?;
        if let Err(error) = self.records.mark_local_newer(
            RECORD_STORE,
            &self.binding.steam_id,
            &record_game_id(self.binding.app_id),
        ) {
            mygs_library::log::line(
                "steam",
                &format!("Cloud record not marked for local play: {error:#}"),
            );
        }
        self.upload = false;
        self.status = CloudStatus {
            state: CloudState::PendingUpload,
            reason: Some(reason.into()),
        };
        Ok(self)
    }

    /// One transfer toward the chosen side. Before Cloud's save replaces this host's, the
    /// core archives both sides; without that archive this host's saves win, and an empty
    /// listed side is never uploaded over Cloud.
    async fn transfer(
        &mut self,
        runtime: &mut super::Runtime,
        now: &Settling,
    ) -> Result<Transferred> {
        let Settling {
            status,
            sides,
            decision,
            record,
            restoring,
            fresh,
            ..
        } = now;
        let native = status.state == CloudState::Conflict;
        let (choice, backup) = match gate(
            runtime,
            &self.binding,
            sides,
            decision,
            native,
            self.before.as_ref().filter(|_| *restoring),
            now.explicit,
            self.copy,
        )
        .await?
        {
            Gate::Take(choice, backup) => (choice, backup),
            Gate::Stay => return Ok(Transferred::KeepLocal),
            Gate::NotKept => return Err(not_kept(decision)),
            Gate::Restore => return Ok(Transferred::Interrupted),
        };
        let failed = CloudStatus {
            state: CloudState::Failed,
            reason: Some("sync_outcome_unknown".into()),
        };
        if choice == CloudChoice::Local {
            let uploaded = if native {
                self.journal.mark(
                    &self.binding,
                    CloudStatus {
                        state: CloudState::Conflict,
                        reason: Some("versions_diverged".into()),
                    },
                )?;
                runtime
                    .cloud_resolve(&self.binding, CloudChoice::Local)
                    .await
            } else {
                self.journal.mark_pending(&self.binding)?;
                runtime
                    .cloud_sync_compared(&self.binding, CloudDirection::Upload)
                    .await
            }
            .unwrap_or(failed.clone());
            match uploaded.state {
                CloudState::Conflict => return Ok(Transferred::Moved),
                CloudState::UpToDate => {}
                _ => {
                    self.journal.mark(&self.binding, uploaded.clone())?;
                    return Err(action_required(&uploaded));
                }
            }
            self.confirm(sides, Direction::Upload, record.as_ref());
            // Both sides now hold this host's saves: no download follows, so none can be
            // left interrupted without an archive.
            self.status = uploaded;
            self.upload = true;
            self.journal.mark_pending(&self.binding)?;
            return Ok(Transferred::Done);
        }
        // Equal sides are not archived, but Steam may still write over them: what they
        // hold is noted, so a failed sync that changed nothing plays them. Where this host
        // cannot list them, they are archived after all.
        let equal = *decision == Decision::InSync && !*restoring && backup.is_none();
        let untouched = match equal.then(|| self.untouched(runtime, sides)) {
            Some(Ok(untouched)) => Some(untouched),
            Some(Err(error)) => {
                mygs_library::log::line(
                    "steam",
                    &format!(
                        "equal saves of app {} not noted: {error:#}",
                        self.binding.app_id
                    ),
                );
                None
            }
            None => None,
        };
        let backup = if equal && untouched.is_none() && !sides.local.is_empty() {
            match archive_local(runtime, &self.binding).await {
                Ok(backup) => Some(backup),
                // A failed request also ends the core's session: play without a transfer.
                Err(error) => {
                    mygs_library::log::line(
                        "steam",
                        &format!(
                            "cloud backup app={} failed, keeping local without a transfer: {error:#}",
                            self.binding.app_id
                        ),
                    );
                    return Ok(Transferred::KeepLocal);
                }
            }
        } else {
            backup
        };
        // The pre-launch download; after an upload both sides are equal.
        let phase_before = self.journal.phase(&self.binding)?;
        self.journal.mark_download(
            &self.binding,
            match &untouched {
                Some(untouched) => ArchiveWrite::Untouched(untouched),
                None => ArchiveWrite::for_download(*restoring, backup.as_ref()),
            },
        )?;
        // Only a plain compared download is known to answer `unavailable` before it begins.
        let resolved = native && choice == CloudChoice::Remote;
        let downloaded = if resolved {
            runtime
                .cloud_resolve(&self.binding, CloudChoice::Remote)
                .await
        } else {
            runtime
                .cloud_sync_compared(&self.binding, CloudDirection::Download)
                .await
        }
        .unwrap_or(failed);
        if downloaded.state == CloudState::Conflict {
            return Ok(Transferred::Moved);
        }
        if !matches!(
            downloaded.state,
            CloudState::UpToDate | CloudState::Disabled
        ) {
            if !resolved && refused_before_transfer(&downloaded) {
                // No file moved, so no download was interrupted: the entry keeps the phase
                // it had, and the launch plays local (BioShock Remastered and Terraria,
                // 19 Dec 2026). The reason is a fixed code from the core, never a path.
                mygs_library::log::line(
                    "steam",
                    &format!(
                        "Cloud download of app {} refused before it began: {}",
                        self.binding.app_id,
                        downloaded.reason.as_deref().unwrap_or("none")
                    ),
                );
                self.journal
                    .mark_with_phase(&self.binding, downloaded.clone(), phase_before)?;
            } else {
                self.journal.mark(&self.binding, downloaded.clone())?;
            }
            return Err(action_required(&downloaded));
        }
        // Cloud answered as off: nothing was downloaded, so only equal sides are confirmed.
        if choice == CloudChoice::Remote
            && (downloaded.state == CloudState::UpToDate || *decision == Decision::InSync)
        {
            let direction = if *decision == Decision::InSync {
                Direction::InSync
            } else {
                Direction::Download
            };
            self.confirm(sides, direction, record.as_ref());
        }
        self.status = downloaded;
        self.upload = self.status.state == CloudState::UpToDate;
        if self.upload {
            self.journal.mark_pending(&self.binding)?;
        } else if *fresh {
            // Disabled Cloud does not authorize deleting an older pending record.
            self.journal.clear(&self.binding)?;
        }
        Ok(Transferred::Done)
    }

    /// What this host's saves hold before Steam's launch sync over equal sides, read by the
    /// rules of the game's last baseline: exactly the side the core compared, or an error.
    fn untouched(&self, runtime: &super::Runtime, sides: &Sides) -> Result<Untouched> {
        let source = self
            .journal
            .root
            .parent()
            .context("Steam configuration is unavailable")?;
        let saved = crate::state_files::read_json::<StartupRules>(
            &startup_rules_path(source, &self.binding)?,
            32 * 1024 * 1024,
            true,
        )?
        .context("This game's Cloud save roots are not known yet")?;
        // Another plan's rules may miss a folder this game's saves use now.
        ensure!(
            saved.version == 1
                && runtime
                    .reference_fingerprint
                    .as_ref()
                    .is_none_or(|plan| *plan == saved.fingerprint),
            "Cloud startup rules are of another plan"
        );
        let rules = rules_here(runtime, &self.binding, saved.local_rules)?;
        let listed = list_local(&rules)?.context("This host's Cloud saves cannot be listed")?;
        let here = Sides {
            remote_version: sides.remote_version.clone(),
            local: listed.iter().map(|(_, file)| file.clone()).collect(),
            remote: sides.local.clone(),
            ..Sides::default()
        };
        ensure!(
            decide(None, &here, &self.binding.steam_id) == Decision::InSync,
            "This host lists other saves than Steam"
        );
        Ok(Untouched {
            sha256: listing_sha256(listed)?,
            rules,
        })
    }

    /// The game never started, so it changed no saves: the pending mark preparation left
    /// goes back to what the journal held before, so it blocks nothing (the official
    /// client included). A failure only leaves the mark in place, as for any unfinished play.
    pub fn not_started(&mut self) {
        self.upload = false;
        self.authority.take();
        let result = (|| -> Result<()> {
            let marked = self.journal.load(&self.binding)?.is_some_and(|status| {
                status.state == CloudState::PendingUpload
                    && status.reason.as_deref() == Some("session_not_uploaded")
            });
            match &self.before {
                _ if !marked => Ok(()),
                // Both sides hold what this launch confirmed: nothing is pending, and an
                // earlier interrupted download is finished, not to be restored over it.
                _ if self.confirmed.get() => self.journal.clear(&self.binding),
                None => self.journal.clear(&self.binding),
                Some(record) => self.journal.put_back(record),
            }
        })();
        if let Err(error) = result {
            mygs_library::log::line(
                "steam",
                &format!(
                    "Cloud journal of app {} not restored after a launch that never started: {error:#}",
                    self.binding.app_id
                ),
            );
        }
    }

    /// Called only after every owned game child has stopped writing, while the core is alive.
    /// A failure stays pending; the host turns it into a `cloud_upload` job.
    pub async fn finish(&mut self, runtime: &mut super::Runtime) -> Result<CloudStatus> {
        if let Err(error) = self.journal.note_played(&self.binding) {
            mygs_library::log::line(
                "steam",
                &format!(
                    "Cloud play of app {} not noted: {error:#}",
                    self.binding.app_id
                ),
            );
        }
        self.upload_after(runtime, true).await
    }
    /// [`Self::finish`]'s upload (`played`), also for a retry with no game played.
    async fn upload_after(
        &mut self,
        runtime: &mut super::Runtime,
        played: bool,
    ) -> Result<CloudStatus> {
        if !self.upload {
            self.authority.take();
            return Ok(self.status.clone());
        }
        self.upload = false;
        // A game that played on an interrupted download leaves it for its exact restore:
        // that mixed state is never uploaded.
        if self.journal.phase(&self.binding)? == Some(TransferPhase::Download) {
            self.authority.take();
            return Ok(self.status.clone());
        }
        let status = runtime
            .cloud_sync(&self.binding, CloudDirection::Upload)
            .await
            .unwrap_or(CloudStatus {
                state: CloudState::Failed,
                reason: None,
            });
        // What this session left comes with the upload's reply. An older core is asked
        // once more, after the upload: any failed request ends the core's session, so a
        // listing before it could cost the upload itself. No listing, no exit state.
        let mut listing = runtime.take_upload_listing();
        // Cloud moved during play or the core lost its baseline: the game was just played
        // here, so this host's saves are the newest. Cloud's copy stays archived.
        // With no play, Cloud just moved: it stays pending for the next newest-save compare.
        let pinned = if status.state == CloudState::Conflict && played {
            // The same gate: this host's save (just played) wins only once Cloud's copy is
            // kept. The upload's listing names this host's side only: Cloud's side is
            // unlisted, not empty, so the empty-Cloud check does not apply here.
            let sides = Sides::default();
            let conflict = Decision::Conflict(ConflictFacts {
                local_saved: listing.as_ref().and_then(|s| s.local_saved),
                remote_saved: listing.as_ref().and_then(|s| s.remote_saved),
                local_bytes: 0,
                remote_bytes: 0,
                remote_device: None,
                account_label: None,
            });
            matches!(
                gate(
                    runtime,
                    &self.binding,
                    &sides,
                    &conflict,
                    true,
                    None,
                    Some(CloudChoice::Local),
                    self.copy,
                )
                .await?,
                Gate::Take(CloudChoice::Local, _)
            )
        } else {
            false
        };
        let status = if status.state == CloudState::Conflict && !pinned {
            CloudStatus {
                state: CloudState::PendingUpload,
                reason: Some("versions_diverged".into()),
            }
        } else if status.state == CloudState::Conflict {
            let saved = listing.as_ref();
            log_auto(
                self.binding.app_id,
                CloudChoice::Local,
                saved.and_then(|s| s.local_saved),
                saved.and_then(|s| s.remote_saved),
            );
            match resolve_conflict(
                runtime,
                &self.journal,
                &self.binding,
                status,
                CloudChoice::Local,
                ArchiveWrite::Keep,
            )
            .await
            {
                Ok(resolved) => {
                    listing = None;
                    resolved
                }
                Err(error) => {
                    mygs_library::log::line(
                        "steam",
                        &format!(
                            "Cloud upload of app {} stays pending: {error:#}",
                            self.binding.app_id
                        ),
                    );
                    CloudStatus {
                        state: CloudState::PendingUpload,
                        reason: Some("versions_diverged".into()),
                    }
                }
            }
        } else {
            status
        };
        self.status = if status.state == CloudState::UpToDate {
            self.journal.clear(&self.binding)?;
            // Both sides now hold these files; an unknown version only costs the next
            // launch its baseline start. Without a listing the next launch still finds
            // both sides equal.
            let listed = match listing {
                Some(sides) => Some(sides),
                None => runtime.cloud_compare(&self.binding).await.ok(),
            };
            if let Some(sides) = listed {
                let exit = Exit::now(&sides.local, true);
                self.confirm_with(&sides, Direction::Upload, None, Some(exit));
            }
            status
        } else {
            let pending = CloudStatus {
                state: CloudState::PendingUpload,
                reason: Some(status.reason.unwrap_or_else(|| "sync_failed".into())),
            };
            self.journal.mark(&self.binding, pending.clone())?;
            let listed = match listing {
                Some(sides) => Some(sides),
                None => runtime.cloud_compare(&self.binding).await.ok(),
            };
            // Cloud holding these files later is this upload arrived after all, whatever
            // was reported here.
            if let Some(sides) = listed
                && let Err(error) = self.records.note_exit(
                    RECORD_STORE,
                    &self.binding.steam_id,
                    &record_game_id(self.binding.app_id),
                    &sides.local,
                )
            {
                mygs_library::log::line(
                    "steam",
                    &format!(
                        "Cloud exit of app {} not recorded: {error:#}",
                        self.binding.app_id
                    ),
                );
            }
            pending
        };
        self.authority.take();
        Ok(self.status.clone())
    }
}

/// Native resolution first archives and verifies both save versions. This is called only
/// under the account/app journal authority and the caller's game-admission or maintenance lease.
async fn resolve_conflict(
    runtime: &mut super::Runtime,
    journal: &SaveJournal,
    binding: &CloudBinding,
    current: CloudStatus,
    choice: CloudChoice,
    archive: ArchiveWrite<'_>,
) -> Result<CloudStatus> {
    if current.state != CloudState::Conflict {
        return Err(action_required(&CloudStatus {
            state: CloudState::Failed,
            reason: Some("conflict_changed".into()),
        }));
    }
    // An interrupted resolution cannot authorize the next normal Play or an implicit transfer.
    let status = CloudStatus {
        state: CloudState::Conflict,
        reason: Some("versions_diverged".into()),
    };
    match choice {
        // The Download phase records the archive taken for this resolution, never an
        // older one.
        CloudChoice::Remote => {
            journal.write_marked(binding, status, Some(TransferPhase::Download), archive)?
        }
        CloudChoice::Local => journal.mark(binding, status)?,
    }
    let resolved = runtime
        .cloud_resolve(binding, choice)
        .await
        .unwrap_or(CloudStatus {
            state: CloudState::Failed,
            reason: Some("sync_outcome_unknown".into()),
        });
    if resolved.state != CloudState::UpToDate {
        // Keep the recovery record even if preservation was unavailable. The native core never
        // enters its destructive resolver before both snapshots are safely stored and rechecked.
        journal.mark(binding, resolved.clone())?;
        return Err(action_required(&resolved));
    }
    Ok(resolved)
}

/// Describes the actual launch, not merely the catalogue entry. The native core independently
/// checks its authenticated identity and registered content before any file transfer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudBinding {
    #[serde(default)]
    pub backend: CloudBackend,
    pub app_id: u32,
    pub steam_id: String,
    pub content_path: PathBuf,
    pub home: PathBuf,
    pub platform: CloudPlatform,
    pub compat_data_path: Option<PathBuf>,
}
impl CloudBinding {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.app_id != 0
                && self.steam_id.len() == 17
                && self.steam_id.bytes().all(|b| b.is_ascii_digit())
                && self.steam_id.parse::<u64>().is_ok(),
            "Cloud account or app identity is invalid"
        );
        ensure!(
            self.content_path.is_absolute()
                && self.home.is_absolute()
                && self
                    .compat_data_path
                    .as_ref()
                    .is_none_or(|p| p.is_absolute()),
            "Cloud launch mapping is invalid"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TransferPhase {
    Download,
    Upload,
    LocalOnly,
}
#[derive(Clone, Serialize, Deserialize)]
struct Record {
    #[serde(default)]
    phase: Option<TransferPhase>,
    version: u32,
    binding: CloudBinding,
    status: CloudStatus,
    updated_unix: u64,
    /// The core's verified archive (its `manifest.json` on this host) taken before this
    /// entry's download; only while the Download phase lasts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    backup: Option<PathBuf>,
    /// The SHA-256 of that manifest when it was taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    backup_sha256: Option<String>,
    /// The newest time of this host's saves when that archive was taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    backup_saved: Option<u64>,
    /// Without an archive: the hash of this host's saves (listed by `rules`) before a launch
    /// sync over equal sides, which proves that a failed one changed nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    untouched_sha256: Option<String>,
    /// The game's Cloud save rules with their roots on this host, from the last archive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rules: Option<Vec<LocalRule>>,
    /// Background retries that failed at Cloud setup since the last launch or Retry.
    #[serde(default, skip_serializing_if = "is_zero")]
    setup_failures: u32,
    /// When a session was marked pending without Cloud (offline, or Play without Cloud):
    /// its background upload waits until Cloud answered after this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    offline_since: Option<u64>,
    /// A background retry needs another account: it waits for a launch or a Retry.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    waits_for_launch: bool,
    /// A game played on this interrupted download (its core could not be stopped): its
    /// saves are kept pinned before the archive is restored over them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    played_on_download: bool,
    /// When this account's last game session on these saves ended: the only proof of its own
    /// progress. MyGS's own marks (a restore, a refused download, a setup failure) never set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    played_unix: Option<u64>,
}
fn is_zero(value: &u32) -> bool {
    *value == 0
}
impl Record {
    /// This interrupted download left every save as it was.
    fn still_untouched(&self) -> bool {
        let (Some(sha256), Some(rules)) = (&self.untouched_sha256, &self.rules) else {
            return false;
        };
        list_local(rules)
            .ok()
            .flatten()
            .and_then(|listed| listing_sha256(listed).ok())
            .is_some_and(|now| now == *sha256)
    }
    fn blocks_official_client(&self) -> bool {
        self.phase != Some(TransferPhase::LocalOnly)
            && !matches!(
                self.status.state,
                CloudState::Disabled | CloudState::UpToDate
            )
    }
}

/// What a journal write does with the entry's recorded archive.
enum ArchiveWrite<'a> {
    Keep,
    Clear,
    Set(&'a DownloadBackup),
    /// Nothing archived: both sides were equal, and this is what they held.
    Untouched(&'a Untouched),
}
impl<'a> ArchiveWrite<'a> {
    /// For a download: a retry of an interrupted one keeps the archive from before it; a
    /// new one records its own, and one into an empty side (no archive) clears an older.
    fn for_download(restoring: bool, taken: Option<&'a DownloadBackup>) -> Self {
        match (restoring, taken) {
            (true, _) => Self::Keep,
            (false, Some(taken)) => Self::Set(taken),
            (false, None) => Self::Clear,
        }
    }
}

/// Owner-facing status deliberately excludes account credentials, prefixes and save paths.
#[derive(Debug, Serialize)]
pub struct CloudSummary {
    pub recovery_id: String,
    pub account_label: String,
    pub backend: CloudBackend,
    pub app_id: u32,
    pub state: CloudState,
}
impl CloudSummary {
    fn from_binding(binding: &CloudBinding, state: CloudState) -> Result<Self> {
        Ok(Self {
            recovery_id: recovery_id(binding)?,
            account_label: format!(
                "Steam account …{}",
                &binding.steam_id[binding.steam_id.len() - 4..]
            ),
            backend: binding.backend,
            app_id: binding.app_id,
            state,
        })
    }
}
fn recovery_id(binding: &CloudBinding) -> Result<String> {
    binding.validate()?;
    Ok(mygs_library::sha256_hex(&format!(
        "mygs-cloud-recovery-v1:{}",
        serde_json::to_string(binding)?
    )))
}
fn record_filename(binding: &CloudBinding) -> String {
    match binding.backend {
        CloudBackend::Standalone => format!("{}.json", binding.app_id),
        CloudBackend::Hybrid => format!("{}.hybrid.json", binding.app_id),
    }
}
fn parse_record_filename(name: &str) -> Option<(u32, CloudBackend)> {
    let (app, backend) = if let Some(app) = name.strip_suffix(".hybrid.json") {
        (app, CloudBackend::Hybrid)
    } else {
        (name.strip_suffix(".json")?, CloudBackend::Standalone)
    };
    let numeric: u32 = app.parse().ok()?;
    (numeric != 0 && numeric.to_string() == app).then_some((numeric, backend))
}

/// Owner-local, read-only inventory. Pending progress survives logout and account switches.
/// The historical name is retained for callers; it deliberately never reads credentials.
/// Steam's own metadata showed this app has no Cloud (a journal record MyGS marked
/// `cloud_unsupported`), so no route needs a Cloud authority before play.
pub(crate) fn known_without_cloud(root: &Path, app_id: u32) -> bool {
    SaveJournal::new(root.join("cloud-journal"))
        .inventory(Some(app_id))
        .is_ok_and(|records| {
            records.iter().any(|record| {
                record.status.state == CloudState::Disabled
                    && record.status.reason.as_deref() == Some("cloud_unsupported")
            })
        })
}
pub fn pending_for_current_account(root: &Path) -> Result<Vec<CloudSummary>> {
    SaveJournal::new(root.join("cloud-journal")).all_summaries()
}
pub(crate) fn saved_account_id(root: &Path) -> Result<Option<String>> {
    let path = root.join("session.json");
    if matches!(fs::symlink_metadata(&path), Err(ref error) if error.kind() == std::io::ErrorKind::NotFound)
    {
        return Ok(None);
    }
    let session = super::read_session(&path)?;
    Ok(Some(session.steam_id))
}

/// Explicit owner recovery without launching a game or selecting another backend.
/// The original account/install/home/prefix and the live core must still agree.
pub async fn retry_pending_upload(root: &Path, app_id: &str) -> Result<CloudSummary> {
    recover_pending_upload(root, app_id, CloudAction::Retry, &no_copy).await
}

/// The owner must explicitly select a save version. Callers hold the same exclusive host
/// maintenance lease as retry_pending_upload for the entire native core lifetime.
pub async fn recover_pending_upload(
    root: &Path,
    app_id: &str,
    action: CloudAction,
    copy: SaveCopy<'_>,
) -> Result<CloudSummary> {
    crate::valid_app(app_id)?;
    let session = super::read_session(&root.join("session.json"))?;
    let journal = SaveJournal::new(root.join("cloud-journal"));
    let binding = journal
        .saved_binding(&session.steam_id, app_id.parse()?)?
        .context("No pending standalone Cloud upload for this account and game")?;
    ensure!(
        binding.backend == CloudBackend::Standalone,
        "Legacy recovery cannot select official Steam Cloud progress"
    );
    recover_pending_by_id(root, &recovery_id(&binding)?, action, copy).await
}

/// Recover exactly the persisted account/backend/mapping selected by the owner. A hash is
/// an opaque selector, not authorization: identity and native mapping are rechecked below.
/// Caller holds both host admission and lifetime maintenance locks until this returns.
pub async fn recover_pending_by_id(
    root: &Path,
    id: &str,
    action: CloudAction,
    copy: SaveCopy<'_>,
) -> Result<CloudSummary> {
    recover_pending_by_id_until(root, id, action, copy, std::future::pending()).await
}
/// [`recover_pending_by_id`] that a background retry stops when `stop` ends (a launch, or
/// the job's stop): it ends its core first, by pid if need be, and only then gives up the
/// entry's authority, installation and admission, so nothing restores or downloads over
/// saves that core may still write. The entry stays as the stop found it.
pub async fn recover_pending_by_id_until(
    root: &Path,
    id: &str,
    action: CloudAction,
    copy: SaveCopy<'_>,
    stop: impl std::future::Future<Output = ()>,
) -> Result<CloudSummary> {
    ensure!(
        action == CloudAction::Retry || action.conflict_choice().is_some(),
        "Invalid Cloud recovery action"
    );
    // The retry job of the host decides by these codes.
    use crate::contract::{Recovery, recovery_error};
    let gone = |message: &'static str| recovery_error(Recovery::Gone(message));
    let account = |message: String| recovery_error(Recovery::Account(message));
    let journal = SaveJournal::new(root.join("cloud-journal"));
    let binding = journal
        .binding_by_recovery_id(id)?
        .ok_or_else(|| gone("Cloud recovery entry not found; refresh pending progress"))?;
    let _authority = journal.authority(&binding)?;
    // An account problem stops background retries quietly until a launch.
    let account = |message: String| {
        if let Err(note) = journal.note_waits_for_launch(&binding) {
            mygs_library::log::line("steam", &format!("Cloud account wait not noted: {note:#}"));
        }
        account(message)
    };
    if journal.load(&binding)?.is_none() {
        return Err(gone("Cloud recovery entry no longer exists"));
    }
    let installation;
    let mut runtime = match binding.backend {
        CloudBackend::Standalone => {
            let metadata = super::read_session(&root.join("session.json"))
                .map_err(|error| account(format!("{error:#}")))?;
            if metadata.steam_id != binding.steam_id {
                return Err(account(
                    "Connect the original Steam account before retrying this progress".into(),
                ));
            }
            crate::consent::ensure_account_acknowledged(root, &metadata.steam_id)?;
            if crate::client::running() {
                return Err(recovery_error(Recovery::CloseSteam));
            }
            installation = crate::installation_lease::InstallationLease::acquire(
                root,
                &binding.app_id.to_string(),
            )?;
            let mut runtime = acquire_recovery_runtime(root, &binding)
                .await
                .inspect_err(|error| count_setup_failure(&journal, &binding, error))?;
            if saved_account_id(root)?.as_deref() != Some(binding.steam_id.as_str()) {
                ensure!(
                    runtime.stop().await,
                    "Steam Cloud cleanup is unverified; keep this recovery entry quarantined"
                );
                return Err(account("Steam account changed before Cloud retry".into()));
            }
            runtime
        }
        CloudBackend::Hybrid => {
            // Only the official client's actual identity has authority here. MyGS may be signed
            // into a different catalogue account or fully logged out; neither supplies a token.
            installation = crate::installation_lease::InstallationLease::acquire(
                root,
                &binding.app_id.to_string(),
            )?;
            super::Runtime::attach_official().await?
        }
    };
    let result = match installation.revalidate(&binding.content_path) {
        Ok(()) => {
            stopped_when(&mut runtime, stop, async |runtime| {
                recover_pending_with_core(
                    runtime,
                    &journal,
                    &records_at(root),
                    &binding,
                    action,
                    copy,
                )
                .await
            })
            .await
        }
        Err(error) => Err(error),
    };
    // Attached helpers detach; they never stop or log out official Steam.
    let stopped = runtime.stop().await;
    settled(&journal, &binding, result, stopped)
}
/// A retry's result once its core was stopped (`stopped`). A core that may still run is
/// [`CoreStillRunning`], whatever the retry did: its entry waits for a launch, so no
/// background retry starts a second core over saves the first may still write.
fn settled(
    journal: &SaveJournal,
    binding: &CloudBinding,
    result: Result<CloudSummary>,
    stopped: bool,
) -> Result<CloudSummary> {
    let result = match result {
        Err(error) if error.is::<CoreStillRunning>() => Err(error),
        _ if !stopped => Err(anyhow::Error::new(CoreStillRunning)),
        result => result,
    };
    result.inspect_err(|error| {
        count_setup_failure(journal, binding, error);
        // Anything the background cannot settle by itself waits quietly for a launch
        // instead of looping.
        if !retries_by_itself(error)
            && let Err(note) = journal.note_waits_for_launch(binding)
        {
            mygs_library::log::line("steam", &format!("Cloud account wait not noted: {note:#}"));
        }
    })
}
/// `work` on the core, or `stop`: a stopped one ends the core (by pid if need be) before it
/// returns. A stopped retry is a temporary failure; a core that would not end is
/// [`CoreStillRunning`]: the entry stays quarantined and waits for a launch.
async fn stopped_when<T>(
    runtime: &mut super::Runtime,
    stop: impl std::future::Future<Output = ()>,
    work: impl AsyncFnOnce(&mut super::Runtime) -> Result<T>,
) -> Result<T> {
    let finished = tokio::select! {
        result = work(&mut *runtime) => Some(result),
        () = stop => None,
    };
    if let Some(result) = finished {
        return result;
    }
    if !runtime.stop_or_kill().await {
        return Err(anyhow::Error::new(CoreStillRunning));
    }
    Err(crate::contract::launch_took_host().into())
}
/// A failure a later background retry can settle: temporary ones, setup failures (counted
/// apart), a Steam app that has to close first, and an entry that is gone.
fn retries_by_itself(error: &anyhow::Error) -> bool {
    let typed = crate::contract::store_error(error);
    setup_failure(error)
        || typed.category == mygs_store_contract::ErrorCategory::Temporary
        || typed.code == mygs_store_contract::codes::PROGRESS_UNKNOWN
        || typed.code == mygs_store_contract::codes::CLOSE_REQUIRED
}
/// A retry that failed at Cloud setup, wherever in the retry, is counted, so a setup step
/// that keeps failing stops its retries.
fn count_setup_failure(journal: &SaveJournal, binding: &CloudBinding, error: &anyhow::Error) {
    if setup_failure(error)
        && let Err(note) = journal.note_setup_failure(binding)
    {
        mygs_library::log::line(
            "steam",
            &format!("Cloud setup failure not counted: {note:#}"),
        );
    }
}
/// Whether retrying this entry signs in through MyGS (a standalone entry); a Steam-app
/// entry attaches to the running Steam app instead.
pub fn recovery_signs_in(root: &Path, id: &str) -> Result<bool> {
    Ok(SaveJournal::new(root.join("cloud-journal"))
        .binding_by_recovery_id(id)?
        .is_some_and(|binding| binding.backend == CloudBackend::Standalone))
}

/// The core that ran a Cloud transfer could not be confirmed stopped, even ended by its
/// pid: it may still be writing, so nothing is restored over its files.
#[derive(Debug)]
pub struct CoreStillRunning;
impl std::fmt::Display for CoreStillRunning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Steam Cloud cleanup is unverified; keep this recovery entry quarantined")
    }
}
impl std::error::Error for CoreStillRunning {}

/// The game plays on the saves as they are, while a core that may still write keeps its
/// interrupted download from being restored: the entry keeps its Download phase and
/// archive, and the next restore first keeps this host's saves pinned (that play's progress).
pub(crate) fn play_on_interrupted_download(root: &Path, app_id: u32) -> Result<()> {
    let journal = SaveJournal::new(root.join("cloud-journal"));
    for record in journal.inventory(Some(app_id))? {
        if record.phase == Some(TransferPhase::Download) {
            journal.note_played_on_download(&record.binding)?;
        }
    }
    Ok(())
}

/// A Steam Cloud setup step on this host failed (as opposed to Steam Cloud itself).
pub fn setup_failure(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(|cause| cause.is::<CloudSetupUnavailable>())
        || action_reason(error).as_deref() == Some("cloud_setup_unavailable")
}

/// Whether the entry `id` waits for a launch or a Retry: its background retries stopped.
/// A gone or unreadable entry does not wait.
pub fn waits_for_launch(root: &Path, id: &str) -> bool {
    let journal = SaveJournal::new(root.join("cloud-journal"));
    journal
        .binding_by_recovery_id(id)
        .ok()
        .flatten()
        .and_then(|binding| journal.load_record(&binding).ok().flatten())
        .is_some_and(|record| record.waits_for_launch)
}

/// Sign-ins a background retry may spend: it leaves a launch at least two and never
/// starts during a sign-in failure or cooldown, so it cannot cause `signin_rate_limited`.
pub fn background_sign_in_allowed(root: &Path) -> bool {
    super::read_session(&root.join("session.json")).is_ok_and(|session| {
        crate::core_auth_budget::background_may_sign_in(root, &session.steam_id)
    })
}

/// "Use Steam's saves": a Steam-app copy's unfinished MyGS entries for `app_id` stop
/// blocking it. Only the journal entries go; MyGS's archives and backups stay as they are.
/// Each MyGS standalone entry's saves are kept pinned first: an entry whose backup
/// fails stays and `false` is answered, so the Steam app does not start over saves without a copy.
pub(crate) fn resolve_for_steam_app(
    root: &Path,
    app_id: u32,
    copy: SaveCopy,
    places: &HostPlaces,
) -> Result<bool> {
    let journal = SaveJournal::new(root.join("cloud-journal"));
    let mut kept = true;
    for record in journal.inventory(Some(app_id))? {
        if !record.blocks_official_client() {
            continue;
        }
        if record.binding.backend == CloudBackend::Standalone
            && let Err(error) = back_up_entry(root, &journal, &record, copy, places)
        {
            mygs_library::log::line(
                "steam",
                &format!("cloud backup app={app_id} failed, entry kept: {error:#}"),
            );
            kept = false;
            continue;
        }
        journal.clear(&record.binding)?;
    }
    if kept {
        mygs_library::log::line(
            "steam",
            &format!("app {app_id} uses Steam's saves; MyGS's unfinished Cloud entry is resolved"),
        );
    }
    Ok(kept)
}

/// Owner rule for a pre-launch download that failed twice: each of `app_id`'s
/// interrupted downloads gets back exactly the saves its archive holds, then stays a
/// pending upload, so the game plays local. One over equal sides has no archive: it
/// goes on when it changed no save. `false`, touching nothing, when an interrupted download
/// has neither (a half-restored copy is never played).
pub fn restore_interrupted(root: &Path, app_id: u32, copy: SaveCopy) -> Result<bool> {
    restore_interrupted_for(root, app_id, false, copy)
}
/// [`restore_interrupted`] for the same entries [`download_in_flight_for`] reads: for a
/// standalone launch only the signed-in account's, so another account's entry is never
/// restored or made to refuse this launch.
pub fn restore_interrupted_for(
    root: &Path,
    app_id: u32,
    standalone: bool,
    copy: SaveCopy,
) -> Result<bool> {
    let journal = SaveJournal::new(root.join("cloud-journal"));
    let read = || -> Result<Vec<Record>> {
        Ok(journal
            .launch_entries(root, app_id, standalone)?
            .into_iter()
            .filter(|record| record.phase == Some(TransferPhase::Download))
            .collect())
    };
    // Each entry's session authority is held until its restore ends, also when the launch
    // that asked for it gave up waiting: no launch or retry starts on those saves meanwhile.
    let held: Vec<CloudBinding> = read()?.into_iter().map(|record| record.binding).collect();
    let _owners = held
        .iter()
        .map(|binding| journal.authority(binding))
        .collect::<Result<Vec<_>>>()?;
    let interrupted = read()?;
    ensure!(
        interrupted
            .iter()
            .all(|record| held.contains(&record.binding)),
        "Cloud journal is already being updated"
    );
    if interrupted.is_empty()
        || interrupted.iter().any(|record| {
            (record.backup.is_none() || record.backup_sha256.is_none() || record.rules.is_none())
                && !record.still_untouched()
        })
    {
        return Ok(false);
    }
    for record in interrupted {
        restore_entry(&journal, &record, copy)?;
    }
    mygs_library::log::line(
        "steam",
        &format!("cloud download app={app_id} failed twice, saves from before it restored"),
    );
    Ok(true)
}
fn restore_entry(journal: &SaveJournal, record: &Record, copy: SaveCopy) -> Result<()> {
    if let (Some(manifest), Some(sha256), Some(rules)) =
        (&record.backup, &record.backup_sha256, &record.rules)
    {
        // What differs from the archive may be progress: a game played on this download, or
        // another account's on a shared prefix. It is kept pinned, never only as a half
        // download.
        restore_archive(
            &record.binding,
            manifest,
            sha256,
            rules,
            record.backup_saved,
            copy,
        )?;
    } else {
        ensure!(
            record.still_untouched(),
            "This interrupted Cloud download has no backup"
        );
    }
    journal.mark_with_phase(
        &record.binding,
        CloudStatus {
            state: CloudState::PendingUpload,
            reason: Some("download_interrupted".into()),
        },
        Some(TransferPhase::Upload),
    )
}

/// Whether a download of `app_id` was interrupted: for a standalone launch only the
/// signed-in account's entries are read, else every account's. An unreadable entry is an
/// error, never taken for an interrupted download.
pub fn download_in_flight_for(root: &Path, app_id: u32, standalone: bool) -> Result<bool> {
    Ok(SaveJournal::new(root.join("cloud-journal"))
        .launch_entries(root, app_id, standalone)?
        .iter()
        .any(|record| record.phase == Some(TransferPhase::Download)))
}

/// Before `app_id` plays where MyGS cannot sync it (the Steam app route), each unfinished
/// MyGS entry's saves get a progress backup of its Cloud rule roots; the entries stay
/// pending. An interrupted download is skipped: it is restored, never backed up.
/// Fails, so the caller asks as before, when the journal is unreadable or an entry's
/// saves cannot be backed up.
pub(crate) fn back_up_unfinished(
    root: &Path,
    app_id: u32,
    copy: SaveCopy,
    places: &HostPlaces,
) -> Result<()> {
    let journal = SaveJournal::new(root.join("cloud-journal"));
    for record in journal.inventory(Some(app_id))? {
        // A Steam-app (Hybrid) entry is the Steam app's own session, whose saves the Steam
        // app syncs itself: only a MyGS standalone entry holds MyGS-only progress.
        if !record.blocks_official_client()
            || record.phase == Some(TransferPhase::Download)
            || record.binding.backend != CloudBackend::Standalone
        {
            continue;
        }
        back_up_entry(root, &journal, &record, copy, places)?;
    }
    Ok(())
}
/// One entry's saves under its Cloud rule roots as a pinned progress backup (see
/// [`back_up_unfinished`]).
fn back_up_entry(
    root: &Path,
    journal: &SaveJournal,
    record: &Record,
    copy: SaveCopy,
    places: &HostPlaces,
) -> Result<()> {
    let app_id = record.binding.app_id;
    let rules = match &record.rules {
        // Rules recorded earlier are held to the entry's current places, as the baseline
        // rules are: a progress move leaves them naming the old prefix.
        Some(rules) => {
            let places = binding_places(&record.binding, places);
            ensure!(
                rules.iter().all(|rule| valid_rule(rule)
                    && places.iter().any(|place| rule.root.starts_with(place))),
                "This game's recorded Cloud save roots are outside its save places"
            );
            rules.clone()
        }
        // No archive recorded them: the rules of the app's last baseline. They
        // are kept on the entry for later. Without those either, every file in the places
        // Cloud saves of this copy can be (its prefix's user and ProgramData folders, the
        // Steam API root) is kept instead. A native game's saves can be anywhere in the
        // owner's home, too large to keep whole, so it fails and the launch is refused.
        None => match startup_rules_on_host(root, &record.binding, places) {
            Ok(rules) => {
                journal.record_rules(&record.binding, &rules)?;
                rules
            }
            Err(error) => {
                ensure!(record.binding.compat_data_path.is_some(), "{error:#}");
                // The wide places leave out the install folder (far too large to keep
                // whole): they cover only an app whose cached Cloud rules name no save there.
                ensure!(
                    !install_may_hold_saves(places.steam_root.as_deref(), app_id),
                    "{error:#}"
                );
                let wide = every_save_place(&record.binding, places);
                ensure!(!wide.is_empty(), "{error:#}");
                wide
            }
        },
    };
    // A rule root that is not there holds nothing: no root at all is no backup.
    ensure!(
        rules.iter().any(|rule| rule.root.is_dir()),
        "None of this game's Cloud save roots exists"
    );
    let listed = list_local(&rules)?.context("This host's Cloud saves cannot be listed")?;
    let mut files: std::collections::BTreeMap<PathBuf, Vec<PathBuf>> = Default::default();
    for (name, _) in &listed {
        let (root, relative) = placed(&rules, name)?;
        files.entry(root).or_default().push(relative);
    }
    for (root, files) in &files {
        copy(app_id, CopyReason::Pinned, root, files)?;
    }
    Ok(())
}

/// Where this host keeps a game's Cloud saves when no core runs: the core's Steam
/// root from the runtime configuration and a native game's recorded home roots.
pub(crate) fn host_places(app: u32) -> HostPlaces {
    HostPlaces {
        steam_root: super::RuntimeConfig::from_env()
            .ok()
            .map(|config| config.root),
        native: crate::progress::host_store()
            .and_then(|store| crate::client::recorded_native_home(&store, &app.to_string()))
            .ok()
            .flatten(),
    }
}

/// What the host knows of a game's save places when no core runs: the core's Steam root
/// (for the Steam API root) and a native game's recorded home roots.
#[derive(Default)]
pub struct HostPlaces {
    pub steam_root: Option<PathBuf>,
    pub native: Option<mygs_library::progress::HomeRoots>,
}

/// The Cloud save rules of the app's last baseline (`cloud-startup/<account>/<app>.json`),
/// placed on this host and held to the same places as an archive's: the binding's
/// prefix, content and core home, the Steam API root, and a native record's roots, where
/// the baseline core saw them under its own home.
fn startup_rules_on_host(
    source: &Path,
    binding: &CloudBinding,
    places: &HostPlaces,
) -> Result<Vec<LocalRule>> {
    let saved = crate::state_files::read_json::<StartupRules>(
        &startup_rules_path(source, binding)?,
        32 * 1024 * 1024,
        true,
    )?
    .context("This game's Cloud save roots are not known yet")?;
    ensure!(saved.version == 1, "Cloud startup rules are invalid");
    let mut rules: Vec<LocalRule> = serde_json::from_value(saved.local_rules)?;
    for rule in &mut rules {
        ensure!(plain_path(&rule.root), "Cloud save rule is invalid");
        let moved = places
            .native
            .as_ref()
            .zip(rule.root.strip_prefix(&binding.home).ok());
        rule.root = match moved {
            Some((native, rest)) => {
                if let Ok(rest) = rest.strip_prefix(".config") {
                    native.config.join(rest)
                } else if let Ok(rest) = rest.strip_prefix(".local/share") {
                    native.data.join(rest)
                } else {
                    native.home.join(rest)
                }
            }
            // A folder the game spelled its own way: back up what it holds, not a stray.
            None => match &binding.compat_data_path {
                Some(prefix) => crate::core_reference::game_spelling(prefix, &rule.root)?,
                None => rule.root.clone(),
            },
        };
        let allowed = binding_places(binding, places);
        ensure!(
            valid_rule(rule) && allowed.iter().any(|place| rule.root.starts_with(place)),
            "Cloud save rule is outside this game's save places"
        );
    }
    Ok(rules)
}
/// Whether the app's cached Cloud rules (appinfo `ufs`) may put a save under its install
/// folder (a `GameInstall` root, or a root moved to it). Unknown rules may.
fn install_may_hold_saves(steam_root: Option<&Path>, app: u32) -> bool {
    let Some(ufs) = steam_root
        .and_then(|root| crate::appinfo::read_apps(root, &[app].into()).ok())
        .and_then(|mut apps| apps.remove(&app))
        .and_then(|mut record| record.get_mut("ufs").map(serde_json::Value::take))
        .filter(serde_json::Value::is_object)
    else {
        return true;
    };
    let names_install = |list: &str, key: &str| match ufs.get(list) {
        None => false,
        Some(rules) => rules.as_object().is_none_or(|rules| {
            rules.values().any(|rule| {
                rule.get(key)
                    .and_then(serde_json::Value::as_str)
                    .is_none_or(|root| root.eq_ignore_ascii_case("gameinstall"))
            })
        }),
    };
    names_install("savefiles", "root") || names_install("rootoverrides", "useinstead")
}
/// Every folder a Cloud save of this binding can be in that is small enough to keep whole:
/// its prefix's user and ProgramData folders and the Steam API root, as far as they exist.
fn every_save_place(binding: &CloudBinding, places: &HostPlaces) -> Vec<LocalRule> {
    let mut roots = vec![];
    if let Some(prefix) = &binding.compat_data_path {
        let user = mygs_library::progress::user_data_subtree(prefix);
        if let Some(drive) = user.parent().and_then(Path::parent) {
            roots.push(drive.join("ProgramData"));
        }
        roots.push(user);
    }
    if let (Some(steam), Ok(account)) = (&places.steam_root, binding.steam_id.parse::<u64>()) {
        roots.push(
            steam
                .join("userdata")
                .join((account as u32).to_string())
                .join(binding.app_id.to_string())
                .join("remote"),
        );
    }
    roots
        .into_iter()
        .filter(|root| plain_path(root) && root.is_dir())
        .enumerate()
        .map(|(index, root)| LocalRule {
            name: index.to_string(),
            root,
            pattern: "*".into(),
            recursive: true,
            storage_root: default_storage(),
            relative: String::new(),
        })
        .collect()
}

/// Where a binding's Cloud saves may be on this host: its prefix, content and core home, the
/// Steam API root, and a native record's home roots.
fn binding_places(binding: &CloudBinding, places: &HostPlaces) -> Vec<PathBuf> {
    let mut allowed = vec![binding.home.clone(), binding.content_path.clone()];
    allowed.extend(binding.compat_data_path.clone());
    if let (Some(root), Ok(account)) = (&places.steam_root, binding.steam_id.parse::<u64>()) {
        allowed.push(
            root.join("userdata")
                .join((account as u32).to_string())
                .join(binding.app_id.to_string())
                .join("remote"),
        );
    }
    if let Some(native) = &places.native {
        allowed.extend([
            native.home.clone(),
            native.config.clone(),
            native.data.clone(),
        ]);
    }
    allowed
}
/// A rule name and pattern that can only name files under the rule's own root.
fn valid_rule(rule: &LocalRule) -> bool {
    !rule.name.is_empty()
        && !rule.name.contains(['/', '\\'])
        && rule.name != ".."
        && !rule.pattern.contains(['/', '\\'])
        && plain_path(&rule.root)
}

/// "Retry Cloud" for a Steam-app copy: the core alone syncs each unfinished standalone
/// entry of `app_id` as a launch would (an interrupted download is restored, then uploaded
/// back), with no game started. The caller makes sure the Steam app is closed: a core
/// sign-in beside it signs the Steam app out.
pub(crate) async fn sync_without_play(
    root: &Path,
    app_id: u32,
    action: CloudAction,
    copy: SaveCopy<'static>,
) -> Result<()> {
    let journal = SaveJournal::new(root.join("cloud-journal"));
    for record in journal.inventory(Some(app_id))? {
        if !record.blocks_official_client() || record.binding.backend != CloudBackend::Standalone {
            continue;
        }
        let binding = record.binding;
        let metadata = super::read_session(&root.join("session.json"))?;
        ensure!(
            metadata.steam_id == binding.steam_id,
            "Connect the original Steam account before retrying this progress"
        );
        crate::consent::ensure_account_acknowledged(root, &metadata.steam_id)?;
        let installation =
            crate::installation_lease::InstallationLease::acquire(root, &app_id.to_string())?;
        let mut runtime = acquire_recovery_runtime(root, &binding).await?;
        let result = async {
            installation.revalidate(&binding.content_path)?;
            let actual = runtime.cloud_binding(
                binding.app_id,
                binding.content_path.clone(),
                binding.platform,
                binding.compat_data_path.clone(),
            )?;
            ensure!(
                actual == binding,
                "Cloud retry no longer matches the saved account or launch mapping"
            );
            let mut session = CloudSession::prepare_with(
                &mut runtime,
                actual,
                SaveJournal::new(root.join("cloud-journal")),
                records_at(root),
                action,
                copy,
            )
            .await?;
            session.upload_after(&mut runtime, false).await
        }
        .await;
        if !runtime.stop_or_kill().await {
            return Err(anyhow::Error::new(CoreStillRunning));
        }
        let status = result?;
        mygs_library::log::line(
            "steam",
            &format!(
                "Cloud retry of app {app_id} without play: {:?}",
                status.state
            ),
        );
    }
    Ok(())
}

// Recovery must preserve the same protected installed-content, prefix and native progress
// view as Play. A plain lease would retire that view and make a real pending upload
// unregistered. A native game reads its progress record (`<config>/mygs/progress`) without
// establishing one: no record means the core's own home, as when the entry was written.
async fn acquire_recovery_runtime(root: &Path, binding: &CloudBinding) -> Result<super::Runtime> {
    let native_roots = match &binding.compat_data_path {
        Some(_) => None,
        None => mygs_library::progress::Store::at(root.parent().unwrap_or(root).join("progress"))
            .location(&mygs_library::sha256_hex(&format!(
                "steam:{}",
                binding.app_id
            )))?
            .and_then(|location| match location {
                mygs_library::progress::Location::Home(roots) => Some(roots),
                _ => None,
            }),
    };
    super::Runtime::acquire_for_mapping(
        root,
        &binding.app_id.to_string(),
        &binding.steam_id,
        &crate::core_reference::ReferenceMapping {
            shared: Vec::new(),
            content_path: binding.content_path.clone(),
            compat_data_path: binding.compat_data_path.clone(),
            native_roots,
            // Steam's own prefix needs its tool, as at Play; a MyGS environment names its own.
            compat_tool: binding
                .compat_data_path
                .as_deref()
                .and_then(crate::steam::prefix_tool),
        },
    )
    .await
}

/// The Cloud records beside the Steam root (`<config>/mygs/cloud-records`).
pub fn records_at(root: &Path) -> RecordStore {
    RecordStore::at(root.parent().unwrap_or(root).join("cloud-records"))
}

#[cfg(test)]
async fn retry_pending_with_core(
    runtime: &mut super::Runtime,
    journal: &SaveJournal,
    binding: &CloudBinding,
) -> Result<CloudSummary> {
    let records = records_at(&journal.root);
    recover_pending_with_core(
        runtime,
        journal,
        &records,
        binding,
        CloudAction::Retry,
        &no_copy,
    )
    .await
}
async fn recover_pending_with_core(
    runtime: &mut super::Runtime,
    journal: &SaveJournal,
    records: &RecordStore,
    binding: &CloudBinding,
    action: CloudAction,
    copy: SaveCopy<'_>,
) -> Result<CloudSummary> {
    let actual = runtime.cloud_binding(
        binding.app_id,
        binding.content_path.clone(),
        binding.platform,
        binding.compat_data_path.clone(),
    )?;
    ensure!(
        actual == *binding,
        "Cloud retry no longer matches the saved account or launch mapping"
    );
    let previous = journal.load(binding)?.context("No pending Cloud upload")?;
    if !((previous.state == CloudState::PendingUpload
        && journal.phase(binding)? != Some(TransferPhase::Download))
        || action.conflict_choice().is_some())
    {
        // The job ends; Play restores the interrupted download.
        return Err(crate::contract::recovery_error(
            crate::contract::Recovery::Gone(
                "Restore this interrupted Cloud download through Play before uploading progress",
            ),
        ));
    }
    let status = runtime.cloud_status(binding).await?;
    if let Some(choice) = action.conflict_choice() {
        let interrupted = journal
            .load_record(binding)?
            .filter(|record| record.phase == Some(TransferPhase::Download));
        let sides = runtime
            .cloud_compare(binding)
            .await
            .map_err(|e| compare_unavailable_from(&e))?;
        let (decision, _) = decision(records, binding, &sides, interrupted.is_some(), journal)?;
        let taken = match gate(
            runtime,
            binding,
            &sides,
            &decision,
            true,
            interrupted.as_ref(),
            Some(choice),
            copy,
        )
        .await?
        {
            Gate::Take(_, taken) => taken,
            // A half-written download is never uploaded: its saves from before it
            // come back exactly instead, once the core has stopped.
            Gate::Restore => {
                ensure!(
                    runtime.stop().await,
                    "Steam Cloud cleanup is unverified; keep this recovery entry quarantined"
                );
                let record = journal
                    .load_record(binding)?
                    .context("No pending Cloud upload")?;
                restore_entry(journal, &record, copy)?;
                return CloudSummary::from_binding(binding, CloudState::PendingUpload);
            }
            Gate::Stay | Gate::NotKept => {
                return Err(action_required(&CloudStatus {
                    state: CloudState::Unavailable,
                    reason: Some("conflict_preservation_unavailable".into()),
                }));
            }
        };
        let archive = ArchiveWrite::for_download(interrupted.is_some(), taken.as_ref());
        let resolved =
            match resolve_conflict(runtime, journal, binding, status, choice, archive).await {
                Ok(resolved) => resolved,
                Err(error) => {
                    // Keep the owner-visible upload recovery entry after failed preservation or
                    // native resolution. A later explicit Retry inspects the fresh core first.
                    let reason = journal.load(binding)?.and_then(|status| status.reason);
                    journal.mark(
                        binding,
                        CloudStatus {
                            state: CloudState::PendingUpload,
                            reason,
                        },
                    )?;
                    return Err(error);
                }
            };
        journal.clear(binding)?;
        return CloudSummary::from_binding(binding, resolved.state);
    }
    let native_conflict = status.state == CloudState::Conflict;
    let ready = matches!(
        status.state,
        CloudState::UpToDate | CloudState::PendingUpload
    ) || native_conflict
        || (status.state == CloudState::Unavailable
            && matches!(
                status.reason.as_deref(),
                Some("download_required" | "state_uninitialized")
            ));
    if !ready {
        // A status a retry cannot settle (Cloud off, busy or failing) waits for a launch.
        wait_for_launch(journal, binding);
        return Err(action_required(&status));
    }
    // The same decision as Play: progress newer than Cloud uploads; a conflict, or Cloud
    // moved over this pending upload, goes to the newest save. When Cloud moves
    // during the transfer it is settled once more, then stays pending quietly: a background
    // retry never asks.
    let mut status = status;
    for round in 0..2 {
        if round > 0 {
            status = runtime.cloud_status(binding).await?;
        }
        if let Some(state) =
            recover_round(runtime, journal, records, binding, &status, copy).await?
        {
            return CloudSummary::from_binding(binding, state);
        }
    }
    journal.mark_with_phase(
        binding,
        CloudStatus {
            state: CloudState::PendingUpload,
            reason: Some("conflict_changed".into()),
        },
        Some(TransferPhase::Upload),
    )?;
    wait_for_launch(journal, binding);
    CloudSummary::from_binding(binding, CloudState::PendingUpload)
}
/// A background retry that settled nothing would only repeat itself: it stops quietly until
/// a launch or a Retry.
fn wait_for_launch(journal: &SaveJournal, binding: &CloudBinding) {
    if let Err(note) = journal.note_waits_for_launch(binding) {
        mygs_library::log::line("steam", &format!("Cloud launch wait not noted: {note:#}"));
    }
}
/// One comparison and transfer of a background retry; `None` when Cloud moved meanwhile.
async fn recover_round(
    runtime: &mut super::Runtime,
    journal: &SaveJournal,
    records: &RecordStore,
    binding: &CloudBinding,
    status: &CloudStatus,
    copy: SaveCopy<'_>,
) -> Result<Option<CloudState>> {
    let native_conflict = status.state == CloudState::Conflict;
    let sides = runtime
        .cloud_compare(binding)
        .await
        .map_err(|e| compare_unavailable_from(&e))?;
    journal.note_reachable(binding);
    let (decision, record) = decision(records, binding, &sides, false, journal)?;
    let game_id = record_game_id(binding.app_id);
    let confirm = |sides: &Sides, direction| {
        let record = SyncRecord::confirmed(
            RECORD_STORE,
            &record_game(binding),
            &binding.steam_id,
            sides,
            direction,
            record.as_ref(),
        );
        if let Err(error) = records.confirm(&game_id, &record) {
            mygs_library::log::line("steam", &format!("Cloud record not written: {error:#}"));
        }
    };
    if decision == Decision::InSync && !native_conflict {
        confirm(&sides, Direction::InSync);
        journal.clear(binding)?;
        return Ok(Some(CloudState::UpToDate));
    }
    // The same gate as a launch; when nothing may move, the entry waits quietly.
    let (choice, backup) = match gate(
        runtime,
        binding,
        &sides,
        &decision,
        native_conflict,
        None,
        None,
        copy,
    )
    .await?
    {
        Gate::Take(choice, backup) => (choice, backup),
        Gate::Stay | Gate::NotKept | Gate::Restore => {
            wait_for_launch(journal, binding);
            return Ok(Some(CloudState::PendingUpload));
        }
    };
    let failed = CloudStatus {
        state: CloudState::Failed,
        reason: Some("sync_outcome_unknown".into()),
    };
    let status = if choice == CloudChoice::Remote {
        journal.mark_download(binding, ArchiveWrite::for_download(false, backup.as_ref()))?;
        if native_conflict {
            runtime.cloud_resolve(binding, CloudChoice::Remote).await
        } else {
            runtime
                .cloud_sync_compared(binding, CloudDirection::Download)
                .await
        }
    } else if native_conflict {
        journal.mark(
            binding,
            CloudStatus {
                state: CloudState::Conflict,
                reason: Some("versions_diverged".into()),
            },
        )?;
        runtime.cloud_resolve(binding, CloudChoice::Local).await
    } else {
        runtime
            .cloud_sync_compared(binding, CloudDirection::Upload)
            .await
    }
    .unwrap_or(failed);
    let pending = CloudStatus {
        state: CloudState::PendingUpload,
        reason: Some("download_interrupted".into()),
    };
    if status.state == CloudState::Conflict {
        // The core refused before it transferred anything.
        journal.mark_with_phase(binding, pending, Some(TransferPhase::Upload))?;
        return Ok(None);
    }
    Ok(Some(if status.state == CloudState::UpToDate {
        if choice == CloudChoice::Remote {
            confirm(&sides, Direction::Download);
        } else {
            let mut uploaded = sides.clone();
            uploaded.remote = sides.local.clone();
            confirm(&uploaded, Direction::Upload);
        }
        journal.clear(binding)?;
        CloudState::UpToDate
    } else if choice == CloudChoice::Remote {
        // The download failed: this host's saves come back exactly and stay pending, so
        // the job never loops on an interrupted download. The core stops first, as
        // on the Play path: a request that timed out may still be writing.
        if !runtime.stop_or_kill().await {
            mygs_library::log::line(
                "steam",
                &format!(
                    "Cloud download of app {} not restored: the core did not stop; Play restores it",
                    binding.app_id
                ),
            );
            return Err(action_required(&status));
        }
        if let Some(record) = journal.load_record(binding)?
            && let Err(error) = restore_entry(journal, &record, copy)
        {
            mygs_library::log::line(
                "steam",
                &format!(
                    "Cloud download of app {} not restored, Play restores it: {error:#}",
                    binding.app_id
                ),
            );
        }
        return Err(action_required(&status));
    } else {
        journal.mark(
            binding,
            CloudStatus {
                state: CloudState::PendingUpload,
                reason: status.reason,
            },
        )?;
        CloudState::PendingUpload
    }))
}

/// Loading is read-only: terminal failures never schedule a retry. Callers must receive an explicit
/// user decision before retrying a record. Mark pending before gameplay and clear only on a verified
/// terminal upload acknowledgement. A crash therefore leaves recoverable work.
pub struct SaveJournal {
    root: PathBuf,
}
impl SaveJournal {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
    pub fn saved_binding(&self, steam_id: &str, app_id: u32) -> Result<Option<CloudBinding>> {
        Ok(self
            .record_for_app(steam_id, app_id, CloudBackend::Standalone)?
            .map(|record| record.binding))
    }

    fn record_for_app(
        &self,
        steam_id: &str,
        app_id: u32,
        backend: CloudBackend,
    ) -> Result<Option<Record>> {
        let identity = CloudBinding {
            backend,
            app_id,
            steam_id: steam_id.into(),
            content_path: "/".into(),
            home: "/".into(),
            platform: CloudPlatform::LinuxNative,
            compat_data_path: None,
        };
        let Some(directory) = self.account_dir(&identity, false)? else {
            return Ok(None);
        };
        let record = match read_record(&directory.join(record_filename(&identity))) {
            Ok(record) => record,
            Err(error)
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        ensure!(
            record.version == 1
                && record.binding.steam_id == steam_id
                && record.binding.app_id == app_id
                && record.binding.backend == backend,
            "Cloud journal belongs to a different account or app"
        );
        record.binding.validate()?;
        Ok(Some(record))
    }
    fn move_lock(&self, app_id: u32) -> PathBuf {
        self.root
            .with_extension("move-locks")
            .join(app_id.to_string())
    }

    fn authority(
        &self,
        binding: &CloudBinding,
    ) -> Result<(mygs_library::content_lease::ContentLease, JournalLock)> {
        let content =
            mygs_library::content_lease::ContentLease::read(&self.move_lock(binding.app_id))?;
        let directory = self
            .account_dir(binding, true)?
            .context("Cloud journal is unavailable")?;
        let path = directory.join(format!(".{}.session", binding.app_id));
        // The background check holds it only for an instant: a launch waits that out.
        let mut lock = private_lock(&path);
        for _ in 0..20 {
            if lock.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            lock = private_lock(&path);
        }
        Ok((content, lock?))
    }

    pub(crate) fn check_content_move(&self, app_id: u32, source: &Path) -> Result<()> {
        if self.inventory(Some(app_id))?.iter().any(|record| {
            record.binding.content_path == source
                && !(record.status.state == CloudState::Disabled
                    && record.status.reason.as_deref() == Some("cloud_unsupported"))
        }) {
            return Err(crate::contract::installation_not_ready(
                "Resolve Steam Cloud progress for this copy before moving it",
            )
            .into());
        }
        Ok(())
    }

    pub(crate) fn guard_content_move(
        &self,
        app_id: u32,
        source: &Path,
    ) -> Result<mygs_library::content_lease::ContentLease> {
        let lock = mygs_library::content_lease::ContentLease::write(&self.move_lock(app_id))?;
        self.check_content_move(app_id, source)?;
        Ok(lock)
    }

    /// Read-only account inventory. Entries from both backends stay separate.
    pub fn summaries(&self, steam_id: &str) -> Result<Vec<CloudSummary>> {
        self.account_records(steam_id)?
            .into_iter()
            .filter(|record| record.phase != Some(TransferPhase::LocalOnly))
            .map(|record| CloudSummary::from_binding(&record.binding, record.status.state))
            .collect()
    }
    pub fn all_summaries(&self) -> Result<Vec<CloudSummary>> {
        self.all_records()?
            .into_iter()
            .filter(|record| record.phase != Some(TransferPhase::LocalOnly))
            .map(|record| CloudSummary::from_binding(&record.binding, record.status.state))
            .collect()
    }
    /// Whether an older version left an entry of `app_id` whose saves were only ever local;
    /// the summaries leave these out.
    pub(crate) fn has_local_only(&self, app_id: u32) -> Result<bool> {
        Ok(self
            .inventory(Some(app_id))?
            .iter()
            .any(|record| record.phase == Some(TransferPhase::LocalOnly)))
    }
    pub fn binding_by_recovery_id(&self, id: &str) -> Result<Option<CloudBinding>> {
        ensure!(
            id.len() == 64
                && id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "Invalid Cloud recovery identifier"
        );
        for record in self.all_records()? {
            if recovery_id(&record.binding)? == id {
                return Ok(Some(record.binding));
            }
        }
        Ok(None)
    }
    fn all_records(&self) -> Result<Vec<Record>> {
        self.inventory(None)
    }

    /// Per-game preflight opens only that game's two possible files in each account.
    fn inventory(&self, app_id: Option<u32>) -> Result<Vec<Record>> {
        ensure!(self.root.is_absolute(), "Cloud journal location is invalid");
        match fs::symlink_metadata(&self.root) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error).context("Could not read Cloud recovery inventory"),
            Ok(metadata) => ensure!(
                metadata.is_dir()
                    && metadata.uid() == unsafe { libc::geteuid() }
                    && metadata.permissions().mode() & 0o077 == 0,
                "Cloud journal must be a private directory owned by this user"
            ),
        }
        let mut records = Vec::new();
        for (index, entry) in fs::read_dir(&self.root)?.enumerate() {
            ensure!(index < 1024, "Cloud account inventory is too large");
            let entry = entry?;
            let name = entry.file_name();
            let Some(account) = name
                .to_str()
                .filter(|name| name.len() == 17 && name.bytes().all(|b| b.is_ascii_digit()))
            else {
                continue;
            };
            if let Some(app_id) = app_id {
                for backend in [CloudBackend::Standalone, CloudBackend::Hybrid] {
                    records.extend(self.record_for_app(account, app_id, backend)?);
                }
                continue;
            }
            let account_records = self.account_records(account)?;
            ensure!(
                records.len() + account_records.len() <= 4096,
                "Cloud recovery inventory is too large"
            );
            records.extend(account_records);
        }
        records.sort_by(|a, b| {
            (&a.binding.steam_id, a.binding.app_id, a.binding.backend).cmp(&(
                &b.binding.steam_id,
                b.binding.app_id,
                b.binding.backend,
            ))
        });
        Ok(records)
    }
    fn account_records(&self, steam_id: &str) -> Result<Vec<Record>> {
        let identity = CloudBinding {
            backend: CloudBackend::Standalone,
            app_id: 1,
            steam_id: steam_id.into(),
            content_path: "/".into(),
            home: "/".into(),
            platform: CloudPlatform::LinuxNative,
            compat_data_path: None,
        };
        let Some(directory) = self.account_dir(&identity, false)? else {
            return Ok(Vec::new());
        };
        let mut result = Vec::new();
        for (index, entry) in fs::read_dir(&directory)?.enumerate() {
            ensure!(index < 16384, "Cloud recovery directory is too large");
            let entry = entry?;
            let name = entry.file_name();
            let Some((app, backend)) = name.to_str().and_then(parse_record_filename) else {
                continue;
            };
            let record = read_record(&entry.path())?;
            ensure!(
                record.version == 1
                    && record.binding.steam_id == steam_id
                    && record.binding.app_id == app
                    && record.binding.backend == backend,
                "Cloud journal needs recovery"
            );
            record.binding.validate()?;
            ensure!(result.len() < 4096, "Cloud recovery inventory is too large");
            result.push(record);
        }
        result.sort_by_key(|record| (record.binding.app_id, record.binding.backend));
        Ok(result)
    }

    fn account_dir(&self, binding: &CloudBinding, create: bool) -> Result<Option<PathBuf>> {
        binding.validate()?;
        ensure!(self.root.is_absolute(), "Cloud journal location is invalid");
        for path in [&self.root, &self.root.join(&binding.steam_id)] {
            if create {
                match DirBuilder::new().mode(0o700).create(path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e).context("Could not create private cloud journal"),
                }
            }
            let metadata = match fs::symlink_metadata(path) {
                Ok(m) => m,
                Err(e) if !create && e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e).context("Could not read cloud journal"),
            };
            ensure!(
                metadata.is_dir()
                    && metadata.uid() == unsafe { libc::geteuid() }
                    && metadata.permissions().mode() & 0o077 == 0,
                "Cloud journal must be a private directory owned by this user"
            );
        }
        Ok(Some(self.root.join(&binding.steam_id)))
    }

    pub fn load(&self, binding: &CloudBinding) -> Result<Option<CloudStatus>> {
        Ok(self.load_record(binding)?.map(|record| record.status))
    }
    fn phase(&self, binding: &CloudBinding) -> Result<Option<TransferPhase>> {
        Ok(self.load_record(binding)?.and_then(|record| record.phase))
    }
    fn load_record(&self, binding: &CloudBinding) -> Result<Option<Record>> {
        let Some(directory) = self.account_dir(binding, false)? else {
            return Ok(None);
        };
        let record = match read_record(&directory.join(record_filename(binding))) {
            Ok(record) => record,
            Err(error)
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        // Steam showed this app has no Cloud, so a reinstall elsewhere has nothing to lose:
        // the record follows the game instead of blocking it.
        let without_cloud = record.status.state == CloudState::Disabled
            && record.status.reason.as_deref() == Some("cloud_unsupported");
        ensure!(
            record.version == 1
                && record.binding.backend == binding.backend
                && record.binding.app_id == binding.app_id
                && record.binding.steam_id == binding.steam_id
                && (without_cloud
                    || (record.binding.platform == binding.platform
                        && record.binding.content_path == binding.content_path)),
            "Cloud journal belongs to a different launch mapping; recover it before synchronization"
        );
        if without_cloud && record.binding != *binding {
            return Ok(Some(Record {
                binding: binding.clone(),
                phase: None,
                ..record
            }));
        }
        if record.binding != *binding {
            // A progress move or an older build left the same install's record at other save
            // paths.
            // The launch compares both sides from the current location, so the state carries
            // over; the next mark writes the current paths.
            mygs_library::log::line(
                "steam",
                &format!(
                    "Cloud journal of app {} moved to the current location",
                    binding.app_id
                ),
            );
            // What the saves held was noted at the old paths: it proves nothing here.
            return Ok(Some(Record {
                binding: binding.clone(),
                untouched_sha256: None,
                ..record
            }));
        }
        Ok(Some(record))
    }

    pub fn mark(&self, binding: &CloudBinding, status: CloudStatus) -> Result<()> {
        let phase = self.phase(binding)?;
        self.mark_with_phase(binding, status, phase)
    }
    fn mark_with_phase(
        &self,
        binding: &CloudBinding,
        status: CloudStatus,
        phase: Option<TransferPhase>,
    ) -> Result<()> {
        self.write_marked(binding, status, phase, ArchiveWrite::Keep)
    }
    /// Writes the entry's status and phase. Everything else the entry holds (its archive,
    /// rules, offline time and setup failures) is kept unless `archive` says otherwise.
    fn write_marked(
        &self,
        binding: &CloudBinding,
        status: CloudStatus,
        phase: Option<TransferPhase>,
        archive: ArchiveWrite<'_>,
    ) -> Result<()> {
        let directory = self
            .account_dir(binding, true)?
            .context("Cloud journal is unavailable")?;
        let _lock = mutation_lock(&directory, binding.app_id)?;
        // Do not overwrite an earlier pending save from another prefix or content location.
        let old = self.load_record(binding)?;
        let mut record = Record {
            phase,
            version: 1,
            binding: binding.clone(),
            status,
            updated_unix: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
            backup: None,
            backup_sha256: None,
            backup_saved: None,
            untouched_sha256: None,
            rules: None,
            setup_failures: 0,
            offline_since: None,
            waits_for_launch: false,
            played_on_download: false,
            played_unix: None,
        };
        if let Some(old) = old {
            record.backup = old.backup;
            record.backup_sha256 = old.backup_sha256;
            record.backup_saved = old.backup_saved;
            record.untouched_sha256 = old.untouched_sha256;
            record.rules = old.rules;
            record.setup_failures = old.setup_failures;
            record.offline_since = old.offline_since;
            record.waits_for_launch = old.waits_for_launch;
            record.played_on_download = old.played_on_download;
            record.played_unix = old.played_unix;
        }
        if !matches!(archive, ArchiveWrite::Keep) {
            record.backup = None;
            record.backup_sha256 = None;
            record.backup_saved = None;
            record.untouched_sha256 = None;
        }
        match &archive {
            ArchiveWrite::Keep | ArchiveWrite::Clear => {}
            ArchiveWrite::Untouched(untouched) => {
                record.untouched_sha256 = Some(untouched.sha256.clone());
                record.rules = Some(untouched.rules.clone());
            }
            ArchiveWrite::Set(taken) => {
                record.backup = Some(taken.manifest.clone());
                record.backup_sha256 = Some(taken.sha256.clone());
                record.backup_saved = taken.saved;
                record.rules = Some(taken.rules.clone());
            }
        }
        self.persist(&directory, &record)?;
        if let ArchiveWrite::Set(taken) = archive
            && let Err(error) = self.keep_archives(binding.app_id, &taken.manifest)
        {
            mygs_library::log::line(
                "steam",
                &format!(
                    "cloud archive app={} not marked kept: {error:#}",
                    binding.app_id
                ),
            );
        }
        Ok(())
    }
    /// Names every archive of `app_id` an entry still records in `keep-<app>.json` beside
    /// them, so the core never prunes one an interrupted download is restored from.
    /// shortcut: the list is rewritten only when an archive is recorded, so one an entry no
    /// longer needs stays until the game's next download; rewrite it on clear if that matters.
    fn keep_archives(&self, app_id: u32, manifest: &Path) -> Result<()> {
        let folder = manifest
            .parent()
            .and_then(Path::parent)
            .context("Cloud archive is invalid")?;
        ensure!(
            fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_dir()),
            "Cloud archive folder is not a plain folder"
        );
        let names: std::collections::BTreeSet<String> = self
            .inventory(Some(app_id))?
            .iter()
            .filter_map(|record| record.backup.as_deref()?.parent())
            .filter(|snapshot| snapshot.parent() == Some(folder))
            .filter_map(|snapshot| Some(snapshot.file_name()?.to_str()?.to_owned()))
            .collect();
        let temporary = folder.join(format!(".keep-{app_id}-{}.tmp", std::process::id()));
        let result = (|| -> Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&temporary)?;
            file.write_all(&serde_json::to_vec(&names)?)?;
            file.sync_all()?;
            // The rename replaces a link there, never what it points at.
            fs::rename(&temporary, folder.join(format!("keep-{app_id}.json")))?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }
    /// Puts an entry back exactly as it was (a launch that never started).
    fn put_back(&self, record: &Record) -> Result<()> {
        let directory = self
            .account_dir(&record.binding, true)?
            .context("Cloud journal is unavailable")?;
        let _lock = mutation_lock(&directory, record.binding.app_id)?;
        self.persist(&directory, record)
    }
    /// The Download phase of a pre-launch or background download, with the archive taken
    /// for it. A cancelled or timed out request cannot authorize another launch on restart.
    fn mark_download(&self, binding: &CloudBinding, archive: ArchiveWrite<'_>) -> Result<()> {
        self.write_marked(
            binding,
            CloudStatus {
                state: CloudState::Failed,
                reason: Some("download_interrupted".into()),
            },
            Some(TransferPhase::Download),
            archive,
        )
    }
    /// This entry was marked pending without Cloud.
    fn note_offline(&self, binding: &CloudBinding) -> Result<()> {
        let directory = self
            .account_dir(binding, false)?
            .context("Cloud journal is unavailable")?;
        let _lock = mutation_lock(&directory, binding.app_id)?;
        let Some(mut record) = self.load_record(binding)? else {
            return Ok(());
        };
        record.offline_since = Some(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs());
        self.persist(&directory, &record)
    }
    /// This account's game session on the entry's saves ended now (its own progress).
    pub(crate) fn note_played(&self, binding: &CloudBinding) -> Result<()> {
        let directory = self
            .account_dir(binding, false)?
            .context("Cloud journal is unavailable")?;
        let _lock = mutation_lock(&directory, binding.app_id)?;
        let Some(mut record) = self.load_record(binding)? else {
            return Ok(());
        };
        record.played_unix = Some(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs());
        self.persist(&directory, &record)
    }
    fn note_played_on_download(&self, binding: &CloudBinding) -> Result<()> {
        let directory = self
            .account_dir(binding, false)?
            .context("Cloud journal is unavailable")?;
        let _lock = mutation_lock(&directory, binding.app_id)?;
        let Some(mut record) = self.load_record(binding)? else {
            return Ok(());
        };
        record.played_on_download = true;
        self.persist(&directory, &record)
    }
    /// A background retry needs another account: it stops quietly until a launch.
    pub(crate) fn note_waits_for_launch(&self, binding: &CloudBinding) -> Result<()> {
        let directory = self
            .account_dir(binding, false)?
            .context("Cloud journal is unavailable")?;
        let _lock = mutation_lock(&directory, binding.app_id)?;
        let Some(mut record) = self.load_record(binding)? else {
            return Ok(());
        };
        record.waits_for_launch = true;
        self.persist(&directory, &record)
    }
    /// A background retry failed at Cloud setup: counted, so the retries stop.
    pub(crate) fn note_setup_failure(&self, binding: &CloudBinding) -> Result<()> {
        let directory = self
            .account_dir(binding, false)?
            .context("Cloud journal is unavailable")?;
        let _lock = mutation_lock(&directory, binding.app_id)?;
        let Some(mut record) = self.load_record(binding)? else {
            return Ok(());
        };
        record.setup_failures = record.setup_failures.saturating_add(1);
        record.updated_unix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        self.persist(&directory, &record)
    }
    fn persist(&self, directory: &Path, record: &Record) -> Result<()> {
        let binding = &record.binding;
        let bytes = serde_json::to_vec(record)?;
        ensure!(bytes.len() <= 64 * 1024, "Cloud journal is too large");
        let temporary = directory.join(format!(
            ".{}-{}-{}.tmp",
            binding.app_id,
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        ));
        let result = (|| -> Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&temporary)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(&temporary, directory.join(record_filename(binding)))?;
            File::open(directory)?.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result.context("Could not preserve pending cloud work")
    }

    /// Post-game uploads that failed (not a session still playing or an offline one): the
    /// host turns each into a `cloud_upload` job.
    /// A standalone session whose host stopped before its upload counts once its session
    /// lock is free (a Steam-app session may still be playing outside MyGS). Repeated setup
    /// failures wait an hour, and stop after three until a launch or Retry.
    pub fn failed_uploads(&self) -> Result<Vec<CloudSummary>> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        self.all_records()?
            .into_iter()
            .filter(|record| {
                record.status.state == CloudState::PendingUpload
                    && record.phase != Some(TransferPhase::Download)
                    && (record.status.reason.as_deref() != Some("session_not_uploaded")
                        || (record.binding.backend == CloudBackend::Standalone
                            // An offline session waits until Cloud answered after it.
                            && record.offline_since.is_none_or(|offline| {
                                self.reachable_since(&record.binding)
                                    .is_some_and(|since| since >= offline)
                            })
                            && self.session_idle(&record.binding)))
                    && record.setup_failures < 3
                    && !record.waits_for_launch
                    && (record.setup_failures == 0
                        || now.saturating_sub(record.updated_unix) >= 3600)
            })
            .map(|record| CloudSummary::from_binding(&record.binding, record.status.state))
            .collect()
    }

    /// The entries of `app_id` a launch concerns: for a standalone launch the signed-in
    /// account's (both backends), else every account's.
    fn launch_entries(&self, root: &Path, app_id: u32, standalone: bool) -> Result<Vec<Record>> {
        if !standalone {
            return self.inventory(Some(app_id));
        }
        let Some(account) = saved_account_id(root)? else {
            return Ok(Vec::new());
        };
        let mut records = Vec::new();
        for backend in [CloudBackend::Standalone, CloudBackend::Hybrid] {
            records.extend(self.record_for_app(&account, app_id, backend)?);
        }
        Ok(records)
    }
    /// No preparation or game holds this binding's session lock now.
    /// Cloud answered a comparison for this account: sessions played before it
    /// may be uploaded in the background now.
    fn note_reachable(&self, binding: &CloudBinding) {
        let result = (|| -> Result<()> {
            let directory = self
                .account_dir(binding, true)?
                .context("Cloud journal is unavailable")?;
            let marker = directory.join(".cloud-reachable");
            OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&marker)?
                .set_modified(SystemTime::now())?;
            // Cloud setup worked here: the setup failures counted for this entry are over.
            let _lock = mutation_lock(&directory, binding.app_id)?;
            if let Some(mut record) = self.load_record(binding)?
                && (record.setup_failures > 0 || record.waits_for_launch)
            {
                record.setup_failures = 0;
                record.waits_for_launch = false;
                self.persist(&directory, &record)?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            mygs_library::log::line("steam", &format!("Cloud reachability not noted: {error:#}"));
        }
    }
    /// When Cloud last answered a comparison for this account, if ever.
    fn reachable_since(&self, binding: &CloudBinding) -> Option<u64> {
        let directory = self.account_dir(binding, false).ok().flatten()?;
        let meta = fs::symlink_metadata(directory.join(".cloud-reachable")).ok()?;
        meta.is_file()
            .then(|| meta.modified().ok()?.duration_since(UNIX_EPOCH).ok())
            .flatten()
            .map(|time| time.as_secs())
    }
    fn session_idle(&self, binding: &CloudBinding) -> bool {
        self.account_dir(binding, false)
            .ok()
            .flatten()
            .is_some_and(|directory| {
                private_lock(&directory.join(format!(".{}.session", binding.app_id))).is_ok()
            })
    }

    /// The Steam client may start only when no pre-launch download for this app
    /// is in flight (its bytes would be overwritten or left half-applied).
    pub fn download_in_flight(&self, app_id: u32) -> Result<bool> {
        Ok(self
            .inventory(Some(app_id))?
            .iter()
            .any(|record| record.phase == Some(TransferPhase::Download)))
    }

    pub(crate) fn blocks_official_client(&self, app_id: u32) -> Result<bool> {
        Ok(self
            .inventory(Some(app_id))?
            .iter()
            .any(Record::blocks_official_client))
    }

    /// Keeps a game's Cloud save rules on its entry.
    fn record_rules(&self, binding: &CloudBinding, rules: &[LocalRule]) -> Result<()> {
        let directory = self
            .account_dir(binding, false)?
            .context("Cloud journal is unavailable")?;
        let _lock = mutation_lock(&directory, binding.app_id)?;
        let Some(mut record) = self.load_record(binding)? else {
            return Ok(());
        };
        record.rules = Some(rules.to_vec());
        self.persist(&directory, &record)
    }
    /// The entry's Cloud save rules: one rule taking every file under `root`.
    #[cfg(test)]
    pub(crate) fn set_rules_for_fixture(&self, binding: &CloudBinding, root: &Path) -> Result<()> {
        let directory = self.account_dir(binding, false)?.context("no journal")?;
        let mut record = self.load_record(binding)?.context("no entry")?;
        record.rules = Some(vec![LocalRule {
            name: "0".into(),
            root: root.into(),
            pattern: "*".into(),
            recursive: true,
            storage_root: default_storage(),
            relative: String::new(),
        }]);
        self.persist(&directory, &record)
    }
    #[cfg(test)]
    pub(crate) fn mark_download_for_fixture(&self, binding: &CloudBinding) -> Result<()> {
        self.mark_with_phase(
            binding,
            CloudStatus {
                state: CloudState::Syncing,
                reason: None,
            },
            Some(TransferPhase::Download),
        )
    }

    pub fn mark_pending(&self, binding: &CloudBinding) -> Result<()> {
        self.mark_with_phase(
            binding,
            CloudStatus {
                state: CloudState::PendingUpload,
                reason: Some("session_not_uploaded".into()),
            },
            Some(TransferPhase::Upload),
        )
    }

    /// A progress move points this app's unfinished Proton records that name
    /// the old prefix at the new one. The old bytes stay in the migration backup; nothing
    /// else in a record changes. A native record keeps the core's home: the core reaches
    /// the recorded roots through its reference mounts, so a native move rebinds nothing.
    pub fn rebind_location(&self, app_id: u32, old: &Path, new: &Path) -> Result<usize> {
        ensure!(new.is_absolute(), "Cloud launch mapping is invalid");
        let mut changed = 0;
        for record in self.all_records()? {
            if record.binding.app_id != app_id {
                continue;
            }
            let mut binding = record.binding.clone();
            match binding.platform {
                CloudPlatform::Proton if binding.compat_data_path.as_deref() == Some(old) => {
                    binding.compat_data_path = Some(new.into())
                }
                _ => continue,
            }
            binding.validate()?;
            let directory = self
                .account_dir(&binding, false)?
                .context("Cloud journal is unavailable")?;
            let _lock = mutation_lock(&directory, binding.app_id)?;
            // The old rule roots name the old prefix: the next archive records new ones.
            self.persist(
                &directory,
                &Record {
                    binding,
                    rules: None,
                    ..record
                },
            )?;
            changed += 1;
        }
        Ok(changed)
    }

    pub fn clear(&self, binding: &CloudBinding) -> Result<()> {
        let Some(directory) = self.account_dir(binding, false)? else {
            return Ok(());
        };
        let _lock = mutation_lock(&directory, binding.app_id)?;
        if self.load(binding)?.is_none() {
            return Ok(());
        }
        fs::remove_file(directory.join(record_filename(binding)))?;
        File::open(directory)?.sync_all()?;
        Ok(())
    }
}

fn read_record(path: &Path) -> Result<Record> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.permissions().mode() & 0o077 == 0
            && metadata.len() <= 64 * 1024,
        "Cloud journal must be a private bounded file owned by this user"
    );
    let mut bytes = Vec::new();
    file.take(64 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 64 * 1024, "Cloud journal is invalid");
    serde_json::from_slice(&bytes).context("Cloud journal needs recovery")
}

fn mutation_lock(directory: &Path, app_id: u32) -> Result<JournalLock> {
    private_lock(&directory.join(format!(".{app_id}.lock")))
}
struct JournalLock(File);
impl Drop for JournalLock {
    fn drop(&mut self) {
        // A concurrent process spawn may briefly inherit the open description
        // before exec closes CLOEXEC descriptors. Release our lock explicitly.
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}
fn private_lock(path: &Path) -> Result<JournalLock> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.permissions().mode() & 0o077 == 0,
        "Cloud journal lock is not private"
    );
    ensure!(
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0,
        "Cloud journal is already being updated"
    );
    Ok(JournalLock(file))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    /// A recovery entry that is gone is a typed error: the host's retry job decides by its
    /// code, not its wording.
    #[tokio::test]
    async fn a_missing_recovery_entry_is_a_typed_error() {
        let temp = tempfile::tempdir().unwrap();
        let error =
            recover_pending_by_id(temp.path(), &"a".repeat(64), CloudAction::Retry, &no_copy)
                .await
                .unwrap_err();
        let typed = error
            .downcast_ref::<mygs_store_contract::StoreError>()
            .expect("typed");
        assert_eq!(
            (typed.category, typed.code.as_str()),
            (
                mygs_store_contract::ErrorCategory::Conflict,
                mygs_store_contract::codes::PROGRESS_UNKNOWN
            )
        );
        assert_eq!(
            error.to_string(),
            "Cloud recovery entry not found; refresh pending progress"
        );
    }
    #[tokio::test]
    async fn recovery_reacquires_recorded_native_and_proton_reference_mappings() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        for proton in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
            let key = "a".repeat(64);
            fs::write(root.join("core-session.key"), &key).unwrap();
            fs::set_permissions(
                root.join("core-session.key"),
                fs::Permissions::from_mode(0o600),
            )
            .unwrap();
            let socket = root.join("core-session.sock");
            let listener = tokio::net::UnixListener::bind(&socket).unwrap();
            fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
            let mut saved = binding(root);
            if proton {
                saved.platform = CloudPlatform::Proton;
                saved.compat_data_path = Some(root.join("chosen-prefix"));
            }
            let account = saved.steam_id.clone();
            let home = saved.home.clone();
            let (sent, received) = tokio::sync::oneshot::channel();
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                let header: serde_json::Value =
                    serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                assert_eq!(header["authorization"], key);
                let request: serde_json::Value =
                    serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                sent.send(request["payload"].clone()).unwrap();
                let reply = serde_json::json!({"id":request["id"],"ok":true,"result":{
                    "steam_id":account,"authenticated":true,"reference_fingerprint":"f".repeat(64),
                    "pid":std::process::id(),"environment":{"HOME":home}}});
                write
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
                let release: serde_json::Value =
                    serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                assert_eq!(release["operation"], "release");
                write.write_all(format!("{}\n",serde_json::json!({"id":release["id"],"ok":true,"result":{"released":true}})).as_bytes()).await.unwrap();
                drop(write);
                drop(lines);
                drop(listener);
                fs::remove_file(socket).unwrap();
            });
            let mut runtime = acquire_recovery_runtime(root, &saved).await.unwrap();
            let payload = received.await.unwrap();
            assert!(runtime.stop().await);
            server.await.unwrap();
            assert_eq!(payload["appId"], saved.app_id.to_string());
            assert_eq!(payload["steamId"], saved.steam_id);
            assert_eq!(
                payload["referenceMapping"],
                serde_json::json!({
                    "contentPath":saved.content_path,"compatDataPath":saved.compat_data_path
                }),
                "Cloud Retry must preserve the installed content and selected prefix from its journal"
            );
        }
    }
    type Kept = Vec<(CopyReason, Vec<PathBuf>)>;
    thread_local! {
        static KEPT: std::cell::RefCell<Kept> = const { std::cell::RefCell::new(Vec::new()) };
    }
    /// A copy that records, on this test's thread, what it kept.
    fn record_copy(_: u32, reason: CopyReason, _: &Path, files: &[PathBuf]) -> Result<()> {
        KEPT.with(|kept| kept.borrow_mut().push((reason, files.to_vec())));
        Ok(())
    }
    fn kept_copies() -> Kept {
        KEPT.with(|kept| kept.borrow().clone())
    }
    fn clear_kept() {
        KEPT.with(|kept| kept.borrow_mut().clear());
    }
    /// A copy that keeps nothing and succeeds: for tests that do not look at copies.
    pub(crate) fn keep_nothing(_: u32, _: CopyReason, _: &Path, _: &[PathBuf]) -> Result<()> {
        Ok(())
    }
    fn records(root: &Path) -> RecordStore {
        RecordStore::at(root.join("cloud-records"))
    }
    fn binding(root: &Path) -> CloudBinding {
        CloudBinding {
            backend: CloudBackend::Standalone,
            app_id: 123,
            steam_id: "76561198000000000".into(),
            content_path: root.join("content"),
            home: root.join("home"),
            platform: CloudPlatform::LinuxNative,
            compat_data_path: None,
        }
    }
    async fn core(root: &Path, download: &str, upload: &str) -> super::super::Runtime {
        let script = root.join("fake-core");
        fs::write(&script, format!(r#"#!/usr/bin/python3
import sys,json,pathlib,time
for line in sys.stdin:
    request=json.loads(line); op=request['operation']; payload=request['payload']
    with open({log:?},'a') as log: log.write(op+':'+payload.get('direction',payload.get('choice',''))+'\n')
    result={{'authenticated':True,'attached':'--attach-existing' in sys.argv,'steam_id':pathlib.Path({account:?}).read_text() if pathlib.Path({account:?}).exists() else '76561198000000000','runtime_library_path':'/fixture/lib'}}
    if op=='cloud.status':
        if pathlib.Path({slow:?}).exists(): time.sleep(0.15)
        result={{'state':pathlib.Path({status:?}).read_text() if pathlib.Path({status:?}).exists() else 'up_to_date','reason':None}}
        if result['state']=='unavailable' and payload.get('platform')=='proton': result['reason']='prefix_mapping_unverified'
        if pathlib.Path({status_reason:?}).exists(): result['reason']=pathlib.Path({status_reason:?}).read_text()
    if op=='cloud.resolve':
        result={{'state':pathlib.Path({resolution:?}).read_text() if pathlib.Path({resolution:?}).exists() else 'up_to_date','reason':None}}
        if result['state']=='up_to_date': pathlib.Path({status:?}).unlink(missing_ok=True)
    if op=='cloud.sync': result={{'state':{download:?} if payload['direction']=='download' else {upload:?},'reason':pathlib.Path({sync_reason:?}).read_text() if pathlib.Path({sync_reason:?}).exists() else None}}
    if op=='cloud.sync' and payload['direction']=='upload' and pathlib.Path({listing:?}).exists(): result.update(json.loads(pathlib.Path({listing:?}).read_text()))
    if op=='cloud.sync' and payload['direction']=='upload' and pathlib.Path({blind:?}).exists(): pathlib.Path({compare:?}).write_text('{{"fail":true}}')
    if op=='cloud.sync' and pathlib.Path({moved:?}).exists(): pathlib.Path({compare:?}).write_text(pathlib.Path({moved:?}).read_text())
    if op=='cloud.sync' and payload['direction']=='download' and pathlib.Path({partial:?}).exists():
        part=json.loads(pathlib.Path({partial:?}).read_text()); pathlib.Path(part['path']).write_text(part['text'])
    if op=='cloud.sync' and pathlib.Path({slow_sync:?}).exists(): time.sleep(30)
    if op=='cloud.archive':
        result=json.loads(pathlib.Path({archive:?}).read_text()) if pathlib.Path({archive:?}).exists() else {{'verified':False}}
        path=pathlib.Path(result.get('manifest','/')); listed=json.loads(pathlib.Path({compare:?}).read_text()) if pathlib.Path({compare:?}).exists() else {{}}
        if path.is_file() and not pathlib.Path({no_remote:?}).exists():
            value=json.loads(path.read_text()); value['files']=[f for f in value['files'] if f['Side']!='remote']
            for index,save in enumerate(listed.get('remote',[])):
                blob='9%04d.save'%index; (path.parent/blob).write_text(save['sha1'][:4])
                value['files'].append({{'Side':'remote','Name':save['name'],'Size':4,'Sha1':save['sha1'].upper(),'Deleted':False,'Blob':blob}})
            path.write_text(json.dumps(value))
    if op=='cloud.compare':
        result=json.loads(pathlib.Path({compare:?}).read_text()) if pathlib.Path({compare:?}).exists() else {{'remoteVersion':'1','local':[],'remote':[]}}
        if result.get('fail'): print(json.dumps({{'id':request['id'],'ok':False,'error':'runtime_operation_failed'}}),flush=True); continue
    print(json.dumps({{'id':request['id'],'ok':True,'result':result}}),flush=True)
    if op=='quit': break
"#, no_remote=root.join("archive-without-cloud").to_string_lossy(), log=root.join("calls").to_string_lossy(), slow=root.join("slow-status").to_string_lossy(), slow_sync=root.join("slow-sync").to_string_lossy(), status=root.join("cloud-status").to_string_lossy(), resolution=root.join("cloud-resolution").to_string_lossy(), account=root.join("core-account").to_string_lossy(), compare=root.join("compare.json").to_string_lossy(), blind=root.join("no-listing-after-upload").to_string_lossy(), listing=root.join("upload-reply.json").to_string_lossy(), archive=root.join("archive-reply.json").to_string_lossy(), partial=root.join("partial-download.json").to_string_lossy(), moved=root.join("compare-after-transfer.json").to_string_lossy(), sync_reason=root.join("sync-reason").to_string_lossy(), status_reason=root.join("status-reason").to_string_lossy(), download=download, upload=upload)).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let mut runtime = super::super::Runtime::spawn(&super::super::RuntimeConfig {
            binary: script,
            root: root.join("runtime"),
            home: root.join("home"),
        })
        .await
        .unwrap();
        runtime
            .login("fixture", "fixture-token", "76561198000000000")
            .await
            .unwrap();
        runtime
    }
    #[test]
    fn cloud_scan_bounds_wide_directory_queues_before_visiting_children() {
        let temp = tempfile::tempdir().unwrap();
        for index in 0..4096 {
            fs::create_dir(temp.path().join(index.to_string())).unwrap();
        }
        let first = fs::read_dir(temp.path())
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::set_permissions(&first, fs::Permissions::from_mode(0o000)).unwrap();
        let result = list_local(&[LocalRule {
            name: "saves".into(),
            root: temp.path().into(),
            pattern: "*".into(),
            recursive: true,
            storage_root: "Default".into(),
            relative: String::new(),
        }]);
        fs::set_permissions(first, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            result.unwrap().is_none(),
            "the over-limit root must stop the scan"
        );
    }

    #[test]
    fn cloud_scan_matches_repeated_wildcards_without_exponential_backtracking() {
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let pattern = format!("{}Z", "*a".repeat(20));
            send.send(simple_match(&pattern, &"a".repeat(40))).unwrap();
        });
        assert_eq!(
            receive.recv_timeout(std::time::Duration::from_secs(2)),
            Ok(false)
        );
        assert!(simple_match("**S?ve*.BIN", "save-01.bin"));
        assert!(!simple_match("**S?ve*.BIN", "save-01.txt"));
    }

    #[tokio::test]
    async fn failed_remote_conflict_resolution_keeps_the_download_fence() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = SaveJournal::new(temp.path().join("journal"));
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        fs::write(temp.path().join("cloud-resolution"), "failed").unwrap();
        journal.mark_pending(&binding).unwrap();
        let result = resolve_conflict(
            &mut runtime,
            &journal,
            &binding,
            CloudStatus {
                state: CloudState::Conflict,
                reason: None,
            },
            CloudChoice::Remote,
            ArchiveWrite::Clear,
        )
        .await;
        runtime.stop().await;
        assert!(result.is_err());
        assert!(journal.download_in_flight(binding.app_id).unwrap());
    }

    #[tokio::test]
    async fn interrupted_download_retry_never_uploads_partial_local_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        let mut first = core(temp.path(), "failed", "up_to_date").await;
        assert!(
            CloudSession::prepare(
                &mut first,
                binding.clone(),
                journal(),
                records(temp.path()),
                CloudAction::Sync
            )
            .await
            .is_err()
        );
        first.stop().await;
        fs::write(temp.path().join("cloud-status"), "pending_upload").unwrap();
        let mut retried = core(temp.path(), "up_to_date", "up_to_date").await;
        let _session = CloudSession::prepare(
            &mut retried,
            binding,
            journal(),
            records(temp.path()),
            CloudAction::Retry,
        )
        .await
        .unwrap();
        let calls = fs::read_to_string(temp.path().join("calls")).unwrap();
        assert!(
            !calls.contains("cloud.sync:upload"),
            "A failed download is not pending gameplay progress: {calls}"
        );
        retried.stop().await;
    }
    #[tokio::test]
    async fn explicit_download_retry_can_replace_the_previous_failed_native_state() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        let mut first = core(temp.path(), "failed", "up_to_date").await;
        assert!(
            CloudSession::prepare(
                &mut first,
                binding.clone(),
                journal(),
                records(temp.path()),
                CloudAction::Sync
            )
            .await
            .is_err()
        );
        first.stop().await;
        fs::write(temp.path().join("cloud-status"), "failed").unwrap();
        let mut retried = core(temp.path(), "up_to_date", "up_to_date").await;
        assert!(
            CloudSession::prepare(
                &mut retried,
                binding,
                journal(),
                records(temp.path()),
                CloudAction::Retry
            )
            .await
            .is_ok()
        );
        retried.stop().await;
    }
    #[test]
    fn a_game_marked_without_cloud_is_known_without_cloud() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = SaveJournal::new(temp.path().join("cloud-journal"));
        assert!(!known_without_cloud(temp.path(), binding.app_id));
        journal.mark_pending(&binding).unwrap();
        assert!(!known_without_cloud(temp.path(), binding.app_id));
        journal
            .mark(
                &binding,
                CloudStatus {
                    state: CloudState::Disabled,
                    reason: Some("cloud_unsupported".into()),
                },
            )
            .unwrap();
        assert!(known_without_cloud(temp.path(), binding.app_id));
        assert!(!known_without_cloud(temp.path(), binding.app_id + 1));
    }
    #[tokio::test]
    async fn a_game_that_never_started_leaves_the_journal_as_it_found_it() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        assert!(journal().blocks_official_client(binding.app_id).unwrap());
        session.not_started();
        assert!(journal().load(&binding).unwrap().is_none());
        assert!(!journal().blocks_official_client(binding.app_id).unwrap());
        drop(session);

        let earlier = CloudStatus {
            state: CloudState::Failed,
            reason: Some("sync_timeout".into()),
        };
        journal().mark(&binding, earlier.clone()).unwrap();
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Local,
        )
        .await
        .unwrap();
        session.not_started();
        assert_eq!(journal().load(&binding).unwrap().unwrap(), earlier);
        runtime.stop().await;
    }
    #[tokio::test]
    async fn offline_play_of_a_game_without_cloud_leaves_nothing_pending() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        let unsupported = CloudStatus {
            state: CloudState::Disabled,
            reason: Some("cloud_unsupported".into()),
        };
        journal().mark(&binding, unsupported.clone()).unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Local,
        )
        .await
        .unwrap();
        assert_eq!(journal().load(&binding).unwrap().unwrap(), unsupported);
        runtime.stop().await;
    }
    #[tokio::test]
    async fn genuine_no_support_allows_play_and_stops_an_older_record_counting_as_pending() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        journal().mark_pending(&binding).unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        runtime.confirmed_cloud_disabled = true;
        runtime.confirmed_cloud_unsupported = true;
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        assert_eq!(
            session.finish(&mut runtime).await.unwrap().state,
            CloudState::Disabled
        );
        assert_eq!(
            journal().load(&binding).unwrap().unwrap().state,
            CloudState::Disabled
        );
        assert!(
            !fs::read_to_string(temp.path().join("calls"))
                .unwrap()
                .contains("cloud.sync:")
        );
        runtime.stop().await;
    }
    #[tokio::test]
    async fn preference_disabled_does_not_release_older_pending_recovery() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        journal().mark_pending(&binding).unwrap();
        let mut runtime = core(temp.path(), "disabled", "disabled").await;
        runtime.confirmed_cloud_disabled = true;
        runtime.confirmed_cloud_unsupported = false;
        fs::write(temp.path().join("cloud-status"), "disabled").unwrap();
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        // The play itself has nothing to upload, so its end raises no Cloud question.
        let ended = session.finish(&mut runtime).await.unwrap();
        assert_eq!(ended.state, CloudState::Disabled);
        drop(session);
        assert_eq!(
            journal().load(&binding).unwrap().unwrap().state,
            CloudState::PendingUpload
        );
        assert!(
            !fs::read_to_string(temp.path().join("calls"))
                .unwrap()
                .contains("cloud.sync:")
        );
        runtime.stop().await;
    }
    #[tokio::test]
    async fn a_download_cloud_answers_as_off_confirms_no_sync() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        sides(temp.path(), &[], &[save("slot", 'a')]);
        let mut runtime = core(temp.path(), "disabled", "up_to_date").await;
        CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            SaveJournal::new(temp.path().join("journal")),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        assert!(calls(temp.path()).contains("cloud.sync:download"));
        assert_eq!(
            records(temp.path())
                .get(
                    RECORD_STORE,
                    &binding.steam_id,
                    &record_game_id(binding.app_id)
                )
                .unwrap(),
            None
        );
        runtime.stop().await;
    }
    #[tokio::test]
    async fn verified_proton_binding_reaches_core_and_finishes_upload() {
        let temp = tempfile::tempdir().unwrap();
        let mut binding = binding(temp.path());
        binding.platform = CloudPlatform::Proton;
        binding.compat_data_path = Some(temp.path().join("prefix"));
        let journal = SaveJournal::new(temp.path().join("journal"));
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding,
            journal,
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        session.finish(&mut runtime).await.unwrap();
        let calls = fs::read_to_string(temp.path().join("calls")).unwrap();
        assert!(calls.contains("cloud.sync:download") && calls.contains("cloud.sync:upload"));
        runtime.stop().await;
    }
    #[tokio::test]
    async fn offline_session_plays_locally_without_any_cloud_request() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        runtime.offline = true;
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        session.finish(&mut runtime).await.unwrap();
        assert!(
            !fs::read_to_string(temp.path().join("calls"))
                .unwrap()
                .contains("cloud."),
            "an offline session must not contact Steam Cloud"
        );
        assert_eq!(
            journal().load(&binding).unwrap().unwrap().state,
            CloudState::PendingUpload,
            "offline progress stays pending for the next online launch"
        );
        runtime.stop().await;
    }
    fn save(name: &str, sha: char) -> serde_json::Value {
        serde_json::json!({"name": name, "size": 4, "sha1": sha.to_string().repeat(40)})
    }
    fn sides(root: &Path, local: &[serde_json::Value], remote: &[serde_json::Value]) {
        fs::write(
            root.join("compare.json"),
            serde_json::json!({"remoteVersion":"7","local":local,"remote":remote}).to_string(),
        )
        .unwrap();
    }
    fn timed_sides(
        root: &Path,
        local: &[serde_json::Value],
        remote: &[serde_json::Value],
        local_saved: u64,
        remote_saved: u64,
    ) {
        fs::write(
            root.join("compare.json"),
            serde_json::json!({"remoteVersion":"7","local":local,"remote":remote,
                "localSaved":local_saved,"remoteSaved":remote_saved})
            .to_string(),
        )
        .unwrap();
    }
    /// This host's saves in `<root>/saves`, and a verified core archive of them that the
    /// fake core returns for `cloud.archive`. `archived` differs from `here` to make an
    /// archive that does not hold this host's saves.
    fn archive_fixture(root: &Path, here: &[(&str, &str)], archived: &[(&str, &str)]) -> PathBuf {
        archive_fixture_at(root, &root.join("home/saves"), here, archived)
    }
    fn archive_fixture_at(
        root: &Path,
        saves: &Path,
        here: &[(&str, &str)],
        archived: &[(&str, &str)],
    ) -> PathBuf {
        archive_fixture_for(root, 123, saves, here, archived)
    }
    pub(crate) fn archive_fixture_for(
        root: &Path,
        app: u32,
        saves: &Path,
        here: &[(&str, &str)],
        archived: &[(&str, &str)],
    ) -> PathBuf {
        use sha1::{Digest, Sha1};
        let saves = saves.to_owned();
        let archive = root.join(format!("cloud-conflicts/conflict-{app}-1"));
        fs::create_dir_all(&saves).unwrap();
        fs::create_dir_all(&archive).unwrap();
        for (name, text) in here {
            fs::write(saves.join(name), text).unwrap();
        }
        let files: Vec<_> = archived
            .iter()
            .enumerate()
            .map(|(index, (name, text))| {
                let blob = format!("{index:05}.save");
                fs::write(archive.join(&blob), text).unwrap();
                serde_json::json!({"Side":"local","Name":format!("0/{name}"),"Size":text.len(),
                    "Sha1":format!("{:x}", Sha1::digest(text.as_bytes())),"Deleted":false,"Blob":blob})
            })
            .collect();
        let manifest = archive.join("manifest.json");
        fs::write(
            &manifest,
            serde_json::json!({"format":1,"appId":app,"steamId":"76561198000000000",
                "localRules":[{"Name":"0","Root":saves,"Pattern":"*","Recursive":true}],
                "files":files})
            .to_string(),
        )
        .unwrap();
        fs::set_permissions(&manifest, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(
            root.join("archive-reply.json"),
            serde_json::json!({"manifest":manifest,"verified":true}).to_string(),
        )
        .unwrap();
        saves
    }
    /// An interrupted download of `binding` whose archive (this host's saves `archived`
    /// under `<home>/saves`) the journal at `<root>/cloud-journal` recorded.
    pub(crate) fn interrupted_with_archive(root: &Path, binding: &CloudBinding, archived: &str) {
        let saves = binding.home.join("saves");
        archive_fixture_for(
            binding.home.parent().unwrap(),
            binding.app_id,
            &saves,
            &[("slot.sav", archived)],
            &[("slot.sav", archived)],
        );
        let manifest = binding.home.parent().unwrap().join(format!(
            "cloud-conflicts/conflict-{}-1/manifest.json",
            binding.app_id
        ));
        let (_, sha256) = read_archive(&manifest, binding, None).unwrap();
        SaveJournal::new(root.join("cloud-journal"))
            .mark_download(
                binding,
                ArchiveWrite::Set(&DownloadBackup {
                    manifest,
                    sha256,
                    rules: vec![LocalRule {
                        name: "0".into(),
                        root: saves,
                        pattern: "*".into(),
                        recursive: true,
                        storage_root: default_storage(),
                        relative: String::new(),
                    }],
                    saved: None,
                }),
            )
            .unwrap();
    }
    /// The fake core's download writes this file part way, then the download fails.
    fn partial_download(root: &Path, path: &Path, text: &str) {
        fs::write(
            root.join("partial-download.json"),
            serde_json::json!({"path":path,"text":text}).to_string(),
        )
        .unwrap();
    }
    /// A save copy that records what it was asked to keep.
    fn copies(
        kept: &std::sync::Mutex<Vec<(CopyReason, Vec<PathBuf>)>>,
    ) -> impl Fn(u32, CopyReason, &Path, &[PathBuf]) -> Result<()> + Sync + '_ {
        move |app, reason, _, files| {
            assert_eq!(app, 123);
            kept.lock().unwrap().push((reason, files.to_vec()));
            Ok(())
        }
    }
    fn confirm_record(root: &Path, binding: &CloudBinding, files: &[serde_json::Value]) {
        let files: Vec<mygs_library::cloud_record::CloudFile> =
            serde_json::from_value(serde_json::Value::Array(files.to_vec())).unwrap();
        let sides = Sides {
            remote_version: "6".into(),
            local: files.clone(),
            remote: files,
            ..Default::default()
        };
        records(root)
            .confirm(
                &record_game_id(binding.app_id),
                &SyncRecord::confirmed(
                    "steam",
                    "steam:123",
                    &binding.steam_id,
                    &sides,
                    Direction::Download,
                    None,
                ),
            )
            .unwrap();
    }
    fn calls(root: &Path) -> String {
        fs::read_to_string(root.join("calls")).unwrap()
    }
    fn proton(root: &Path) -> CloudBinding {
        let mut binding = binding(root);
        binding.platform = CloudPlatform::Proton;
        binding.compat_data_path = Some(root.join("prefix"));
        binding
    }
    #[tokio::test]
    async fn offline_proton_progress_uploads_silently_at_the_next_online_launch() {
        let temp = tempfile::tempdir().unwrap();
        let binding = proton(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        confirm_record(temp.path(), &binding, &[save("slot", 'a')]);
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        runtime.offline = true;
        let mut offline = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        offline.finish(&mut runtime).await.unwrap();
        drop(offline);
        assert_eq!(
            calls(temp.path()),
            "login:\n",
            "offline makes no Cloud request"
        );
        assert!(
            records(temp.path())
                .get("steam", &binding.steam_id, &record_game_id(123))
                .unwrap()
                .unwrap()
                .local_newer
        );
        runtime.offline = false;
        // The player saved offline; Cloud still holds the recorded version.
        sides(temp.path(), &[save("slot", 'b')], &[save("slot", 'a')]);
        let mut online = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        assert_eq!(
            calls(temp.path()),
            "login:\ncloud.status:\ncloud.compare:\ncloud.sync:upload\n"
        );
        let record = records(temp.path())
            .get("steam", &binding.steam_id, &record_game_id(123))
            .unwrap()
            .unwrap();
        assert!(!record.local_newer);
        assert_eq!(record.direction, Direction::Upload);
        assert_eq!(record.files[0].sha1, "b".repeat(40));
        online.finish(&mut runtime).await.unwrap();
        runtime.stop().await;
    }
    #[tokio::test]
    async fn offline_progress_is_uploaded_when_cloud_moved_meanwhile_without_save_times() {
        let temp = tempfile::tempdir().unwrap();
        let binding = proton(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        confirm_record(temp.path(), &binding, &[save("slot", 'a')]);
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let mut offline = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Local,
        )
        .await
        .unwrap();
        offline.finish(&mut runtime).await.unwrap();
        drop(offline);
        sides(temp.path(), &[save("slot", 'b')], &[save("slot", 'c')]);
        archive_fixture(temp.path(), &[("slot", "b")], &[("slot", "b")]);
        // Both sides changed and no time is known: this host's saves win, after Cloud's
        // copy is archived and kept.
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        assert!(
            calls(temp.path())
                .ends_with("cloud.status:\ncloud.compare:\ncloud.archive:\ncloud.sync:upload\n")
        );
        session.finish(&mut runtime).await.unwrap();
        assert!(journal().load(&binding).unwrap().is_none());
        runtime.stop().await;
    }
    #[tokio::test]
    async fn a_leftover_pending_upload_uploads_then_plays_without_asking() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        confirm_record(temp.path(), &binding, &[save("slot", 'a')]);
        journal()
            .mark(
                &binding,
                CloudStatus {
                    state: CloudState::PendingUpload,
                    reason: Some("sync_failed".into()),
                },
            )
            .unwrap();
        sides(temp.path(), &[save("slot", 'b')], &[save("slot", 'a')]);
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        assert_eq!(
            calls(temp.path()),
            "login:\ncloud.status:\ncloud.compare:\ncloud.sync:upload\n"
        );
        session.finish(&mut runtime).await.unwrap();
        assert!(journal().load(&binding).unwrap().is_none());
        runtime.stop().await;
    }
    #[tokio::test]
    async fn identical_sides_never_ask_and_cloud_newer_downloads_silently() {
        for (record, remote, direction) in [
            (None, 'a', Direction::InSync),
            (Some('a'), 'b', Direction::Download),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let binding = binding(temp.path());
            if let Some(recorded) = record {
                confirm_record(temp.path(), &binding, &[save("slot", recorded)]);
            }
            // A Steam client session left the same bytes on both sides, or Cloud moved alone.
            sides(temp.path(), &[save("slot", 'a')], &[save("slot", remote)]);
            archive_fixture(temp.path(), &[("slot", "a")], &[("slot", "a")]);
            if direction == Direction::InSync {
                equal_saves(temp.path(), &binding, "mine");
            }
            let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
            let mut session = CloudSession::prepare(
                &mut runtime,
                binding.clone(),
                SaveJournal::new(temp.path().join("journal")),
                records(temp.path()),
                CloudAction::Sync,
            )
            .await
            .unwrap();
            // A download over this host's saves archives first; equal sides have nothing to
            // download and only get Steam's own launch sync.
            let archived = if direction == Direction::InSync {
                ""
            } else {
                "cloud.archive:\n"
            };
            assert_eq!(
                calls(temp.path()),
                format!("login:\ncloud.status:\ncloud.compare:\n{archived}cloud.sync:download\n")
            );
            let written = records(temp.path())
                .get("steam", &binding.steam_id, &record_game_id(123))
                .unwrap()
                .unwrap();
            assert_eq!(written.direction, direction);
            if direction == Direction::Download {
                assert_eq!(written.files[0].sha1, remote.to_string().repeat(40));
            }
            session.finish(&mut runtime).await.unwrap();
            runtime.stop().await;
        }
    }
    /// The save `slot` with `text` here and in Cloud, and the rules of the game's last baseline.
    fn equal_saves(root: &Path, binding: &CloudBinding, text: &str) -> PathBuf {
        use sha1::{Digest, Sha1};
        let saves = binding.home.join("saves");
        fs::create_dir_all(&saves).unwrap();
        fs::write(saves.join("slot"), text).unwrap();
        let both = [serde_json::json!({"name":"slot","size":text.len(),
            "sha1":format!("{:x}", Sha1::digest(text.as_bytes()))})];
        sides(root, &both, &both);
        save_startup_rules(
            root,
            binding,
            "plan",
            None,
            serde_json::json!({"0": saves}),
            serde_json::json!([{"Name":"0","Root":saves,"Pattern":"*","Recursive":true}]),
        )
        .unwrap();
        saves
    }
    #[tokio::test]
    async fn a_failed_launch_sync_over_equal_saves_plays_them_unless_it_changed_one() {
        #[derive(Clone, Copy, PartialEq, Debug)]
        enum Case {
            Failed,
            HostStopped,
            ChangedASave,
            RulesUnknown,
        }
        for case in [
            Case::Failed,
            Case::HostStopped,
            Case::ChangedASave,
            Case::RulesUnknown,
        ] {
            let temp = tempfile::tempdir().unwrap();
            let binding = binding(temp.path());
            let saves = equal_saves(temp.path(), &binding, "mine");
            fs::write(temp.path().join("sync-reason"), "sync_timeout").unwrap();
            match case {
                Case::Failed => {}
                Case::HostStopped => fs::write(temp.path().join("slow-sync"), "").unwrap(),
                Case::ChangedASave => partial_download(temp.path(), &saves.join("slot"), "ha"),
                Case::RulesUnknown => {
                    fs::remove_dir_all(temp.path().join("cloud-startup")).unwrap();
                    archive_fixture(temp.path(), &[("slot", "mine")], &[("slot", "mine")]);
                    partial_download(temp.path(), &saves.join("slot"), "ha");
                }
            }
            let journal = || SaveJournal::new(temp.path().join("cloud-journal"));
            let mut runtime = core(temp.path(), "failed", "up_to_date").await;
            let launch = CloudSession::prepare(
                &mut runtime,
                binding.clone(),
                journal(),
                records(temp.path()),
                CloudAction::Sync,
            );
            if case == Case::HostStopped {
                let sync_began = async {
                    while !calls(temp.path()).contains("cloud.sync:download") {
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    }
                };
                tokio::select! {
                    _ = launch => panic!("the sync answered"),
                    _ = sync_began => {}
                }
            } else {
                let error = launch.await.err().expect("the failed sync is reported");
                assert_eq!(action_reason(&error).as_deref(), Some("sync_timeout"));
            }
            assert_eq!(
                calls(temp.path()).contains("cloud.archive"),
                case == Case::RulesUnknown,
                "{case:?}"
            );
            assert!(runtime.stop_or_kill().await);
            // The host's fallback: the interrupted sync is settled, then the game plays
            // without Cloud. Nothing here needs Steam.
            let settled = restore_interrupted(temp.path(), 123, &keep_nothing).unwrap();
            assert_eq!(settled, case != Case::ChangedASave, "{case:?}");
            let mut offline = core(temp.path(), "failed", "failed").await;
            offline.offline = true;
            let local = CloudSession::prepare(
                &mut offline,
                binding.clone(),
                journal(),
                records(temp.path()),
                CloudAction::Sync,
            )
            .await;
            offline.stop().await;
            if case == Case::ChangedASave {
                assert_eq!(
                    action_reason(&local.err().unwrap()).as_deref(),
                    Some("download_interrupted")
                );
                continue;
            }
            assert_eq!(
                local.unwrap().status.state,
                CloudState::PendingUpload,
                "{case:?}"
            );
            assert_eq!(fs::read_to_string(saves.join("slot")).unwrap(), "mine");
        }
    }
    #[tokio::test]
    async fn equal_saves_that_can_be_neither_noted_nor_copied_play_without_a_transfer() {
        // The rules are unknown, or of another plan; the core cannot archive either.
        for other_plan in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let binding = binding(temp.path());
            equal_saves(temp.path(), &binding, "mine");
            let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
            if other_plan {
                runtime.reference_fingerprint = Some("another".into());
            } else {
                fs::remove_dir_all(temp.path().join("cloud-startup")).unwrap();
            }
            let session = CloudSession::prepare(
                &mut runtime,
                binding,
                SaveJournal::new(temp.path().join("cloud-journal")),
                records(temp.path()),
                CloudAction::Sync,
            )
            .await
            .unwrap();
            assert_eq!(session.status.state, CloudState::PendingUpload);
            assert!(calls(temp.path()).ends_with("cloud.compare:\ncloud.archive:\n"));
            drop(session);
            runtime.reference_fingerprint = None;
            runtime.stop().await;
        }
    }
    #[test]
    fn what_equal_saves_held_proves_nothing_after_a_retry_at_another_save_location() {
        let temp = tempfile::tempdir().unwrap();
        let old = proton(temp.path());
        let journal = SaveJournal::new(temp.path().join("cloud-journal"));
        let saves = temp.path().join("old-saves");
        fs::create_dir_all(&saves).unwrap();
        fs::write(saves.join("slot"), "mine").unwrap();
        let rules: Vec<LocalRule> = serde_json::from_value(
            serde_json::json!([{"Name":"0","Root":saves,"Pattern":"*","Recursive":true}]),
        )
        .unwrap();
        let noted = Untouched {
            sha256: listing_sha256(list_local(&rules).unwrap().unwrap()).unwrap(),
            rules,
        };
        journal
            .mark_download(&old, ArchiveWrite::Untouched(&noted))
            .unwrap();
        assert!(
            journal
                .load_record(&old)
                .unwrap()
                .unwrap()
                .still_untouched()
        );
        // The game's saves are elsewhere now, and the interrupted download is tried again there.
        let mut moved = old.clone();
        moved.compat_data_path = Some(temp.path().join("another-prefix"));
        journal.mark_download(&moved, ArchiveWrite::Keep).unwrap();
        assert!(!restore_interrupted(temp.path(), 123, &keep_nothing).unwrap());
        assert!(journal.download_in_flight(123).unwrap());
    }
    /// Another account's record of slot `a`, its sync an hour ago, edited by `change`.
    fn other_account_record(
        root: &Path,
        binding: &CloudBinding,
        change: impl Fn(&mut SyncRecord),
    ) -> CloudBinding {
        let mut other = binding.clone();
        other.steam_id = "76561198000005678".into();
        confirm_record(root, &other, &[save("slot", 'a')]);
        let store = records(root);
        let game = record_game_id(binding.app_id);
        let mut record = store
            .get(RECORD_STORE, &other.steam_id, &game)
            .unwrap()
            .unwrap();
        record.confirmed -= 3_600;
        change(&mut record);
        store.confirm(&game, &record).unwrap();
        other
    }
    #[test]
    fn this_accounts_own_progress_over_another_accounts_record_goes_by_time() {
        let sides = Sides {
            remote_version: "7".into(),
            local: serde_json::from_value(serde_json::json!([save("slot", 'b')])).unwrap(),
            remote: serde_json::from_value(serde_json::json!([save("slot", 'c')])).unwrap(),
            // Saves changed long after the other account's sync: no proof on their own.
            local_saved: Some(u64::MAX / 2),
            remote_saved: Some(u64::MAX / 2),
            ..Default::default()
        };
        let decided = |root: &Path, binding: &CloudBinding| {
            let journal = SaveJournal::new(root.join("cloud-journal"));
            let (decision, _) = decision(&records(root), binding, &sides, false, &journal).unwrap();
            (
                matches!(decision, Decision::OtherAccount(_)),
                choice_for(&decision, &sides),
            )
        };
        let journal = |root: &Path| SaveJournal::new(root.join("cloud-journal"));
        // No pending upload of this account: the other account's saves, Cloud wins.
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        other_account_record(temp.path(), &binding, |_| {});
        assert_eq!(decided(temp.path(), &binding), (true, CloudChoice::Remote));
        // A pending entry alone is no play of this account.
        journal(temp.path()).mark_pending(&binding).unwrap();
        assert_eq!(decided(temp.path(), &binding), (true, CloudChoice::Remote));
        // This account's session ended after the other account's sync: a tie keeps local.
        journal(temp.path()).note_played(&binding).unwrap();
        assert_eq!(decided(temp.path(), &binding), (false, CloudChoice::Local));
        // A status MyGS wrote itself on a failed launch is no progress.
        let temp = tempfile::tempdir().unwrap();
        let binding = self::binding(temp.path());
        other_account_record(temp.path(), &binding, |_| {});
        journal(temp.path())
            .mark(
                &binding,
                CloudStatus {
                    state: CloudState::Failed,
                    reason: Some("sync_interrupted".into()),
                },
            )
            .unwrap();
        assert_eq!(decided(temp.path(), &binding), (true, CloudChoice::Remote));
        // The other account played after its sync (an upload that failed, offline play,
        // or its own pending entry): those saves are its own, not this account's.
        for case in 0..3 {
            let temp = tempfile::tempdir().unwrap();
            let binding = self::binding(temp.path());
            journal(temp.path()).mark_pending(&binding).unwrap();
            journal(temp.path()).note_played(&binding).unwrap();
            let other = other_account_record(temp.path(), &binding, |record| match case {
                0 => {
                    record.exit = Some(mygs_library::cloud_record::Exit {
                        ended: record.confirmed + 7_200,
                        files: vec![],
                        uploaded: false,
                    })
                }
                1 => record.local_newer = true,
                _ => {}
            });
            if case == 2 {
                journal(temp.path()).mark_pending(&other).unwrap();
            }
            assert_eq!(
                decided(temp.path(), &binding),
                (true, CloudChoice::Remote),
                "{case}"
            );
        }
    }
    #[test]
    fn marks_mygs_writes_itself_are_never_this_accounts_own_progress() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        other_account_record(temp.path(), &binding, |_| {});
        let journal = SaveJournal::new(temp.path().join("cloud-journal"));
        let sides = Sides {
            remote_version: "7".into(),
            local: serde_json::from_value(serde_json::json!([save("slot", 'b')])).unwrap(),
            remote: serde_json::from_value(serde_json::json!([save("slot", 'c')])).unwrap(),
            ..Default::default()
        };
        let other_account = || {
            matches!(
                decision(&records(temp.path()), &binding, &sides, false, &journal)
                    .unwrap()
                    .0,
                Decision::OtherAccount(_)
            )
        };
        // This account played, but before the other account's sync.
        journal.mark_pending(&binding).unwrap();
        journal.note_played(&binding).unwrap();
        let mut record = journal.load_record(&binding).unwrap().unwrap();
        record.played_unix = Some(record.updated_unix - 7_200);
        let directory = journal.account_dir(&binding, false).unwrap().unwrap();
        journal.persist(&directory, &record).unwrap();
        assert!(other_account());
        // A restore, a refused download, a changed conflict and a setup failure refresh the
        // entry, never its play.
        for reason in ["download_interrupted", "conflict_changed"] {
            journal
                .mark_with_phase(
                    &binding,
                    CloudStatus {
                        state: CloudState::PendingUpload,
                        reason: Some(reason.into()),
                    },
                    Some(TransferPhase::Upload),
                )
                .unwrap();
            assert!(other_account(), "{reason}");
        }
        journal.note_setup_failure(&binding).unwrap();
        assert!(other_account());
        // A session of this account that ends now is its own progress.
        journal.note_played(&binding).unwrap();
        assert!(!other_account());
    }
    #[test]
    fn a_retry_whose_core_may_still_run_waits_for_a_launch_and_never_retries() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = SaveJournal::new(temp.path().join("cloud-journal"));
        let waits = || {
            journal
                .load_record(&binding)
                .unwrap()
                .unwrap()
                .waits_for_launch
        };
        let summary = || CloudSummary::from_binding(&binding, CloudState::PendingUpload);
        // A launch took the host and the core was ended: a later retry runs by itself.
        journal.mark_pending(&binding).unwrap();
        let taken = crate::contract::launch_took_host();
        let error = settled(&journal, &binding, Err(taken.into()), true).unwrap_err();
        assert!(!error.is::<CoreStillRunning>());
        assert!(!waits());
        // A stopped retry whose core would not end, even by its pid: the entry waits for a
        // launch, whatever the last stop reports.
        let error = settled(
            &journal,
            &binding,
            Err(anyhow::Error::new(CoreStillRunning)),
            false,
        )
        .unwrap_err();
        assert!(error.is::<CoreStillRunning>());
        assert!(waits());
        // A finished retry whose core does not stop is the same.
        journal.clear(&binding).unwrap();
        journal.mark_pending(&binding).unwrap();
        let error = settled(&journal, &binding, summary(), false).unwrap_err();
        assert!(error.is::<CoreStillRunning>());
        assert!(waits());
        // A stopped core lets the result stand.
        assert!(settled(&journal, &binding, summary(), true).is_ok());
    }
    #[tokio::test]
    async fn use_this_host_at_a_launch_restores_an_interrupted_download_exactly() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        interrupted_with_archive(temp.path(), &binding, "mine");
        sides(
            temp.path(),
            &[save("slot.sav", 'x')],
            &[save("slot.sav", 'c')],
        );
        let journal = || SaveJournal::new(temp.path().join("cloud-journal"));
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let error = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::UseLocal,
        )
        .await
        .err()
        .unwrap();
        runtime.stop().await;
        // Nothing downloaded again: the host restores the saves from before it exactly.
        assert!(!calls(temp.path()).contains("cloud.sync:download"));
        assert!(format!("{error:#}").contains("download_interrupted"));
        assert!(journal().download_in_flight(123).unwrap());
    }
    #[test]
    fn this_accounts_own_progress_uploads_to_its_own_empty_cloud() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        other_account_record(temp.path(), &binding, |_| {});
        let journal = SaveJournal::new(temp.path().join("cloud-journal"));
        let sides = Sides {
            remote_version: "7".into(),
            local: serde_json::from_value(serde_json::json!([save("slot", 'b')])).unwrap(),
            ..Default::default()
        };
        // Not yet this account's progress: nothing moves over its empty Cloud.
        let (decided, _) =
            decision(&records(temp.path()), &binding, &sides, false, &journal).unwrap();
        assert_eq!(plan(&decided, &sides, false, false, None), Plan::Stay);
        // Its own pending upload: the other account's record is no sync of this Cloud.
        journal.mark_pending(&binding).unwrap();
        journal.note_played(&binding).unwrap();
        let (decided, _) =
            decision(&records(temp.path()), &binding, &sides, false, &journal).unwrap();
        assert_eq!(decided, Decision::Upload);
        assert_eq!(
            plan(&decided, &sides, false, false, None),
            Plan::Take {
                choice: CloudChoice::Local,
                pin: None
            }
        );
    }
    #[tokio::test]
    async fn a_redownload_keeps_what_was_played_on_the_interrupted_download_pinned_first() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        interrupted_with_archive(temp.path(), &binding, "before");
        // Progress played on the download (a core that would not stop), and a new file.
        let saves = temp.path().join("home/saves");
        fs::write(saves.join("slot.sav"), "played").unwrap();
        fs::write(saves.join("new.sav"), "played").unwrap();
        let record = SaveJournal::new(temp.path().join("cloud-journal"))
            .load_record(&binding)
            .unwrap()
            .unwrap();
        let sides = Sides {
            remote_version: "7".into(),
            local: serde_json::from_value(serde_json::json!([save("slot.sav", 'a')])).unwrap(),
            remote: serde_json::from_value(serde_json::json!([save("slot.sav", 'b')])).unwrap(),
            ..Default::default()
        };
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        clear_kept();
        let gated = gate(
            &mut runtime,
            &binding,
            &sides,
            &Decision::Download,
            false,
            Some(&record),
            None,
            &record_copy,
        )
        .await
        .unwrap();
        assert!(matches!(gated, Gate::Take(CloudChoice::Remote, None)));
        let mut kept = kept_copies();
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].0, CopyReason::Pinned);
        kept[0].1.sort();
        assert_eq!(
            kept[0].1,
            [PathBuf::from("new.sav"), PathBuf::from("slot.sav")]
        );
        // The saves from before the download, from its archive, are pinned too.
        assert_eq!(kept[1].0, CopyReason::Pinned);
        assert_eq!(kept[1].1.len(), 2);
        assert_eq!(kept[1].1[0], PathBuf::from("manifest.json"));
        // No new core archive: the one from before the download stays the restore's.
        assert!(!calls(temp.path()).contains("cloud.archive"));
        // Without that copy nothing downloads: the exact restore comes instead.
        let gated = gate(
            &mut runtime,
            &binding,
            &sides,
            &Decision::Download,
            false,
            Some(&record),
            None,
            &no_copy,
        )
        .await
        .unwrap();
        assert!(matches!(gated, Gate::Restore));
        runtime.stop().await;
    }
    #[tokio::test]
    async fn a_recorded_archive_is_kept_from_pruning_and_a_redownload_pins_all_it_replaces() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        interrupted_with_archive(temp.path(), &binding, "before");
        // The core's prune keeps what the journal names.
        let folder = temp.path().join("cloud-conflicts");
        let kept_names: Vec<String> =
            serde_json::from_slice(&fs::read(folder.join("keep-123.json")).unwrap()).unwrap();
        assert_eq!(kept_names, ["conflict-123-1"]);
        // A file equal to the archive is still pinned: the archive alone is no 90-day copy,
        // so a redownload goes ahead even once it is gone.
        fs::remove_dir_all(folder.join("conflict-123-1")).unwrap();
        let record = SaveJournal::new(temp.path().join("cloud-journal"))
            .load_record(&binding)
            .unwrap()
            .unwrap();
        let sides = Sides {
            remote_version: "7".into(),
            local: serde_json::from_value(serde_json::json!([save("slot.sav", 'a')])).unwrap(),
            remote: serde_json::from_value(serde_json::json!([save("slot.sav", 'b')])).unwrap(),
            ..Default::default()
        };
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        clear_kept();
        let gated = gate(
            &mut runtime,
            &binding,
            &sides,
            &Decision::Download,
            false,
            Some(&record),
            None,
            &record_copy,
        )
        .await
        .unwrap();
        assert!(matches!(gated, Gate::Take(CloudChoice::Remote, None)));
        let kept = kept_copies();
        assert_eq!(kept.len(), 1);
        assert_eq!(
            kept[0],
            (CopyReason::Pinned, vec![PathBuf::from("slot.sav")])
        );
        runtime.stop().await;
    }
    #[test]
    fn a_restore_holds_the_entrys_authority_until_it_ends() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        interrupted_with_archive(temp.path(), &binding, "before");
        let saves = temp.path().join("home/saves");
        fs::write(saves.join("slot.sav"), "half").unwrap();
        let journal = SaveJournal::new(temp.path().join("cloud-journal"));
        // A launch or retry holds the entry: the restore does not start under it.
        let held = journal.authority(&binding).unwrap();
        assert!(restore_interrupted(temp.path(), 123, &keep_nothing).is_err());
        assert_eq!(fs::read_to_string(saves.join("slot.sav")).unwrap(), "half");
        drop(held);
        assert!(restore_interrupted(temp.path(), 123, &keep_nothing).unwrap());
        assert_eq!(
            fs::read_to_string(saves.join("slot.sav")).unwrap(),
            "before"
        );
    }
    #[tokio::test]
    async fn a_stopped_retry_ends_its_core_before_it_returns() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("slow-status"), "").unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let binding = binding(temp.path());
        let result = stopped_when(
            &mut runtime,
            tokio::time::sleep(std::time::Duration::from_millis(20)),
            async |runtime| runtime.cloud_status(&binding).await,
        )
        .await;
        let error = result.err().unwrap();
        assert_eq!(
            crate::contract::store_error(&error).category,
            mygs_store_contract::ErrorCategory::Temporary
        );
        // The core is gone before the retry gives up its locks.
        assert!(runtime.id().is_none());
    }
    #[tokio::test]
    async fn another_accounts_newer_cloud_save_wins_after_a_backup() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let mut other = binding.clone();
        other.steam_id = "76561198000005678".into();
        confirm_record(temp.path(), &other, &[save("slot", 'a')]);
        timed_sides(
            temp.path(),
            &[save("slot", 'a')],
            &[save("slot", 'b')],
            1_000,
            5_000,
        );
        archive_fixture(temp.path(), &[("slot", "mine")], &[("slot", "mine")]);
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding,
            SaveJournal::new(temp.path().join("journal")),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        assert!(
            calls(temp.path()).ends_with("cloud.compare:\ncloud.archive:\ncloud.sync:download\n")
        );
        session.finish(&mut runtime).await.unwrap();
        runtime.stop().await;
    }
    #[tokio::test]
    async fn an_unavailable_comparison_never_transfers() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("compare.json"), r#"{"fail":true}"#).unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let error = CloudSession::prepare(
            &mut runtime,
            binding(temp.path()),
            SaveJournal::new(temp.path().join("journal")),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .err()
        .unwrap();
        assert!(error.to_string().contains("cloud_compare_unavailable"));
        assert!(!calls(temp.path()).contains("cloud.sync:"));
        runtime.stop().await;
    }
    #[tokio::test]
    async fn unsupported_proton_offline_play_stays_pending_and_never_syncs() {
        let temp = tempfile::tempdir().unwrap();
        let binding = proton(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        let mut runtime = core(temp.path(), "unavailable", "unavailable").await;
        fs::write(temp.path().join("cloud-status"), "unavailable").unwrap();
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Local,
        )
        .await
        .unwrap();
        session.finish(&mut runtime).await.unwrap();
        drop(session);
        // Offline play uploads later through a job, once Cloud answered again.
        assert!(journal().failed_uploads().unwrap().is_empty());
        journal().note_reachable(&binding);
        assert_eq!(journal().failed_uploads().unwrap().len(), 1);
        let issue = CloudSession::prepare(
            &mut runtime,
            binding,
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .err()
        .unwrap();
        assert!(issue.to_string().contains("prefix_mapping_unverified"));
        assert!(!calls(temp.path()).contains("cloud.sync:"));
        runtime.stop().await;
    }
    #[test]
    fn registered_startup_requires_a_verified_archive_but_not_equal_versions() {
        let equal = serde_json::json!({"verified":true,"manifest":"/private/archive/manifest.json",
            "remoteVersion":"7","filesEquivalent":true,"localEmpty":false});
        require_startup_baseline(&equal).unwrap();
        // Differing sides are decided after sign-in from the Cloud record.
        let mut different = equal.clone();
        different["filesEquivalent"] = serde_json::json!(false);
        require_startup_baseline(&different).unwrap();
        let mut stale = equal.clone();
        stale["verified"] = serde_json::json!(false);
        assert!(require_startup_baseline(&stale).is_err());
        let mut relative = equal;
        relative["manifest"] = serde_json::json!("archive/manifest.json");
        assert!(require_startup_baseline(&relative).is_err());
    }
    #[test]
    fn the_conflict_question_names_the_answers_that_keep_the_other_side() {
        let facts = ConflictFacts {
            local_saved: Some(1),
            remote_saved: Some(2),
            local_bytes: 3,
            remote_bytes: 4,
            remote_device: None,
            account_label: None,
        };
        let asked = conflict_choice(&facts, false).to_string();
        let asked = asked.strip_prefix("cloud-action-required:").unwrap();
        let asked: serde_json::Value = serde_json::from_str(asked).unwrap();
        assert_eq!(
            asked["backup"],
            serde_json::json!(["cloud-use-remote", "cloud-use-local"])
        );
    }
    #[test]
    fn explicit_conflict_actions_and_public_choices_are_bounded() {
        assert_eq!(
            CloudAction::from_launch_action(Some("cloud-use-local")).unwrap(),
            CloudAction::UseLocal
        );
        assert_eq!(
            CloudAction::from_launch_action(Some("cloud-use-remote")).unwrap(),
            CloudAction::UseRemote
        );
        assert!(CloudAction::from_launch_action(Some("cloud-force")).is_err());
        let error = action_required(&CloudStatus {
            state: CloudState::Conflict,
            reason: Some("versions_diverged".into()),
        });
        let value: serde_json::Value = serde_json::from_str(
            error
                .to_string()
                .strip_prefix("cloud-action-required:")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            value["actions"],
            serde_json::json!(["cloud-use-local", "cloud-use-remote", "cloud-local"])
        );
    }
    #[tokio::test]
    async fn explicit_choices_call_native_preserving_resolver_without_extra_transfers() {
        for (action, choice) in [
            (CloudAction::UseLocal, "local"),
            (CloudAction::UseRemote, "remote"),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
            fs::write(temp.path().join("cloud-status"), "conflict").unwrap();
            let binding = binding(temp.path());
            let journal = || SaveJournal::new(temp.path().join("journal"));
            journal().mark_pending(&binding).unwrap();
            sides(temp.path(), &[save("slot", 'b')], &[save("slot", 'c')]);
            archive_fixture(temp.path(), &[("slot", "b")], &[("slot", "b")]);
            let mut session = CloudSession::prepare(
                &mut runtime,
                binding.clone(),
                journal(),
                records(temp.path()),
                action,
            )
            .await
            .unwrap();
            // The losing side, either one, is archived and kept first.
            let archived = "cloud.archive:\n";
            assert_eq!(
                fs::read_to_string(temp.path().join("calls")).unwrap(),
                format!(
                    "login:\ncloud.status:\ncloud.compare:\n{archived}cloud.resolve:{choice}\n"
                )
            );
            assert_eq!(
                journal().load(&binding).unwrap().unwrap().state,
                CloudState::PendingUpload
            );
            session.finish(&mut runtime).await.unwrap();
            assert!(journal().load(&binding).unwrap().is_none());
            runtime.stop().await;
        }
    }
    #[tokio::test]
    async fn an_archive_without_clouds_saves_is_no_backup_of_them() {
        let temp = tempfile::tempdir().unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        fs::write(temp.path().join("cloud-status"), "conflict").unwrap();
        fs::write(temp.path().join("archive-without-cloud"), "").unwrap();
        sides(temp.path(), &[save("slot", 'b')], &[save("slot", 'c')]);
        archive_fixture(temp.path(), &[("slot", "b")], &[("slot", "b")]);
        let answered = CloudSession::prepare(
            &mut runtime,
            binding(temp.path()),
            SaveJournal::new(temp.path().join("journal")),
            records(temp.path()),
            CloudAction::UseLocal,
        )
        .await;
        assert!(answered.is_err());
        assert!(!calls(temp.path()).contains("cloud.resolve"));
        runtime.stop().await;
    }
    /// Both answers, before play and after it.
    #[tokio::test]
    async fn an_explicit_choice_moves_nothing_when_the_backup_fails() {
        for native in [false, true] {
            for action in [CloudAction::UseLocal, CloudAction::UseRemote] {
                let temp = tempfile::tempdir().unwrap();
                let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
                if native {
                    fs::write(temp.path().join("cloud-status"), "conflict").unwrap();
                }
                sides(temp.path(), &[save("slot", 'b')], &[save("slot", 'c')]);
                let saves = archive_fixture(temp.path(), &[("slot", "b")], &[("slot", "b")]);
                let mut session = CloudSession::prepare_with(
                    &mut runtime,
                    binding(temp.path()),
                    SaveJournal::new(temp.path().join("journal")),
                    records(temp.path()),
                    action,
                    &no_copy,
                )
                .await;
                if let Ok(session) = &mut session {
                    let _ = session.finish(&mut runtime).await;
                }
                runtime.stop().await;
                let calls = calls(temp.path());
                println!("{native} {action:?} plays={}: {calls:?}", session.is_ok());
                let asked = session.err().expect("the game starts without a backup");
                assert_eq!(
                    action_reason(&asked).as_deref(),
                    Some("conflict_preservation_failed")
                );
                assert!(!calls.contains("cloud.resolve"), "{native} {action:?}");
                assert!(
                    !calls.contains("cloud.sync"),
                    "{native} {action:?}: {calls}"
                );
                assert_eq!(fs::read(saves.join("slot")).unwrap(), b"b");
            }
        }
    }
    #[tokio::test]
    async fn unavailable_preservation_never_launches_or_falls_back_to_sync() {
        let temp = tempfile::tempdir().unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        fs::write(temp.path().join("cloud-status"), "conflict").unwrap();
        fs::write(temp.path().join("cloud-resolution"), "unavailable").unwrap();
        sides(temp.path(), &[save("slot", 'b')], &[save("slot", 'c')]);
        archive_fixture(temp.path(), &[("slot", "b")], &[("slot", "b")]);
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        let issue = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::UseRemote,
        )
        .await
        .err()
        .unwrap();
        assert!(issue.to_string().contains("unavailable"));
        assert_eq!(
            journal().load(&binding).unwrap().unwrap().state,
            CloudState::Unavailable
        );
        let before = fs::read_to_string(temp.path().join("calls")).unwrap();
        assert_eq!(
            before,
            "login:\ncloud.status:\ncloud.compare:\ncloud.archive:\ncloud.resolve:remote\n"
        );
        let again = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .err()
        .unwrap();
        // The interrupted Cloud resolution is finished toward Cloud, still only through the
        // preserving resolver.
        assert!(again.to_string().contains("unavailable"));
        assert_eq!(
            calls(temp.path()),
            format!("{before}cloud.status:\ncloud.compare:\ncloud.resolve:remote\n"),
            "an unavailable resolution never falls back to a plain transfer"
        );
        runtime.stop().await;
    }
    #[tokio::test]
    async fn a_stale_conflict_choice_syncs_as_usual() {
        let temp = tempfile::tempdir().unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let binding = binding(temp.path());
        let journal = SaveJournal::new(temp.path().join("journal"));
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding,
            journal,
            records(temp.path()),
            CloudAction::UseLocal,
        )
        .await
        .unwrap();
        assert_eq!(
            calls(temp.path()),
            "login:\ncloud.status:\ncloud.compare:\ncloud.sync:download\n"
        );
        session.finish(&mut runtime).await.unwrap();
        runtime.stop().await;
    }
    #[tokio::test]
    async fn explicit_pending_conflict_recovery_clears_only_after_acknowledgement() {
        let temp = tempfile::tempdir().unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let binding = binding(temp.path());
        let journal = SaveJournal::new(temp.path().join("journal"));
        journal.mark_pending(&binding).unwrap();
        fs::write(temp.path().join("cloud-status"), "conflict").unwrap();
        fs::write(temp.path().join("cloud-resolution"), "failed").unwrap();
        archive_fixture(temp.path(), &[("slot", "mine")], &[("slot", "mine")]);
        assert!(
            recover_pending_with_core(
                &mut runtime,
                &journal,
                &records(temp.path()),
                &binding,
                CloudAction::UseLocal,
                &keep_nothing,
            )
            .await
            .is_err()
        );
        assert!(journal.load(&binding).unwrap().is_some());
        fs::remove_file(temp.path().join("cloud-resolution")).unwrap();
        assert_eq!(
            recover_pending_with_core(
                &mut runtime,
                &journal,
                &records(temp.path()),
                &binding,
                CloudAction::UseRemote,
                &keep_nothing,
            )
            .await
            .unwrap()
            .state,
            CloudState::UpToDate
        );
        assert!(journal.load(&binding).unwrap().is_none());
        // Use this host kept Cloud's copy first; Use Cloud over equal listed sides replaces
        // nothing that needs keeping.
        assert_eq!(
            fs::read_to_string(temp.path().join("calls")).unwrap(),
            "login:\ncloud.status:\ncloud.compare:\ncloud.archive:\ncloud.resolve:local\ncloud.status:\ncloud.compare:\ncloud.resolve:remote\n"
        );
        runtime.stop().await;
    }
    #[tokio::test]
    async fn cloud_session_downloads_before_play_and_uploads_before_core_stop() {
        let temp = tempfile::tempdir().unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let binding = binding(temp.path());
        let journal = SaveJournal::new(temp.path().join("journal"));
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal,
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        assert_eq!(
            SaveJournal::new(temp.path().join("journal"))
                .load(&binding)
                .unwrap()
                .unwrap()
                .state,
            CloudState::PendingUpload
        );
        assert_eq!(
            fs::read_to_string(temp.path().join("calls")).unwrap(),
            "login:\ncloud.status:\ncloud.compare:\ncloud.sync:download\n"
        );
        assert_eq!(
            session.finish(&mut runtime).await.unwrap().state,
            CloudState::UpToDate
        );
        runtime.stop().await;
        assert!(
            SaveJournal::new(temp.path().join("journal"))
                .load(&binding)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            fs::read_to_string(temp.path().join("calls")).unwrap(),
            "login:\ncloud.status:\ncloud.compare:\ncloud.sync:download\ncloud.sync:upload\ncloud.compare:\nquit:\n"
        );
    }
    #[tokio::test]
    async fn a_failed_post_game_upload_is_a_job_and_the_next_play_uploads_it() {
        let temp = tempfile::tempdir().unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "failed").await;
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        sides(temp.path(), &[save("slot", 'a')], &[save("slot", 'a')]);
        archive_fixture(temp.path(), &[("slot", "a")], &[("slot", "a")]);
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        assert!(
            journal().failed_uploads().unwrap().is_empty(),
            "a playing session is no job"
        );
        assert_eq!(
            session.finish(&mut runtime).await.unwrap().state,
            CloudState::PendingUpload
        );
        drop(session);
        let failed = journal().failed_uploads().unwrap();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].recovery_id, recovery_id(&binding).unwrap());
        runtime.stop().await;
        // The player saved during the game; Cloud still holds the recorded version.
        sides(temp.path(), &[save("slot", 'b')], &[save("slot", 'a')]);
        fs::write(temp.path().join("calls"), "").unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let mut next = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        assert_eq!(
            calls(temp.path()),
            "login:\ncloud.status:\ncloud.compare:\ncloud.sync:upload\n"
        );
        next.finish(&mut runtime).await.unwrap();
        runtime.stop().await;
    }
    #[tokio::test]
    async fn the_record_after_play_comes_only_from_a_listing_after_the_upload() {
        let temp = tempfile::tempdir().unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        let record = || {
            records(temp.path())
                .get("steam", &binding.steam_id, &record_game_id(123))
                .unwrap()
                .unwrap()
        };
        sides(temp.path(), &[save("slot", 'a')], &[save("slot", 'a')]);
        archive_fixture(temp.path(), &[("slot", "a")], &[("slot", "a")]);
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        // The player saved; Steam reports the upload done and lists the files after it.
        sides(temp.path(), &[save("slot", 'b')], &[save("slot", 'a')]);
        assert_eq!(
            session.finish(&mut runtime).await.unwrap().state,
            CloudState::UpToDate
        );
        drop(session);
        let written = record();
        assert_eq!(written.direction, Direction::Upload);
        assert_eq!(written.device.as_deref(), Some("this-host"));
        assert_eq!(written.files[0].sha1, "b".repeat(40));
        let exit = written.exit.clone().unwrap();
        assert!(exit.uploaded);
        assert_eq!(exit.files, written.files);
        // Another device played on from that upload: Cloud downloads without a question
        // and the confirmed download drops the exit of the session before it.
        sides(temp.path(), &[save("slot", 'b')], &[save("slot", 'c')]);
        archive_fixture(temp.path(), &[("slot", "b")], &[("slot", "b")]);
        fs::write(temp.path().join("calls"), "").unwrap();
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        assert_eq!(
            calls(temp.path()),
            "cloud.status:\ncloud.compare:\ncloud.archive:\ncloud.sync:download\n"
        );
        assert_eq!(record().direction, Direction::Download);
        assert_eq!(record().exit, None);
        // The listing after a done upload fails: nothing is written from no listing.
        fs::write(temp.path().join("no-listing-after-upload"), "").unwrap();
        assert_eq!(
            session.finish(&mut runtime).await.unwrap().state,
            CloudState::UpToDate
        );
        assert!(journal().load(&binding).unwrap().is_none());
        assert_eq!(record().direction, Direction::Download);
        assert_eq!(record().exit, None);
        runtime.stop().await;
    }
    #[tokio::test]
    async fn a_core_that_lists_its_upload_needs_no_listing_after_it() {
        for (upload, reply, uploaded) in [
            // Done, with the version it read after the upload.
            (
                "up_to_date",
                serde_json::json!({"files":[save("slot", 'b')],"remoteVersion":"8"}),
                true,
            ),
            // Done, version unknown.
            (
                "up_to_date",
                serde_json::json!({"files":[save("slot", 'b')]}),
                true,
            ),
            // Refused or failed: the files are still what the session left.
            (
                "failed",
                serde_json::json!({"files":[save("slot", 'b')]}),
                false,
            ),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let mut runtime = core(temp.path(), "up_to_date", upload).await;
            let binding = binding(temp.path());
            let journal = || SaveJournal::new(temp.path().join("journal"));
            sides(temp.path(), &[save("slot", 'a')], &[save("slot", 'a')]);
            archive_fixture(temp.path(), &[("slot", "a")], &[("slot", "a")]);
            let mut session = CloudSession::prepare(
                &mut runtime,
                binding.clone(),
                journal(),
                records(temp.path()),
                CloudAction::Sync,
            )
            .await
            .unwrap();
            // A listing after the upload would fail: it is never asked for.
            fs::write(temp.path().join("no-listing-after-upload"), "").unwrap();
            fs::write(temp.path().join("upload-reply.json"), reply.to_string()).unwrap();
            session.finish(&mut runtime).await.unwrap();
            assert!(calls(temp.path()).ends_with("cloud.sync:download\ncloud.sync:upload\n"));
            let record = records(temp.path())
                .get("steam", &binding.steam_id, &record_game_id(123))
                .unwrap()
                .unwrap();
            let exit = record.exit.clone().unwrap();
            assert_eq!(exit.uploaded, uploaded);
            assert_eq!(exit.files[0].sha1, "b".repeat(40));
            if uploaded {
                assert_eq!(record.direction, Direction::Upload);
                assert_eq!(record.files, exit.files);
                assert_eq!(
                    record.remote_version,
                    reply["remoteVersion"].as_str().unwrap_or("")
                );
                assert!(journal().load(&binding).unwrap().is_none());
            } else {
                assert_eq!(record.files[0].sha1, "a".repeat(40));
                assert_eq!(journal().failed_uploads().unwrap().len(), 1);
            }
            runtime.stop().await;
        }
        // A reply whose files cannot be read is no listing: the core is asked as before.
        let temp = tempfile::tempdir().unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let binding = binding(temp.path());
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            SaveJournal::new(temp.path().join("journal")),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        fs::write(
            temp.path().join("upload-reply.json"),
            r#"{"files":[{"name":"x"}]}"#,
        )
        .unwrap();
        session.finish(&mut runtime).await.unwrap();
        assert!(calls(temp.path()).ends_with("cloud.sync:upload\ncloud.compare:\n"));
        runtime.stop().await;
    }
    #[tokio::test]
    async fn the_retry_job_recognises_its_own_upload_and_sends_only_newer_progress() {
        let temp = tempfile::tempdir().unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "failed").await;
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        let record = || {
            records(temp.path())
                .get("steam", &binding.steam_id, &record_game_id(123))
                .unwrap()
                .unwrap()
        };
        sides(temp.path(), &[save("slot", 'a')], &[save("slot", 'a')]);
        archive_fixture(temp.path(), &[("slot", "a")], &[("slot", "a")]);
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        sides(temp.path(), &[save("slot", 'b')], &[save("slot", 'a')]);
        assert_eq!(
            session.finish(&mut runtime).await.unwrap().state,
            CloudState::PendingUpload
        );
        drop(session);
        runtime.stop().await;
        // The failed upload keeps the last confirmed files and names what the session left.
        let pending = record();
        assert_eq!(pending.files[0].sha1, "a".repeat(40));
        let exit = pending.exit.unwrap();
        assert!(!exit.uploaded);
        assert_eq!(exit.files[0].sha1, "b".repeat(40));
        assert_eq!(journal().failed_uploads().unwrap().len(), 1);
        // The upload had arrived after all, and the player then played on without Cloud:
        // the job uploads over MyGS's own upload. Before, both sides had changed and it asked.
        sides(temp.path(), &[save("slot", 'c')], &[save("slot", 'b')]);
        fs::write(temp.path().join("calls"), "").unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let summary = recover_pending_with_core(
            &mut runtime,
            &journal(),
            &records(temp.path()),
            &binding,
            CloudAction::Retry,
            &keep_nothing,
        )
        .await
        .unwrap();
        assert_eq!(summary.state, CloudState::UpToDate);
        assert_eq!(
            calls(temp.path()),
            "login:\ncloud.status:\ncloud.compare:\ncloud.sync:upload\n"
        );
        assert!(journal().load(&binding).unwrap().is_none());
        assert_eq!(record().files[0].sha1, "c".repeat(40));
        assert_eq!(record().exit, None);
        // Cloud written elsewhere meanwhile, but older than this host's saves: uploaded.
        journal().mark_pending(&binding).unwrap();
        timed_sides(
            temp.path(),
            &[save("slot", 'd')],
            &[save("slot", 'e')],
            5_000,
            1_000,
        );
        // Cloud's losing copy is archived and kept first.
        archive_fixture(temp.path(), &[("slot", "d")], &[("slot", "d")]);
        let summary = recover_pending_with_core(
            &mut runtime,
            &journal(),
            &records(temp.path()),
            &binding,
            CloudAction::Retry,
            &keep_nothing,
        )
        .await
        .unwrap();
        assert_eq!(summary.state, CloudState::UpToDate);
        assert!(
            calls(temp.path()).ends_with("cloud.compare:\ncloud.archive:\ncloud.sync:upload\n")
        );
        assert!(journal().load(&binding).unwrap().is_none());
        // Cloud moved past this host's unchanged saves and is newer: archived, downloaded.
        journal().mark_pending(&binding).unwrap();
        timed_sides(
            temp.path(),
            &[save("slot", 'd')],
            &[save("slot", 'f')],
            1_000,
            5_000,
        );
        archive_fixture(temp.path(), &[("slot", "d")], &[("slot", "d")]);
        let summary = recover_pending_with_core(
            &mut runtime,
            &journal(),
            &records(temp.path()),
            &binding,
            CloudAction::Retry,
            &keep_nothing,
        )
        .await
        .unwrap();
        assert_eq!(summary.state, CloudState::UpToDate);
        assert!(
            calls(temp.path()).ends_with("cloud.compare:\ncloud.archive:\ncloud.sync:download\n")
        );
        assert!(journal().load(&binding).unwrap().is_none());
        assert_eq!(record().direction, Direction::Download);
        // Without an archive that holds this host's saves, they are uploaded.
        journal().mark_pending(&binding).unwrap();
        timed_sides(
            temp.path(),
            &[save("slot", 'f')],
            &[save("slot", 'g')],
            1_000,
            5_000,
        );
        archive_fixture(temp.path(), &[("slot", "f")], &[("slot", "older")]);
        let summary = recover_pending_with_core(
            &mut runtime,
            &journal(),
            &records(temp.path()),
            &binding,
            CloudAction::Retry,
            &keep_nothing,
        )
        .await
        .unwrap();
        // Nothing moves without a kept copy of the side that would lose: it stays pending,
        // quietly, for the next try.
        assert_eq!(summary.state, CloudState::PendingUpload);
        assert!(calls(temp.path()).ends_with("cloud.compare:\ncloud.archive:\n"));
        assert!(journal().load(&binding).unwrap().is_some());
        // It never loops hourly: the background waits for a launch or a Retry.
        assert!(journal().failed_uploads().unwrap().is_empty());
        runtime.stop().await;
    }
    #[tokio::test]
    async fn a_background_download_that_fails_restores_this_hosts_saves_and_stays_pending() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        confirm_record(temp.path(), &binding, &[save("slot", 'a')]);
        journal().mark_pending(&binding).unwrap();
        timed_sides(
            temp.path(),
            &[save("slot", 'a')],
            &[save("slot", 'b')],
            1_000,
            5_000,
        );
        let saves = archive_fixture(temp.path(), &[("slot", "mine")], &[("slot", "mine")]);
        // This host's save is old; the restore must not make it look new.
        let old = UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        File::options()
            .write(true)
            .open(saves.join("slot"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        partial_download(temp.path(), &saves.join("slot"), "half");
        let mut runtime = core(temp.path(), "failed", "up_to_date").await;
        let kept = std::sync::Mutex::new(vec![]);
        let error = recover_pending_with_core(
            &mut runtime,
            &journal(),
            &records(temp.path()),
            &binding,
            CloudAction::Retry,
            &copies(&kept),
        )
        .await
        .err()
        .unwrap();
        assert!(error.to_string().contains("cloud-action-required"));
        assert_eq!(fs::read_to_string(saves.join("slot")).unwrap(), "mine");
        assert_eq!(
            fs::metadata(saves.join("slot"))
                .unwrap()
                .modified()
                .unwrap(),
            old
        );
        // This host's saves were kept pinned before the download, then the half-written
        // copy kept pinned before the restore (it may be progress).
        let reasons: Vec<_> = kept
            .into_inner()
            .unwrap()
            .into_iter()
            .map(|(r, _)| r)
            .collect();
        assert_eq!(reasons, [CopyReason::Pinned, CopyReason::Pinned]);
        // Pending again, not an interrupted download: the next try is an ordinary retry.
        assert!(!journal().download_in_flight(123).unwrap());
        runtime.stop().await;
    }
    #[tokio::test]
    async fn a_download_over_a_local_file_the_core_did_not_list_keeps_local_without_a_newer_cloud()
    {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        fs::write(
            temp.path().join("compare.json"),
            serde_json::json!({"remoteVersion":"7","local":[save("slot", 'a')],
                "remote":[save("slot", 'a'), save("old", 'b')],"localUnlisted":true})
            .to_string(),
        )
        .unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding,
            SaveJournal::new(temp.path().join("journal")),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        // No archive to keep Cloud's copy: nothing moves, this host's saves stay pending.
        assert!(!calls(temp.path()).contains("cloud.sync:"));
        assert_eq!(session.status.state, CloudState::PendingUpload);
        session.finish(&mut runtime).await.unwrap();
        runtime.stop().await;
    }
    #[tokio::test]
    async fn a_download_over_files_the_listing_left_out_keeps_them_first() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        fs::write(
            temp.path().join("compare.json"),
            serde_json::json!({"remoteVersion":"7","local":[save("slot", 'a')],
                "remote":[save("slot", 'b'), save("old.bin", 'c')],"localUnlisted":true,
                "localSaved":1_000,"remoteSaved":5_000})
            .to_string(),
        )
        .unwrap();
        // The rules list `slot` only; `old.bin` sits where Cloud's would be written.
        let saves = archive_fixture(temp.path(), &[("slot", "mine")], &[("slot", "mine")]);
        fs::write(saves.join("old.bin"), "unlisted").unwrap();
        let manifest = temp
            .path()
            .join("cloud-conflicts/conflict-123-1/manifest.json");
        let mut value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&manifest).unwrap()).unwrap();
        value["localRules"][0]["Pattern"] = "slot".into();
        fs::write(&manifest, value.to_string()).unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        clear_kept();
        let session = CloudSession::prepare_with(
            &mut runtime,
            binding,
            SaveJournal::new(temp.path().join("journal")),
            records(temp.path()),
            CloudAction::Sync,
            &record_copy,
        )
        .await
        .unwrap();
        assert!(calls(temp.path()).ends_with("cloud.archive:\ncloud.sync:download\n"));
        let mut files = kept_copies()
            .into_iter()
            .flat_map(|(_, files)| files)
            .collect::<Vec<_>>();
        files.sort();
        assert_eq!(files, [PathBuf::from("old.bin"), PathBuf::from("slot")]);
        drop(session);
        runtime.stop().await;
    }
    #[tokio::test]
    async fn a_conflict_keeps_the_newest_save_without_asking() {
        // Slime Rancher 2 on 14 Dec 2026: no record, the same names with other bytes, this
        // host saved 13 Dec 08:40Z and Cloud last 12 Dec 09:25Z.
        let (sr2_local, sr2_remote) = (1_797_151_200, 1_797_067_500);
        // (local time, remote time, archive holds this host's saves, expected calls). Each
        // side that loses is archived and kept first.
        let upload = "cloud.archive:\ncloud.sync:upload\n";
        let download = "cloud.archive:\ncloud.sync:download\n";
        let kept_local = "cloud.archive:\n";
        for (local, remote, archived, expected) in [
            (Some(5_000), Some(1_000), true, upload),
            (Some(1_000), Some(5_000), true, download),
            (Some(1_000), Some(1_060), true, upload),
            (Some(1_000), None, true, upload),
            (None, Some(5_000), true, upload),
            // An archive that does not hold this host's saves is no backup: nothing moves, the
            // game plays this host's saves and they stay pending.
            (Some(1_000), Some(5_000), false, kept_local),
            (Some(sr2_local), Some(sr2_remote), true, upload),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let binding = binding(temp.path());
            let journal = || SaveJournal::new(temp.path().join("journal"));
            let mut compare = serde_json::json!({"remoteVersion":"7",
                "local":[save("slot", 'a')],"remote":[save("slot", 'b')]});
            compare["localSaved"] = local.into();
            compare["remoteSaved"] = remote.into();
            fs::write(temp.path().join("compare.json"), compare.to_string()).unwrap();
            archive_fixture(
                temp.path(),
                &[("slot", "mine")],
                &[("slot", if archived { "mine" } else { "older" })],
            );
            let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
            let mut session = CloudSession::prepare(
                &mut runtime,
                binding.clone(),
                journal(),
                records(temp.path()),
                CloudAction::Sync,
            )
            .await
            .unwrap();
            let case = format!("{local:?} {remote:?} {archived}");
            assert_eq!(
                calls(temp.path()),
                format!("login:\ncloud.status:\ncloud.compare:\n{expected}"),
                "{case}"
            );
            if expected == kept_local {
                assert_eq!(session.status.state, CloudState::PendingUpload, "{case}");
                drop(session);
                runtime.stop().await;
                continue;
            }
            let record = records(temp.path())
                .get("steam", &binding.steam_id, &record_game_id(123))
                .unwrap()
                .unwrap();
            let expected = if expected == download {
                Direction::Download
            } else {
                Direction::Upload
            };
            assert_eq!(record.direction, expected, "{case}");
            session.finish(&mut runtime).await.unwrap();
            assert!(journal().load(&binding).unwrap().is_none(), "{case}");
            runtime.stop().await;
        }
    }
    #[tokio::test]
    async fn every_download_over_this_hosts_saves_is_archived_and_restored_exactly() {
        // The record says this host's saves are unchanged: a plain download, no conflict.
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        confirm_record(temp.path(), &binding, &[save("slot", 'a')]);
        sides(temp.path(), &[save("slot", 'a')], &[save("slot", 'b')]);
        let saves = archive_fixture(temp.path(), &[("slot", "mine")], &[("slot", "mine")]);
        // The download writes part of Cloud's saves, then fails.
        partial_download(temp.path(), &saves.join("extra"), "half");
        let mut runtime = core(temp.path(), "failed", "up_to_date").await;
        let error = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .err()
        .unwrap();
        assert!(error.to_string().contains("cloud-action-required"));
        assert!(
            calls(temp.path()).ends_with("cloud.compare:\ncloud.archive:\ncloud.sync:download\n")
        );
        runtime.stop().await;
        // The journal names the archive taken for this download.
        let root = temp.path().join("steam");
        fs::create_dir(&root).unwrap();
        fs::rename(temp.path().join("journal"), root.join("cloud-journal")).unwrap();
        let journal = SaveJournal::new(root.join("cloud-journal"));
        let entry = journal.load_record(&binding).unwrap().unwrap();
        assert_eq!(
            entry.backup.as_deref(),
            Some(
                temp.path()
                    .join("cloud-conflicts/conflict-123-1/manifest.json")
                    .as_path()
            )
        );
        assert!(entry.backup_sha256.is_some());
        // A failed restore touches nothing; the exact restore puts the saves back and
        // copies what the download added aside first.
        fs::write(saves.join("slot"), "cloud").unwrap();
        let kept = std::sync::Mutex::new(vec![]);
        assert!(restore_interrupted(&root, 123, &copies(&kept)).unwrap());
        assert_eq!(fs::read_to_string(saves.join("slot")).unwrap(), "mine");
        assert!(!saves.join("extra").exists());
        let kept = kept.into_inner().unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].0, CopyReason::Pinned);
        let mut aside = kept[0].1.clone();
        aside.sort();
        assert_eq!(aside, [PathBuf::from("extra"), PathBuf::from("slot")]);
        // Only that entry changed: it is a pending upload now, and plays local.
        assert!(!journal.download_in_flight(123).unwrap());
        assert_eq!(
            journal.load(&binding).unwrap().unwrap().state,
            CloudState::PendingUpload
        );
        assert!(!restore_interrupted(&root, 123, &copies(&std::sync::Mutex::new(vec![]))).unwrap());
    }
    /// Prepares with an archive whose reply or manifest `edit` changed, and returns the
    /// calls: a refused archive downloads nothing and leaves every file as it was.
    async fn with_edited_archive(
        edit: impl FnOnce(&Path, &mut serde_json::Value, &mut serde_json::Value),
    ) -> (String, tempfile::TempDir) {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        confirm_record(temp.path(), &binding, &[save("slot", 'a')]);
        sides(temp.path(), &[save("slot", 'a')], &[save("slot", 'b')]);
        archive_fixture(temp.path(), &[("slot", "mine")], &[("slot", "mine")]);
        let reply_path = temp.path().join("archive-reply.json");
        let mut reply: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&reply_path).unwrap()).unwrap();
        let manifest_path = PathBuf::from(reply["manifest"].as_str().unwrap());
        let mut manifest: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
        edit(temp.path(), &mut reply, &mut manifest);
        fs::write(&manifest_path, manifest.to_string()).unwrap();
        fs::write(&reply_path, reply.to_string()).unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let session = CloudSession::prepare(
            &mut runtime,
            binding,
            SaveJournal::new(temp.path().join("journal")),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        drop(session);
        runtime.stop().await;
        (calls(temp.path()), temp)
    }
    #[tokio::test]
    async fn a_core_archive_outside_this_bindings_places_is_never_used() {
        // A rule root outside the binding's prefix, home and content.
        let (calls, temp) = with_edited_archive(|root, _, manifest| {
            let outside = root.join("outside");
            fs::create_dir_all(&outside).unwrap();
            fs::write(outside.join("slot"), "mine").unwrap();
            manifest["localRules"][0]["Root"] = outside.to_string_lossy().into();
        })
        .await;
        // Refused: nothing moves, this host's saves stay.
        assert!(
            calls.contains("cloud.archive:\n") && !calls.contains("cloud.sync:"),
            "{calls}"
        );
        assert_eq!(
            fs::read_to_string(temp.path().join("outside/slot")).unwrap(),
            "mine"
        );
        // A manifest outside the account's archive folder.
        let (calls, _temp) = with_edited_archive(|root, reply, _| {
            let elsewhere = root.join("elsewhere");
            fs::create_dir_all(&elsewhere).unwrap();
            let moved = elsewhere.join("manifest.json");
            fs::copy(PathBuf::from(reply["manifest"].as_str().unwrap()), &moved).unwrap();
            fs::set_permissions(&moved, fs::Permissions::from_mode(0o600)).unwrap();
            reply["manifest"] = moved.to_string_lossy().into();
        })
        .await;
        // Refused: nothing moves, this host's saves stay.
        assert!(
            calls.contains("cloud.archive:\n") && !calls.contains("cloud.sync:"),
            "{calls}"
        );
        // A name that climbs out of its rule root.
        let (calls, temp) = with_edited_archive(|_, _, manifest| {
            manifest["files"][0]["Name"] = "0/../../escape".into();
        })
        .await;
        // Refused: nothing moves, this host's saves stay.
        assert!(
            calls.contains("cloud.archive:\n") && !calls.contains("cloud.sync:"),
            "{calls}"
        );
        assert!(!temp.path().join("escape").exists());
    }
    #[test]
    fn a_restore_refuses_links_changed_manifests_and_escaping_names_before_touching_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("steam");
        fs::create_dir(&root).unwrap();
        let saves = archive_fixture(temp.path(), &[("slot", "mine")], &[("slot", "mine")]);
        let manifest = temp
            .path()
            .join("cloud-conflicts/conflict-123-1/manifest.json");
        let rule = LocalRule {
            name: "0".into(),
            root: saves.clone(),
            pattern: "*".into(),
            recursive: true,
            storage_root: default_storage(),
            relative: String::new(),
        };
        let binding = binding(temp.path());
        let journal = SaveJournal::new(root.join("cloud-journal"));
        let mark = |sha256: &str| {
            journal
                .mark_download(
                    &binding,
                    ArchiveWrite::Set(&DownloadBackup {
                        manifest: manifest.clone(),
                        sha256: sha256.into(),
                        rules: vec![rule.clone()],
                        saved: None,
                    }),
                )
                .unwrap()
        };
        let kept = std::sync::Mutex::new(vec![]);
        // A manifest that changed since it was taken.
        fs::write(saves.join("slot"), "half").unwrap();
        mark("0".repeat(64).as_str());
        assert!(restore_interrupted(&root, 123, &copies(&kept)).is_err());
        assert_eq!(fs::read_to_string(saves.join("slot")).unwrap(), "half");
        // A save folder that became a link to somewhere else.
        let (_, sha256) = read_archive(&manifest, &binding, None).unwrap();
        mark(&sha256);
        let outside = temp.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("other"), "theirs").unwrap();
        std::os::unix::fs::symlink(&outside, saves.join("linked")).unwrap();
        assert!(restore_interrupted(&root, 123, &copies(&kept)).is_err());
        assert_eq!(fs::read_to_string(outside.join("other")).unwrap(), "theirs");
        assert_eq!(fs::read_to_string(saves.join("slot")).unwrap(), "half");
        assert!(kept.into_inner().unwrap().is_empty());
        assert!(journal.download_in_flight(123).unwrap());
        // Names are only what the rule would list.
        assert!(placed(std::slice::from_ref(&rule), "0/../x").is_err());
        assert!(placed(std::slice::from_ref(&rule), "0//etc/passwd").is_err());
        assert!(placed(std::slice::from_ref(&rule), "1/slot").is_err());
        let flat = LocalRule {
            recursive: false,
            pattern: "*.sav".into(),
            ..rule.clone()
        };
        assert!(placed(std::slice::from_ref(&flat), "0/a/b.sav").is_err());
        assert!(placed(std::slice::from_ref(&flat), "0/b.txt").is_err());
        assert!(placed(&[flat], "0/b.sav").is_ok());
        // A target under a link is refused before anything is written.
        assert!(safe_target(&saves, Path::new("linked/new")).is_err());
        assert!(!outside.join("new").exists());
    }
    #[tokio::test]
    async fn a_steam_api_save_of_a_protected_core_takes_a_newer_cloud_after_the_archive() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let steam_root = temp.path().join("runtime");
        let account = (binding.steam_id.parse::<u64>().unwrap() as u32).to_string();
        let api = steam_root.join("userdata").join(account).join("123/remote");
        timed_sides(
            temp.path(),
            &[save("slot", 'a')],
            &[save("slot", 'b')],
            1_000,
            5_000,
        );
        archive_fixture_at(temp.path(), &api, &[("slot", "mine")], &[("slot", "mine")]);
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        // A protected core: its broker reports the save roots, the Steam API root included.
        runtime.reference_fingerprint = Some("f".repeat(64));
        runtime.save_roots = Some(vec![crate::core_reference::SaveRoot {
            source: api.clone(),
            target: api.clone(),
            disk: None,
        }]);
        let session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            SaveJournal::new(temp.path().join("journal")),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        assert!(calls(temp.path()).ends_with("cloud.archive:\ncloud.sync:download\n"));
        drop(session);
        // A path beside that root is still refused.
        assert!(runtime.host_path(&api.join("../other"), &[]).is_err());
        assert!(
            runtime
                .host_path(&steam_root.join("userdata"), &[])
                .is_err()
        );
        runtime.reference_fingerprint = None;
        runtime.stop().await;
    }
    #[test]
    fn a_protected_core_path_outside_its_save_roots_is_refused() {
        let mut runtime =
            super::super::Runtime::over(Box::new(tokio::io::sink()), Box::new(tokio::io::empty()));
        runtime.reference_fingerprint = Some("f".repeat(64));
        // Save roots unknown: nothing is trusted.
        assert!(runtime.host_path(Path::new("/core/saves/a"), &[]).is_err());
        runtime.save_roots = Some(vec![crate::core_reference::SaveRoot {
            source: "/host/prefix".into(),
            target: "/core/prefix".into(),
            disk: None,
        }]);
        assert_eq!(
            runtime
                .host_path(Path::new("/core/prefix/drive_c"), &[])
                .unwrap(),
            PathBuf::from("/host/prefix/drive_c")
        );
        assert!(runtime.host_path(Path::new("/etc/passwd"), &[]).is_err());
        assert_eq!(
            runtime
                .host_path(Path::new("/core/home/x"), &[Path::new("/core/home")])
                .unwrap(),
            PathBuf::from("/core/home/x")
        );
    }
    #[test]
    fn an_interrupted_download_without_its_archive_is_never_restored_from_another() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("steam");
        fs::create_dir(&root).unwrap();
        let journal = SaveJournal::new(root.join("cloud-journal"));
        let binding = binding(temp.path());
        let saves = archive_fixture(temp.path(), &[("slot", "half")], &[("slot", "older")]);
        journal.mark_download_for_fixture(&binding).unwrap();
        let kept = std::sync::Mutex::new(vec![]);
        assert!(!restore_interrupted(&root, 123, &copies(&kept)).unwrap());
        assert!(kept.into_inner().unwrap().is_empty());
        assert_eq!(fs::read_to_string(saves.join("slot")).unwrap(), "half");
        assert!(journal.download_in_flight(123).unwrap());
    }
    #[tokio::test]
    async fn an_empty_listed_side_over_unlisted_files_takes_clouds_save_after_a_backup() {
        for archived in [true, false] {
            let temp = tempfile::tempdir().unwrap();
            let binding = binding(temp.path());
            fs::write(
                temp.path().join("compare.json"),
                serde_json::json!({"remoteVersion":"7","local":[],"remote":[save("slot", 'a')],
                    "localUnlisted":true,"remoteSaved":5_000})
                .to_string(),
            )
            .unwrap();
            if archived {
                archive_fixture(temp.path(), &[], &[]);
            }
            let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
            let session = CloudSession::prepare(
                &mut runtime,
                binding.clone(),
                SaveJournal::new(temp.path().join("journal")),
                records(temp.path()),
                CloudAction::Sync,
            )
            .await
            .unwrap();
            let calls = calls(temp.path());
            // Never an empty upload over Cloud: without a backup the game plays local.
            assert!(!calls.contains("cloud.sync:upload"), "{archived}");
            assert_eq!(calls.contains("cloud.sync:download"), archived);
            if !archived {
                assert_eq!(session.status.state, CloudState::PendingUpload);
            }
            drop(session);
            runtime.stop().await;
        }
    }
    #[tokio::test]
    async fn cloud_moving_during_the_transfer_is_settled_again_then_plays_local() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        confirm_record(temp.path(), &binding, &[save("slot", 'a')]);
        sides(temp.path(), &[save("slot", 'b')], &[save("slot", 'a')]);
        // Every compared upload finds Cloud moved since the comparison.
        let mut runtime = core(temp.path(), "up_to_date", "conflict").await;
        let session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        assert_eq!(
            calls(temp.path()),
            "login:\ncloud.status:\ncloud.compare:\ncloud.sync:upload\ncloud.status:\ncloud.compare:\ncloud.sync:upload\n"
        );
        assert_eq!(session.status.state, CloudState::PendingUpload);
        assert_eq!(
            journal().load(&binding).unwrap().unwrap().state,
            CloudState::PendingUpload
        );
        drop(session);
        runtime.stop().await;
    }
    #[tokio::test]
    async fn an_upload_refused_after_play_keeps_this_hosts_saves() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        sides(temp.path(), &[save("slot", 'a')], &[save("slot", 'a')]);
        // The core refuses the plain upload after play: Cloud moved meanwhile. Like the
        // real core, its conflict reply lists this host's side (`files`) and not Cloud's.
        let mut runtime = core(temp.path(), "up_to_date", "conflict").await;
        fs::write(
            temp.path().join("upload-reply.json"),
            serde_json::json!({"files":[save("slot", 'b')]}).to_string(),
        )
        .unwrap();
        macro_rules! prepare {
            () => {
                CloudSession::prepare_with(
                    &mut runtime,
                    binding.clone(),
                    journal(),
                    records(temp.path()),
                    CloudAction::Sync,
                    &record_copy,
                )
            };
        }
        // Without a kept copy of Cloud's save nothing is resolved: it stays pending.
        clear_kept();
        let mut session = prepare!().await.unwrap();
        let status = session.finish(&mut runtime).await.unwrap();
        assert_eq!(status.state, CloudState::PendingUpload);
        assert!(!calls(temp.path()).contains("cloud.resolve"));
        assert!(kept_copies().is_empty());
        drop(session);
        // Cloud's copy is kept pinned, then this host's save is resolved in.
        archive_fixture(temp.path(), &[("slot", "mine")], &[("slot", "mine")]);
        journal().clear(&binding).unwrap();
        let mut session = prepare!().await.unwrap();
        let status = session.finish(&mut runtime).await.unwrap();
        assert_eq!(status.state, CloudState::UpToDate);
        assert!(
            calls(temp.path()).ends_with(
                "cloud.sync:upload\ncloud.archive:\ncloud.resolve:local\ncloud.compare:\n"
            )
        );
        // Cloud's file with its list.
        let kept = ["manifest.json", "90000.save"].map(PathBuf::from);
        assert_eq!(kept_copies(), vec![(CopyReason::Pinned, kept.into())]);
        assert!(journal().load(&binding).unwrap().is_none());
        drop(session);
        // A failed resolution stays pending for the upload job.
        fs::write(temp.path().join("cloud-resolution"), "failed").unwrap();
        let mut session = prepare!().await.unwrap();
        let status = session.finish(&mut runtime).await.unwrap();
        assert_eq!(status.state, CloudState::PendingUpload);
        assert_eq!(
            journal().load(&binding).unwrap().unwrap().state,
            CloudState::PendingUpload
        );
        runtime.stop().await;
    }
    #[tokio::test]
    async fn an_upload_refused_with_no_play_stays_pending_over_clouds_newer_save() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        sides(temp.path(), &[save("slot", 'a')], &[save("slot", 'a')]);
        // Cloud moved between the compare and the upload: nothing was played here.
        let mut runtime = core(temp.path(), "up_to_date", "conflict").await;
        fs::write(
            temp.path().join("upload-reply.json"),
            serde_json::json!({"files":[save("slot", 'b')]}).to_string(),
        )
        .unwrap();
        archive_fixture(temp.path(), &[("slot", "mine")], &[("slot", "mine")]);
        clear_kept();
        let mut session = CloudSession::prepare_with(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
            &record_copy,
        )
        .await
        .unwrap();
        let status = session.upload_after(&mut runtime, false).await.unwrap();
        assert_eq!(status.state, CloudState::PendingUpload);
        assert!(!calls(temp.path()).contains("cloud.resolve"));
        assert!(kept_copies().is_empty());
        runtime.stop().await;
    }
    #[tokio::test]
    async fn a_background_retry_takes_a_plain_cloud_download_and_stops_the_core_before_a_restore() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        // This host's saves are the recorded ones: Cloud's is newer progress, whatever
        // the file times say.
        confirm_record(temp.path(), &binding, &[save("slot", 'a')]);
        journal().mark_pending(&binding).unwrap();
        timed_sides(
            temp.path(),
            &[save("slot", 'a')],
            &[save("slot", 'b')],
            9_000,
            1_000,
        );
        let saves = archive_fixture(temp.path(), &[("slot", "mine")], &[("slot", "mine")]);
        partial_download(temp.path(), &saves.join("slot"), "half");
        let mut runtime = core(temp.path(), "failed", "up_to_date").await;
        assert!(
            recover_pending_with_core(
                &mut runtime,
                &journal(),
                &records(temp.path()),
                &binding,
                CloudAction::Retry,
                &keep_nothing,
            )
            .await
            .is_err()
        );
        // The core was stopped before this host's saves came back.
        assert!(
            calls(temp.path()).ends_with("cloud.archive:\ncloud.sync:download\nquit:\n"),
            "{}",
            calls(temp.path())
        );
        assert_eq!(fs::read_to_string(saves.join("slot")).unwrap(), "mine");
    }
    #[test]
    fn a_setup_failure_anywhere_in_a_retry_is_counted() {
        let temp = tempfile::tempdir().unwrap();
        let journal = SaveJournal::new(temp.path().join("journal"));
        let binding = binding(temp.path());
        journal.mark_pending(&binding).unwrap();
        // Through `settled`, as a background retry counts it: once per failed retry.
        let _ = settled(&journal, &binding, Err(setup_at("reference_prepare")), true);
        let _ = settled(
            &journal,
            &binding,
            Err(anyhow::anyhow!("sync failed")),
            true,
        );
        assert_eq!(
            journal
                .load_record(&binding)
                .unwrap()
                .unwrap()
                .setup_failures,
            1
        );
    }
    #[test]
    fn recorded_save_roots_that_a_move_left_behind_are_no_backup() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("steam")).unwrap();
        let journal = SaveJournal::new(temp.path().join("steam/cloud-journal"));
        let binding = proton(temp.path());
        let old = temp.path().join("prefix/drive_c/users/steamuser/Saved");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("slot"), "mine").unwrap();
        journal.mark_pending(&binding).unwrap();
        journal.set_rules_for_fixture(&binding, &old).unwrap();
        // Roots that are all missing hold nothing: no backup, it asks.
        let empty = temp.path().join("prefix/missing");
        journal.set_rules_for_fixture(&binding, &empty).unwrap();
        clear_kept();
        let root = temp.path().join("steam");
        assert!(back_up_unfinished(&root, 123, &record_copy, &HostPlaces::default()).is_err());
        // A move points the entry at a new prefix and drops the old roots.
        journal.set_rules_for_fixture(&binding, &old).unwrap();
        let moved = temp.path().join("moved");
        assert_eq!(
            journal
                .rebind_location(123, binding.compat_data_path.as_deref().unwrap(), &moved)
                .unwrap(),
            1
        );
        let mut rebound = binding.clone();
        rebound.compat_data_path = Some(moved);
        assert!(
            journal
                .load_record(&rebound)
                .unwrap()
                .unwrap()
                .rules
                .is_none()
        );
        // Recorded roots outside the entry's current places are refused, not backed up.
        journal.set_rules_for_fixture(&rebound, &old).unwrap();
        assert!(back_up_unfinished(&root, 123, &record_copy, &HostPlaces::default()).is_err());
        assert!(kept_copies().is_empty());
    }
    #[tokio::test]
    async fn the_losing_cloud_copy_is_kept_before_this_hosts_newer_save_is_uploaded() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        timed_sides(
            temp.path(),
            &[save("slot", 'a')],
            &[save("slot", 'b')],
            5_000,
            1_000,
        );
        archive_fixture(temp.path(), &[("slot", "mine")], &[("slot", "mine")]);
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        clear_kept();
        let session = CloudSession::prepare_with(
            &mut runtime,
            binding,
            SaveJournal::new(temp.path().join("journal")),
            records(temp.path()),
            CloudAction::Sync,
            &record_copy,
        )
        .await
        .unwrap();
        assert!(calls(temp.path()).contains("cloud.archive:\ncloud.sync:upload\n"));
        // Cloud's file with its list.
        let kept = ["manifest.json", "90000.save"].map(PathBuf::from);
        assert_eq!(kept_copies(), vec![(CopyReason::Pinned, kept.into())]);
        drop(session);
        runtime.stop().await;
    }
    #[tokio::test]
    async fn a_restoring_download_that_meets_a_moving_cloud_is_never_judged_as_progress() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        // A download was interrupted; its local side is half written and newest by time.
        journal().mark_download_for_fixture(&binding).unwrap();
        timed_sides(
            temp.path(),
            &[save("slot", 'x')],
            &[save("slot", 'b')],
            9_000,
            1_000,
        );
        // Every compared download finds Cloud moved since the comparison.
        let mut runtime = core(temp.path(), "conflict", "up_to_date").await;
        let error = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .err()
        .unwrap();
        assert_eq!(
            action_reason(&error).as_deref(),
            Some("download_interrupted")
        );
        assert!(!calls(temp.path()).contains("cloud.sync:upload"));
        assert!(journal().download_in_flight(123).unwrap());
        runtime.stop().await;
    }
    #[tokio::test]
    async fn a_background_retry_cloud_keeps_moving_under_stays_pending_without_a_question() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        confirm_record(temp.path(), &binding, &[save("slot", 'a')]);
        journal().mark_pending(&binding).unwrap();
        sides(temp.path(), &[save("slot", 'b')], &[save("slot", 'a')]);
        let mut runtime = core(temp.path(), "up_to_date", "conflict").await;
        let summary = recover_pending_with_core(
            &mut runtime,
            &journal(),
            &records(temp.path()),
            &binding,
            CloudAction::Retry,
            &keep_nothing,
        )
        .await
        .unwrap();
        assert_eq!(summary.state, CloudState::PendingUpload);
        assert_eq!(calls(temp.path()).matches("cloud.sync:upload").count(), 2);
        assert_eq!(
            journal().load(&binding).unwrap().unwrap().state,
            CloudState::PendingUpload
        );
        // It waits for a launch or a Retry instead of retrying hourly.
        assert!(journal().failed_uploads().unwrap().is_empty());
        runtime.stop().await;
    }
    #[tokio::test]
    async fn play_without_cloud_through_the_steam_app_backs_up_mygs_progress_first() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("steam")).unwrap();
        let journal = || SaveJournal::new(temp.path().join("steam/cloud-journal"));
        let standalone = binding(temp.path());
        journal().mark_pending(&standalone).unwrap();
        let mut hybrid = binding(temp.path());
        hybrid.backend = CloudBackend::Hybrid;
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        runtime.attached = true;
        macro_rules! prepare {
            () => {
                CloudSession::prepare_with(
                    &mut runtime,
                    hybrid.clone(),
                    journal(),
                    records(temp.path()),
                    CloudAction::Local,
                    &record_copy,
                )
            };
        }
        // Unfinished MyGS progress whose roots are not known: it asks, nothing plays.
        let error = prepare!().await.err().unwrap();
        assert_eq!(
            action_reason(&error).as_deref(),
            Some("official_client_cloud_unavailable")
        );
        // Known roots: they are kept pinned, then the Steam app plays.
        let saves = temp.path().join("home/saves");
        fs::create_dir_all(&saves).unwrap();
        fs::write(saves.join("slot"), "mine").unwrap();
        journal()
            .set_rules_for_fixture(&standalone, &saves)
            .unwrap();
        clear_kept();
        let session = prepare!().await.unwrap();
        assert_eq!(
            kept_copies(),
            vec![(CopyReason::Pinned, vec![PathBuf::from("slot")])]
        );
        drop(session);
        runtime.attached = false;
        runtime.stop().await;
    }
    #[tokio::test]
    async fn an_explicit_choice_keeps_the_loser_and_never_uploads_a_half_download() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        interrupted_with_archive(temp.path(), &binding, "mine");
        let saves = temp.path().join("home/saves");
        fs::write(saves.join("slot.sav"), "half").unwrap();
        let journal = SaveJournal::new(temp.path().join("cloud-journal"));
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        clear_kept();
        let summary = recover_pending_with_core(
            &mut runtime,
            &journal,
            &records(temp.path()),
            &binding,
            CloudAction::UseLocal,
            &record_copy,
        )
        .await
        .unwrap();
        // Use this host's progress on a half-written download restores it exactly instead.
        assert_eq!(summary.state, CloudState::PendingUpload);
        assert_eq!(fs::read_to_string(saves.join("slot.sav")).unwrap(), "mine");
        assert!(!calls(temp.path()).contains("cloud.resolve"));
        assert!(!journal.download_in_flight(123).unwrap());
    }
    #[tokio::test]
    async fn a_recorded_download_over_unlisted_files_takes_cloud_and_an_empty_cloud_is_never_overwritten()
     {
        // Cloud moved past this host's recorded saves; the listing also left a file out.
        // The time of this host's files says nothing: the record proves Cloud is ahead.
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        confirm_record(temp.path(), &binding, &[save("slot", 'a')]);
        fs::write(
            temp.path().join("compare.json"),
            serde_json::json!({"remoteVersion":"7","local":[save("slot", 'a')],
                "remote":[save("slot", 'b')],"localUnlisted":true,
                "localSaved":9_000,"remoteSaved":1_000})
            .to_string(),
        )
        .unwrap();
        archive_fixture(temp.path(), &[("slot", "mine")], &[("slot", "mine")]);
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            SaveJournal::new(temp.path().join("journal")),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        assert!(calls(temp.path()).ends_with("cloud.archive:\ncloud.sync:download\n"));
        drop(session);
        runtime.stop().await;
        // Cloud lists nothing where a sync is recorded: a failed listing looks the same, so
        // nothing is uploaded over it; this host's saves stay pending.
        let temp = tempfile::tempdir().unwrap();
        let binding = self::binding(temp.path());
        confirm_record(temp.path(), &binding, &[save("slot", 'a')]);
        sides(temp.path(), &[save("slot", 'b')], &[]);
        archive_fixture(temp.path(), &[("slot", "mine")], &[("slot", "mine")]);
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            SaveJournal::new(temp.path().join("journal")),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        assert!(!calls(temp.path()).contains("cloud.sync:"));
        assert_eq!(session.status.state, CloudState::PendingUpload);
        drop(session);
        runtime.stop().await;
    }
    #[test]
    fn an_unreadable_journal_is_never_taken_for_an_interrupted_download() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("cloud-journal")).unwrap();
        fs::set_permissions(
            temp.path().join("cloud-journal"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert!(download_in_flight_for(temp.path(), 123, false).is_err());
        // A standalone launch without a signed-in account has none of its own.
        assert!(!download_in_flight_for(temp.path(), 123, true).unwrap());
    }
    #[tokio::test]
    async fn a_failed_retry_keeps_the_archive_so_the_exact_restore_still_works() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        confirm_record(temp.path(), &binding, &[save("slot", 'a')]);
        sides(temp.path(), &[save("slot", 'a')], &[save("slot", 'b')]);
        let saves = archive_fixture(temp.path(), &[("slot", "mine")], &[("slot", "mine")]);
        let journal = || SaveJournal::new(temp.path().join("steam/cloud-journal"));
        fs::create_dir(temp.path().join("steam")).unwrap();
        // The first download fails part way...
        partial_download(temp.path(), &saves.join("slot"), "half");
        let mut runtime = core(temp.path(), "failed", "up_to_date").await;
        for _ in 0..2 {
            // ...and so does its retry, which re-downloads without a new archive.
            assert!(
                CloudSession::prepare(
                    &mut runtime,
                    binding.clone(),
                    journal(),
                    records(temp.path()),
                    CloudAction::Sync,
                )
                .await
                .is_err()
            );
        }
        assert_eq!(calls(temp.path()).matches("cloud.archive").count(), 1);
        runtime.stop().await;
        // The archive taken the first time is still the one restored.
        assert!(
            journal()
                .load_record(&binding)
                .unwrap()
                .unwrap()
                .backup
                .is_some()
        );
        assert!(
            restore_interrupted_for(&temp.path().join("steam"), 123, false, &keep_nothing).unwrap()
        );
        assert_eq!(fs::read_to_string(saves.join("slot")).unwrap(), "mine");
    }
    #[tokio::test]
    async fn use_cloud_records_its_own_archive_and_equal_sides_are_archived_before_a_download() {
        // An explicit Use Cloud records the archive its gate took, never an older one.
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = SaveJournal::new(temp.path().join("journal"));
        let stale = DownloadBackup {
            manifest: temp.path().join("cloud-conflicts/stale/manifest.json"),
            sha256: "0".repeat(64),
            rules: vec![],
            saved: None,
        };
        journal
            .mark_download(&binding, ArchiveWrite::Set(&stale))
            .unwrap();
        journal.mark_pending(&binding).unwrap();
        assert_eq!(
            journal.load_record(&binding).unwrap().unwrap().backup,
            Some(stale.manifest.clone())
        );
        timed_sides(
            temp.path(),
            &[save("slot", 'a')],
            &[save("slot", 'b')],
            5_000,
            1_000,
        );
        archive_fixture(temp.path(), &[("slot", "mine")], &[("slot", "mine")]);
        fs::write(temp.path().join("cloud-status"), "conflict").unwrap();
        fs::write(temp.path().join("cloud-resolution"), "failed").unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        assert!(
            recover_pending_with_core(
                &mut runtime,
                &journal,
                &records(temp.path()),
                &binding,
                CloudAction::UseRemote,
                &keep_nothing,
            )
            .await
            .is_err()
        );
        assert_eq!(
            journal.load_record(&binding).unwrap().unwrap().backup,
            Some(
                temp.path()
                    .join("cloud-conflicts/conflict-123-1/manifest.json")
            )
        );
        runtime.stop().await;
        // A native conflict over equal listed sides downloads only after an archive.
        for archived in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let binding = self::binding(temp.path());
            sides(temp.path(), &[save("slot", 'a')], &[save("slot", 'a')]);
            fs::write(temp.path().join("cloud-status"), "conflict").unwrap();
            if archived {
                archive_fixture(temp.path(), &[("slot", "mine")], &[("slot", "mine")]);
            }
            let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
            let session = CloudSession::prepare(
                &mut runtime,
                binding,
                SaveJournal::new(temp.path().join("journal")),
                records(temp.path()),
                CloudAction::Sync,
            )
            .await
            .unwrap();
            assert_eq!(
                calls(temp.path()).contains("cloud.resolve:remote"),
                archived
            );
            if !archived {
                assert_eq!(session.status.state, CloudState::PendingUpload);
            }
            drop(session);
            runtime.stop().await;
        }
    }
    #[test]
    fn a_standalone_launch_restores_only_its_own_accounts_interrupted_download() {
        let temp = tempfile::tempdir().unwrap();
        let session = temp.path().join("session.json");
        fs::write(&session,serde_json::to_vec(&serde_json::json!({"steamId":"76561198000000000","accountName":"fixture","version":2,"credentialRef":"0000000000000000000000000000000000000000000000000000000000000000"})).unwrap()).unwrap();
        fs::set_permissions(&session, fs::Permissions::from_mode(0o600)).unwrap();
        let mine = binding(temp.path());
        interrupted_with_archive(temp.path(), &mine, "mine");
        fs::write(mine.home.join("saves/slot.sav"), "half").unwrap();
        // Another account's interrupted download from before this change, with no archive.
        let mut other = binding(temp.path());
        other.steam_id = "76561198000005678".into();
        SaveJournal::new(temp.path().join("cloud-journal"))
            .mark_download_for_fixture(&other)
            .unwrap();
        assert!(download_in_flight_for(temp.path(), 123, true).unwrap());
        // Every account's entries: the archive-less one refuses the restore.
        assert!(!restore_interrupted_for(temp.path(), 123, false, &keep_nothing).unwrap());
        // This launch's account only: its own entry is restored, the other stays as it is.
        assert!(restore_interrupted_for(temp.path(), 123, true, &keep_nothing).unwrap());
        assert_eq!(
            fs::read_to_string(mine.home.join("saves/slot.sav")).unwrap(),
            "mine"
        );
        let journal = SaveJournal::new(temp.path().join("cloud-journal"));
        assert_eq!(
            journal.load_record(&other).unwrap().unwrap().phase,
            Some(TransferPhase::Download)
        );
    }
    #[tokio::test]
    async fn a_finished_retry_whose_game_never_starts_is_not_restored_later() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        interrupted_with_archive(temp.path(), &binding, "mine");
        sides(
            temp.path(),
            &[save("slot.sav", 'x')],
            &[save("slot.sav", 'c')],
        );
        let journal = || SaveJournal::new(temp.path().join("cloud-journal"));
        // The retry downloads Cloud's save completely; then the game never starts.
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        session.not_started();
        drop(session);
        runtime.stop().await;
        // Nothing is in flight: no later restore puts the old saves back over Cloud's.
        assert!(!journal().download_in_flight(123).unwrap());
        assert!(!restore_interrupted(temp.path(), 123, &keep_nothing).unwrap());
    }
    #[tokio::test]
    async fn a_core_that_will_not_stop_is_ended_by_its_pid_or_nothing_is_restored() {
        let mut child = std::process::Command::new("/usr/bin/sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let mut runtime =
            super::super::Runtime::over(Box::new(tokio::io::sink()), Box::new(tokio::io::empty()));
        runtime.proxy_pid = Some(child.id());
        // Its broker cannot prove cleanup; the host ends the core it owns, by pid.
        assert!(runtime.stop_or_kill().await);
        // Ended and confirmed gone: it counts as stopped from then on.
        assert!(runtime.stop().await);
        let _ = child.wait();
        // With no pid to end, it stays unconfirmed.
        let mut unknown =
            super::super::Runtime::over(Box::new(tokio::io::sink()), Box::new(tokio::io::empty()));
        assert!(!unknown.stop_or_kill().await);
        // A leader already reaped is not "stopped" while a survivor of its group runs: the
        // survivor is ended by its start time.
        let mut reaped = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        reaped.wait().unwrap();
        let mut survivor = std::process::Command::new("/usr/bin/sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let mut runtime =
            super::super::Runtime::over(Box::new(tokio::io::sink()), Box::new(tokio::io::empty()));
        runtime.proxy_pid = Some(reaped.id());
        runtime.cleanup_survivors =
            vec![crate::core_process::Observation::new(survivor.id()).unwrap()];
        assert!(runtime.stop_or_kill().await);
        assert!(survivor.try_wait().unwrap().is_some());
    }
    #[tokio::test]
    async fn a_game_played_on_an_interrupted_download_is_kept_then_restored_and_never_uploaded() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        interrupted_with_archive(temp.path(), &binding, "mine");
        let saves = binding.home.join("saves");
        // The core could not be stopped: the game plays on the saves as they are.
        play_on_interrupted_download(temp.path(), 123).unwrap();
        fs::write(saves.join("slot.sav"), "played").unwrap();
        // That session's upload never sends the mixed state.
        let journal = SaveJournal::new(temp.path().join("cloud-journal"));
        assert!(journal.download_in_flight(123).unwrap());
        // The next launch keeps what was played pinned, then restores the archive.
        clear_kept();
        assert!(restore_interrupted(temp.path(), 123, &record_copy).unwrap());
        assert_eq!(fs::read_to_string(saves.join("slot.sav")).unwrap(), "mine");
        assert_eq!(
            kept_copies(),
            vec![(CopyReason::Pinned, vec![PathBuf::from("slot.sav")])]
        );
    }
    #[tokio::test]
    async fn an_upload_after_play_skips_an_entry_still_in_its_download_phase() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        journal().mark_download_for_fixture(&binding).unwrap();
        session.finish(&mut runtime).await.unwrap();
        assert!(!calls(temp.path()).contains("cloud.sync:upload"));
        assert!(journal().download_in_flight(123).unwrap());
        runtime.stop().await;
    }
    #[test]
    fn a_background_failure_it_cannot_settle_waits_for_a_launch() {
        use crate::contract::{Recovery, recovery_error};
        assert!(!retries_by_itself(&recovery_error(Recovery::Account(
            "other".into()
        ))));
        assert!(!retries_by_itself(&anyhow::anyhow!(
            "cloud-action-required:{{\"state\":\"conflict\",\"actions\":[]}}"
        )));
        assert!(retries_by_itself(&recovery_error(Recovery::CloseSteam)));
        assert!(retries_by_itself(&setup_at("reference_plan")));
        assert!(retries_by_itself(&recovery_error(Recovery::Gone("gone"))));
    }
    #[tokio::test]
    async fn a_background_retry_on_a_cloud_status_it_cannot_settle_waits_for_a_launch() {
        for state in ["disabled", "syncing", "failed", "unavailable"] {
            let temp = tempfile::tempdir().unwrap();
            let binding = binding(temp.path());
            let journal = SaveJournal::new(temp.path().join("journal"));
            journal.mark_pending(&binding).unwrap();
            fs::write(temp.path().join("cloud-status"), state).unwrap();
            let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
            assert!(
                recover_pending_with_core(
                    &mut runtime,
                    &journal,
                    &records(temp.path()),
                    &binding,
                    CloudAction::Retry,
                    &no_copy,
                )
                .await
                .is_err()
            );
            // It never repeats hourly: it waits for a launch or a Retry.
            assert!(
                journal
                    .load_record(&binding)
                    .unwrap()
                    .unwrap()
                    .waits_for_launch,
                "{state}"
            );
            assert!(journal.failed_uploads().unwrap().is_empty(), "{state}");
            runtime.stop().await;
        }
    }
    #[test]
    fn the_gate_decides_every_comparison_the_same_way() {
        use CloudChoice::{Local, Remote};
        let facts = |local: Option<u64>, remote: Option<u64>| {
            Decision::Conflict(ConflictFacts {
                local_saved: local,
                remote_saved: remote,
                local_bytes: 1,
                remote_bytes: 1,
                remote_device: None,
                account_label: None,
            })
        };
        let files = |a: &[char], b: &[char]| Sides {
            remote_version: "7".into(),
            local: a
                .iter()
                .map(|c| serde_json::from_value(save("slot", *c)).unwrap())
                .collect(),
            remote: b
                .iter()
                .map(|c| serde_json::from_value(save("slot", *c)).unwrap())
                .collect(),
            ..Default::default()
        };
        let both = files(&['a'], &['b']);
        let empty_cloud = files(&['a'], &[]);
        let unlisted = Sides {
            local_unlisted: true,
            ..files(&['a'], &['a'])
        };
        let take = |choice, pin| Plan::Take { choice, pin };
        // (decision, sides, native, restoring, explicit, plan)
        type Case<'a> = (Decision, &'a Sides, bool, bool, Option<CloudChoice>, Plan);
        let cases: Vec<Case> = vec![
            // 1. A partly restored download: Cloud again, or the exact restore when this
            //    host's side is asked for; never local play, whatever else is true.
            //    What lies on it is kept pinned first: it may be progress played on it.
            (
                facts(Some(9), Some(1)),
                &both,
                false,
                true,
                None,
                take(Remote, Some(Pin::Local)),
            ),
            (
                facts(None, None),
                &empty_cloud,
                false,
                true,
                None,
                take(Remote, Some(Pin::Local)),
            ),
            (
                Decision::Download,
                &both,
                true,
                true,
                None,
                take(Remote, Some(Pin::Local)),
            ),
            (
                facts(Some(9), Some(1)),
                &both,
                true,
                true,
                Some(Local),
                Plan::Restore,
            ),
            // 2. An empty Cloud listing over recorded saves moves nothing.
            (
                facts(Some(1), None),
                &empty_cloud,
                false,
                false,
                None,
                Plan::Stay,
            ),
            (
                facts(Some(1), None),
                &empty_cloud,
                true,
                false,
                Some(Local),
                Plan::Stay,
            ),
            // 3. One-sided changes take their side; a proven download takes Cloud.
            (
                Decision::Download,
                &both,
                false,
                false,
                None,
                take(Remote, Some(Pin::Local)),
            ),
            (
                Decision::Upload,
                &both,
                false,
                false,
                None,
                take(Local, None),
            ),
            (
                Decision::InSync,
                &both,
                false,
                false,
                None,
                take(Remote, None),
            ),
            (
                Decision::InSync,
                &unlisted,
                false,
                false,
                None,
                take(Remote, Some(Pin::Archive)),
            ),
            (
                Decision::InSync,
                &both,
                true,
                false,
                None,
                take(Remote, Some(Pin::Archive)),
            ),
            // 4. A true conflict keeps the newest save: newer, older, tie, unknown.
            (
                facts(Some(1), Some(1_000)),
                &both,
                false,
                false,
                None,
                take(Remote, Some(Pin::Local)),
            ),
            (
                facts(Some(1_000), Some(1)),
                &both,
                false,
                false,
                None,
                take(Local, Some(Pin::Cloud)),
            ),
            (
                facts(Some(1_000), Some(1_030)),
                &both,
                false,
                false,
                None,
                take(Local, Some(Pin::Cloud)),
            ),
            (
                facts(Some(1_000), None),
                &both,
                false,
                false,
                None,
                take(Local, Some(Pin::Cloud)),
            ),
            (
                facts(None, Some(1_000)),
                &both,
                false,
                false,
                None,
                take(Local, Some(Pin::Cloud)),
            ),
            // A native conflict settles the same way, its loser pinned too.
            (
                Decision::Upload,
                &both,
                true,
                false,
                None,
                take(Local, Some(Pin::Cloud)),
            ),
            (
                Decision::Download,
                &both,
                true,
                false,
                None,
                take(Remote, Some(Pin::Local)),
            ),
            // Another account's saves: this account's Cloud wins when it has files, and an
            // empty Cloud of this account is never uploaded over.
            (
                Decision::OtherAccount(ConflictFacts {
                    local_saved: Some(9_000),
                    remote_saved: Some(1),
                    local_bytes: 1,
                    remote_bytes: 1,
                    remote_device: None,
                    account_label: None,
                }),
                &both,
                false,
                false,
                None,
                take(Remote, Some(Pin::Local)),
            ),
            (
                Decision::OtherAccount(ConflictFacts {
                    local_saved: Some(9_000),
                    remote_saved: None,
                    local_bytes: 1,
                    remote_bytes: 0,
                    remote_device: None,
                    account_label: None,
                }),
                &empty_cloud,
                false,
                false,
                None,
                Plan::Stay,
            ),
            // 5. An older device's answer goes through the same rules.
            (
                facts(Some(1_000), Some(1)),
                &both,
                true,
                false,
                Some(Remote),
                take(Remote, Some(Pin::Local)),
            ),
        ];
        for (decision, sides, native, restoring, explicit, expected) in cases {
            assert_eq!(
                plan(&decision, sides, native, restoring, explicit),
                expected,
                "{decision:?} native={native} restoring={restoring} explicit={explicit:?}"
            );
        }
    }
    #[tokio::test]
    async fn the_gate_moves_nothing_when_the_losing_side_cannot_be_kept() {
        for archived in [true, false] {
            let temp = tempfile::tempdir().unwrap();
            let binding = binding(temp.path());
            archive_fixture(
                temp.path(),
                &[("slot", "mine")],
                &[("slot", if archived { "mine" } else { "older" })],
            );
            let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
            let sides = Sides {
                remote_version: "7".into(),
                local: vec![serde_json::from_value(save("slot", 'a')).unwrap()],
                remote: vec![serde_json::from_value(save("slot", 'b')).unwrap()],
                ..Default::default()
            };
            clear_kept();
            let gated = gate(
                &mut runtime,
                &binding,
                &sides,
                &Decision::Download,
                false,
                None,
                None,
                &record_copy,
            )
            .await
            .unwrap();
            if archived {
                assert!(matches!(gated, Gate::Take(CloudChoice::Remote, Some(_))));
                assert_eq!(kept_copies().len(), 1);
            } else {
                assert!(matches!(gated, Gate::Stay));
                assert!(kept_copies().is_empty());
            }
            runtime.stop().await;
        }
    }
    #[tokio::test]
    async fn a_restoring_download_under_a_native_conflict_and_an_empty_listing_is_never_played() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        confirm_record(temp.path(), &binding, &[save("slot.sav", 'a')]);
        interrupted_with_archive(temp.path(), &binding, "mine");
        fs::write(temp.path().join("cloud-status"), "conflict").unwrap();
        sides(temp.path(), &[save("slot.sav", 'x')], &[]);
        let journal = || SaveJournal::new(temp.path().join("cloud-journal"));
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        // The interrupted download is finished from Cloud, never kept as this host's.
        assert!(calls(temp.path()).ends_with("cloud.compare:\ncloud.resolve:remote\n"));
        assert_ne!(
            session.status.reason.as_deref(),
            Some("cloud_listing_empty")
        );
        drop(session);
        runtime.stop().await;
    }
    #[tokio::test]
    async fn the_second_round_never_uploads_over_an_empty_cloud_listing() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        confirm_record(temp.path(), &binding, &[save("slot", 'a')]);
        sides(temp.path(), &[save("slot", 'b')], &[save("slot", 'a')]);
        // The upload finds Cloud moved; the next listing comes back empty.
        fs::write(
            temp.path().join("compare-after-transfer.json"),
            serde_json::json!({"remoteVersion":"8","local":[save("slot", 'b')],"remote":[]})
                .to_string(),
        )
        .unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "conflict").await;
        let session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            SaveJournal::new(temp.path().join("journal")),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        assert_eq!(calls(temp.path()).matches("cloud.sync:upload").count(), 1);
        assert_eq!(session.status.state, CloudState::PendingUpload);
        drop(session);
        runtime.stop().await;
    }
    #[tokio::test]
    async fn a_launch_that_never_started_puts_the_entry_back_whole() {
        let temp = tempfile::tempdir().unwrap();
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        journal().mark_pending(&binding).unwrap();
        journal().note_offline(&binding).unwrap();
        let saves = temp.path().join("home/saves");
        fs::create_dir_all(&saves).unwrap();
        journal().set_rules_for_fixture(&binding, &saves).unwrap();
        let before = journal().load_record(&binding).unwrap().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        runtime.offline = true;
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        session.not_started();
        let after = journal().load_record(&binding).unwrap().unwrap();
        assert_eq!(after.offline_since, before.offline_since);
        assert_eq!(after.rules, before.rules);
        // Later marks keep what the entry holds too.
        journal().mark_pending(&binding).unwrap();
        let marked = journal().load_record(&binding).unwrap().unwrap();
        assert_eq!(marked.offline_since, before.offline_since);
        assert_eq!(marked.rules, before.rules);
        runtime.offline = false;
        runtime.stop().await;
    }
    #[test]
    fn only_mygs_standalone_progress_needs_a_backup_before_the_steam_app_plays() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("steam")).unwrap();
        let root = temp.path().join("steam");
        let journal = SaveJournal::new(root.join("cloud-journal"));
        // The Steam app's own session entry, with no rules and no startup rules: no
        // MyGS-only progress is at stake, so nothing asks.
        let mut hybrid = binding(temp.path());
        hybrid.backend = CloudBackend::Hybrid;
        journal.mark_pending(&hybrid).unwrap();
        clear_kept();
        back_up_unfinished(&root, 123, &record_copy, &HostPlaces::default()).unwrap();
        assert!(kept_copies().is_empty());
        // A standalone entry under the Steam API root is backed up with the host's places.
        let standalone = binding(temp.path());
        journal.mark_pending(&standalone).unwrap();
        let steam_root = temp.path().join("runtime");
        let account = (standalone.steam_id.parse::<u64>().unwrap() as u32).to_string();
        let api = steam_root.join("userdata").join(account).join("123/remote");
        fs::create_dir_all(&api).unwrap();
        fs::write(api.join("slot"), "mine").unwrap();
        journal.set_rules_for_fixture(&standalone, &api).unwrap();
        assert!(back_up_unfinished(&root, 123, &record_copy, &HostPlaces::default()).is_err());
        let places = HostPlaces {
            steam_root: Some(steam_root),
            native: None,
        };
        back_up_unfinished(&root, 123, &record_copy, &places).unwrap();
        assert_eq!(
            kept_copies(),
            vec![(CopyReason::Pinned, vec![PathBuf::from("slot")])]
        );
    }
    #[test]
    fn a_native_entry_without_known_roots_is_never_backed_up_by_its_api_root_alone() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("steam");
        fs::create_dir(&root).unwrap();
        let journal = SaveJournal::new(root.join("cloud-journal"));
        let native = binding(temp.path());
        journal.mark_pending(&native).unwrap();
        let steam_root = temp.path().join("runtime");
        let account = (native.steam_id.parse::<u64>().unwrap() as u32).to_string();
        let api = steam_root.join("userdata").join(account).join("123/remote");
        fs::create_dir_all(&api).unwrap();
        fs::write(api.join("slot"), "api part").unwrap();
        let places = HostPlaces {
            steam_root: Some(steam_root),
            native: None,
        };
        clear_kept();
        // Its real saves are somewhere in the home: the API root alone is no backup.
        assert!(back_up_unfinished(&root, 123, &record_copy, &places).is_err());
        assert!(kept_copies().is_empty());
        // A Proton entry's places are its prefix and the API root, kept whole.
        fs::remove_dir_all(root.join("cloud-journal")).unwrap();
        let proton = proton(temp.path());
        journal.mark_pending(&proton).unwrap();
        let user =
            mygs_library::progress::user_data_subtree(proton.compat_data_path.as_ref().unwrap());
        fs::create_dir_all(&user).unwrap();
        fs::write(user.join("save"), "mine").unwrap();
        // Rules not known on this host: the install folder may hold saves, so no backup.
        assert!(back_up_unfinished(&root, 123, &record_copy, &places).is_err());
        assert!(kept_copies().is_empty());
        let steam_root = places.steam_root.as_deref().unwrap();
        crate::core_reference::tests::write_ufs(
            steam_root,
            123,
            serde_json::json!({"savefiles":{"0":{"root":"WinAppDataRoaming","path":"Game","pattern":"*"}}}),
        );
        back_up_unfinished(&root, 123, &record_copy, &places).unwrap();
        assert_eq!(kept_copies().len(), 2);
        // Saves under the install folder (or a root moved there) are not in the wide places:
        // the backup fails rather than report them kept.
        for ufs in [
            serde_json::json!({"savefiles":{"0":{"root":"GameInstall","path":"saves","pattern":"*"}}}),
            serde_json::json!({"savefiles":{"0":{"root":"WinMyDocuments","path":"x","pattern":"*"}},
                "rootoverrides":{"0":{"root":"WinMyDocuments","os":"Windows","oscompare":"=","useinstead":"gameinstall"}}}),
        ] {
            crate::core_reference::tests::write_ufs(steam_root, 123, ufs);
            clear_kept();
            assert!(back_up_unfinished(&root, 123, &record_copy, &places).is_err());
            assert!(kept_copies().is_empty());
        }
    }
    #[test]
    fn a_session_the_host_never_uploaded_is_an_upload_job_once_its_lock_is_free() {
        let temp = tempfile::tempdir().unwrap();
        let journal = SaveJournal::new(temp.path().join("journal"));
        let binding = binding(temp.path());
        // Cloud answered at the launch's compare, before the session was marked pending.
        journal.note_reachable(&binding);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        journal.mark_pending(&binding).unwrap();
        // An online session is queued, however its marks were timed.
        assert_eq!(journal.failed_uploads().unwrap().len(), 1);
        // An offline one waits until Cloud answered after it.
        journal.note_offline(&binding).unwrap();
        assert!(journal.failed_uploads().unwrap().is_empty());
        std::thread::sleep(std::time::Duration::from_millis(1100));
        journal.note_reachable(&binding);
        assert_eq!(journal.failed_uploads().unwrap().len(), 1);
        let held = journal.authority(&binding).unwrap();
        assert!(
            journal.failed_uploads().unwrap().is_empty(),
            "a session still plays"
        );
        drop(held);
        assert_eq!(journal.failed_uploads().unwrap().len(), 1);
        // The check holds the session lock only for an instant: a launch waits it out.
        let probe = private_lock(
            &temp
                .path()
                .join("journal")
                .join(&binding.steam_id)
                .join(".123.session"),
        )
        .unwrap();
        let released = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(20));
            drop(probe);
        });
        assert!(journal.authority(&binding).is_ok());
        released.join().unwrap();
    }
    #[test]
    fn steam_app_sessions_and_repeated_setup_failures_are_not_queued() {
        let temp = tempfile::tempdir().unwrap();
        let journal = SaveJournal::new(temp.path().join("journal"));
        let mut hybrid = binding(temp.path());
        hybrid.backend = CloudBackend::Hybrid;
        journal.mark_pending(&hybrid).unwrap();
        // A Steam-app session may still be playing outside MyGS.
        assert!(journal.failed_uploads().unwrap().is_empty());
        let standalone = binding(temp.path());
        journal.mark_pending(&standalone).unwrap();
        journal.note_reachable(&standalone);
        assert_eq!(journal.failed_uploads().unwrap().len(), 1);
        // A setup failure waits an hour; a launch's mark starts the count again.
        journal.note_setup_failure(&standalone).unwrap();
        assert!(journal.failed_uploads().unwrap().is_empty());
        journal.mark_pending(&standalone).unwrap();
        journal.note_reachable(&standalone);
        assert_eq!(journal.failed_uploads().unwrap().len(), 1);
        for _ in 0..3 {
            journal.note_setup_failure(&standalone).unwrap();
        }
        assert_eq!(
            journal
                .load_record(&standalone)
                .unwrap()
                .unwrap()
                .setup_failures,
            3
        );
        assert!(journal.failed_uploads().unwrap().is_empty());
    }
    #[tokio::test]
    async fn a_side_holding_every_file_of_the_other_syncs_without_asking() {
        for (local, remote, expected) in [
            (
                vec![save("slot", 'a'), save("slot2", 'x')],
                vec![save("slot", 'a')],
                "login:\ncloud.status:\ncloud.compare:\ncloud.sync:upload\n",
            ),
            (
                vec![save("slot", 'a')],
                vec![save("slot", 'a'), save("slot2", 'x')],
                "login:\ncloud.status:\ncloud.compare:\ncloud.archive:\ncloud.sync:download\n",
            ),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let binding = binding(temp.path());
            sides(temp.path(), &local, &remote);
            archive_fixture(temp.path(), &[("slot", "a")], &[("slot", "a")]);
            let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
            let mut session = CloudSession::prepare(
                &mut runtime,
                binding.clone(),
                SaveJournal::new(temp.path().join("journal")),
                records(temp.path()),
                CloudAction::Sync,
            )
            .await
            .unwrap();
            assert_eq!(calls(temp.path()), expected);
            let written = records(temp.path())
                .get("steam", &binding.steam_id, &record_game_id(123))
                .unwrap()
                .unwrap();
            assert_eq!(written.files.len(), 2);
            session.finish(&mut runtime).await.unwrap();
            runtime.stop().await;
        }
    }
    #[test]
    fn steam_fallback_reads_only_the_requested_games_cloud_records() {
        let temp = tempfile::tempdir().unwrap();
        let journal = SaveJournal::new(temp.path().join("journal"));
        let mut binding = binding(temp.path());
        binding.backend = CloudBackend::Hybrid;
        journal.mark_download_for_fixture(&binding).unwrap();
        let account = journal.root.join(&binding.steam_id);
        let corrupt_app = binding.app_id + 1;
        let corrupt = account.join(format!("{corrupt_app}.json"));
        fs::write(&corrupt, b"not a journal").unwrap();
        fs::set_permissions(&corrupt, fs::Permissions::from_mode(0o600)).unwrap();

        assert!(journal.download_in_flight(binding.app_id).unwrap());
        assert!(journal.blocks_official_client(binding.app_id).unwrap());
        assert!(!journal.download_in_flight(binding.app_id + 2).unwrap());
        assert!(!journal.blocks_official_client(binding.app_id + 2).unwrap());
        assert!(journal.download_in_flight(corrupt_app).is_err());
        assert!(journal.blocks_official_client(corrupt_app).is_err());
    }

    #[tokio::test]
    async fn local_play_does_not_override_interrupted_cloud_download() {
        let temp = tempfile::tempdir().unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        journal().mark_download_for_fixture(&binding).unwrap();

        let result = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Local,
        )
        .await;

        assert!(journal().download_in_flight(binding.app_id).unwrap());
        assert_eq!(
            action_reason(&result.err().unwrap()).as_deref(),
            Some("download_interrupted")
        );
        runtime.stop().await;
    }

    #[tokio::test]
    async fn a_download_the_core_refuses_before_it_starts_never_blocks_play_local() {
        // BioShock Remastered and Terraria on 19 Dec 2026: Cloud uninitialized on a fresh core,
        // then the core refused the download before it began, for any reason. No file moved,
        // so play local must work. A download that began and failed still blocks.
        for (state, reason, blocks) in [
            ("unavailable", "baseline_verification_failed", false),
            ("unavailable", "cloud_setup_unavailable", false),
            ("unavailable", "prefix_mapping_unverified", false),
            ("failed", "sync_outcome_unknown", true),
        ] {
            let temp = tempfile::tempdir().unwrap();
            fs::write(temp.path().join("cloud-status"), "unavailable").unwrap();
            fs::write(temp.path().join("status-reason"), "state_uninitialized").unwrap();
            fs::write(temp.path().join("sync-reason"), reason).unwrap();
            sides(temp.path(), &[], &[save("slot", 'a')]);
            let mut runtime = core(temp.path(), state, "up_to_date").await;
            let binding = binding(temp.path());
            let journal = || SaveJournal::new(temp.path().join("journal"));
            let refused = CloudSession::prepare(
                &mut runtime,
                binding.clone(),
                journal(),
                records(temp.path()),
                CloudAction::Sync,
            )
            .await
            .err()
            .expect("the refused download asks");
            assert!(
                refused.to_string().starts_with("cloud-action-required:"),
                "{reason}"
            );
            assert!(
                calls(temp.path()).contains("cloud.sync:download"),
                "{reason}"
            );
            assert_eq!(
                journal().download_in_flight(123).unwrap(),
                blocks,
                "{reason}"
            );
            if !blocks {
                let local = CloudSession::prepare(
                    &mut runtime,
                    binding,
                    journal(),
                    records(temp.path()),
                    CloudAction::Local,
                )
                .await
                .unwrap();
                assert_eq!(local.status.state, CloudState::PendingUpload, "{reason}");
                drop(local);
            }
            runtime.stop().await;
        }
    }
    #[tokio::test]
    async fn a_download_cloud_refuses_twice_plays_local_and_stays_pending() {
        let temp = tempfile::tempdir().unwrap();
        // The core refuses each compared download: Cloud moved since the comparison.
        let mut runtime = core(temp.path(), "conflict", "up_to_date").await;
        let binding = binding(temp.path());
        let session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            SaveJournal::new(temp.path().join("journal")),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        assert_eq!(session.status.state, CloudState::PendingUpload);
        let journal = SaveJournal::new(temp.path().join("journal"));
        assert_eq!(
            journal.load(&binding).unwrap().unwrap().state,
            CloudState::PendingUpload
        );
        assert!(!journal.download_in_flight(123).unwrap());
        assert_eq!(
            fs::read_to_string(temp.path().join("calls")).unwrap(),
            "login:\ncloud.status:\ncloud.compare:\ncloud.sync:download\ncloud.status:\ncloud.compare:\ncloud.sync:download\n"
        );
        drop(session);
        runtime.stop().await;
    }
    #[tokio::test]
    async fn concurrent_save_authority_is_rejected_without_touching_core() {
        let temp = tempfile::tempdir().unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        let mut session = CloudSession::prepare(
            &mut runtime,
            binding.clone(),
            journal(),
            records(temp.path()),
            CloudAction::Sync,
        )
        .await
        .unwrap();
        let before = fs::read_to_string(temp.path().join("calls")).unwrap();
        assert!(
            CloudSession::prepare(
                &mut runtime,
                binding.clone(),
                journal(),
                records(temp.path()),
                CloudAction::Local
            )
            .await
            .is_err()
        );
        assert_eq!(
            fs::read_to_string(temp.path().join("calls")).unwrap(),
            before
        );
        session.finish(&mut runtime).await.unwrap();
        assert!(
            CloudSession::prepare(
                &mut runtime,
                binding,
                journal(),
                records(temp.path()),
                CloudAction::Local
            )
            .await
            .is_ok()
        );
        runtime.stop().await;
    }
    #[tokio::test]
    async fn cancelled_preflight_remains_terminal_across_the_next_launch() {
        let temp = tempfile::tempdir().unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        let binding = binding(temp.path());
        let journal = || SaveJournal::new(temp.path().join("journal"));
        fs::write(temp.path().join("slow-status"), "").unwrap();
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(20),
                CloudSession::prepare(
                    &mut runtime,
                    binding.clone(),
                    journal(),
                    records(temp.path()),
                    CloudAction::Sync
                )
            )
            .await
            .is_err()
        );
        assert_eq!(
            journal().load(&binding).unwrap().unwrap().state,
            CloudState::Failed
        );
        // The cancelled request reached the core; wait until the fake core logged it, so
        // its late line is not taken for a request of the next launch.
        for _ in 0..200 {
            if calls(temp.path()).contains("cloud.status:") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let before = fs::read_to_string(temp.path().join("calls")).unwrap();
        assert!(
            CloudSession::prepare(
                &mut runtime,
                binding,
                journal(),
                records(temp.path()),
                CloudAction::Sync
            )
            .await
            .is_err()
        );
        assert_eq!(
            fs::read_to_string(temp.path().join("calls")).unwrap(),
            before
        );
        runtime.stop().await;
    }
    #[tokio::test]
    async fn explicit_pending_retry_only_uploads_the_original_account_mapping() {
        let temp = tempfile::tempdir().unwrap();
        let mut runtime = core(temp.path(), "up_to_date", "failed").await;
        let binding = binding(temp.path());
        let journal = SaveJournal::new(temp.path().join("journal"));
        journal.mark_pending(&binding).unwrap();
        confirm_record(temp.path(), &binding, &[save("slot", 'a')]);
        sides(temp.path(), &[save("slot", 'b')], &[save("slot", 'a')]);
        let saved = journal
            .saved_binding(&binding.steam_id, 123)
            .unwrap()
            .unwrap();
        assert_eq!(saved, binding);
        assert_eq!(
            retry_pending_with_core(&mut runtime, &journal, &saved)
                .await
                .unwrap()
                .state,
            CloudState::PendingUpload
        );
        assert_eq!(
            journal.load(&saved).unwrap().unwrap().state,
            CloudState::PendingUpload
        );
        assert_eq!(
            fs::read_to_string(temp.path().join("calls")).unwrap(),
            "login:\ncloud.status:\ncloud.compare:\ncloud.sync:upload\n"
        );
        let mut wrong = saved.clone();
        wrong.home = temp.path().join("other-home");
        assert!(
            retry_pending_with_core(&mut runtime, &journal, &wrong)
                .await
                .is_err()
        );
        runtime.stop().await;
        let mut runtime = core(temp.path(), "up_to_date", "up_to_date").await;
        assert_eq!(
            retry_pending_with_core(&mut runtime, &journal, &saved)
                .await
                .unwrap()
                .state,
            CloudState::UpToDate
        );
        assert!(journal.load(&saved).unwrap().is_none());
        assert!(
            fs::read_to_string(temp.path().join("calls"))
                .unwrap()
                .ends_with("login:\ncloud.status:\ncloud.compare:\ncloud.sync:upload\n")
        );
        runtime.stop().await;
    }
    #[test]
    fn recovery_inventory_keeps_accounts_and_backends_separate_after_logout() {
        let temp = tempfile::tempdir().unwrap();
        let journal = SaveJournal::new(temp.path().join("cloud-journal"));
        let account_a = binding(temp.path());
        let mut account_b = account_a.clone();
        account_b.steam_id = "76561198000000001".into();
        account_b.backend = CloudBackend::Hybrid;
        let mut same_account_hybrid = account_a.clone();
        same_account_hybrid.backend = CloudBackend::Hybrid;
        journal.mark_pending(&account_a).unwrap();
        journal.mark_pending(&account_b).unwrap();
        journal.mark_pending(&same_account_hybrid).unwrap();
        let summaries = pending_for_current_account(temp.path()).unwrap();
        assert_eq!(
            summaries.len(),
            3,
            "pending work is visible even with no MyGS login"
        );
        let ids: std::collections::BTreeSet<_> =
            summaries.iter().map(|s| s.recovery_id.as_str()).collect();
        assert_eq!(ids.len(), 3);
        for summary in &summaries {
            assert_eq!(summary.recovery_id.len(), 64);
            let restored = journal
                .binding_by_recovery_id(&summary.recovery_id)
                .unwrap()
                .unwrap();
            assert_eq!(summary.backend, restored.backend);
            let encoded = serde_json::to_string(summary).unwrap();
            assert!(!encoded.contains(&restored.steam_id));
            assert!(!encoded.contains(temp.path().to_str().unwrap()));
        }
        assert_eq!(
            journal
                .saved_binding(&account_b.steam_id, account_b.app_id)
                .unwrap(),
            None,
            "legacy AppID recovery never selects hybrid"
        );
        assert!(
            journal
                .binding_by_recovery_id(&"a".repeat(64))
                .unwrap()
                .is_none()
        );
        assert!(journal.binding_by_recovery_id("../session.json").is_err());
        fs::write(temp.path().join("session.json"), "bad-session-data").unwrap();
        assert_eq!(
            pending_for_current_account(temp.path()).unwrap().len(),
            3,
            "inventory never reads credentials"
        );
        fs::remove_file(temp.path().join("session.json")).unwrap();
        assert_eq!(pending_for_current_account(temp.path()).unwrap().len(), 3);
    }
    #[test]
    fn a_journal_without_cloud_follows_a_reinstalled_game() {
        let temp = tempfile::tempdir().unwrap();
        let journal = SaveJournal::new(temp.path().join("cloud-journal"));
        let original = binding(temp.path());
        let unsupported = CloudStatus {
            state: CloudState::Disabled,
            reason: Some("cloud_unsupported".into()),
        };
        journal
            .mark_with_phase(&original, unsupported.clone(), Some(TransferPhase::Upload))
            .unwrap();
        let mut moved = original.clone();
        moved.content_path = temp.path().join("elsewhere");
        moved.platform = CloudPlatform::Proton;
        assert_eq!(journal.load(&moved).unwrap(), Some(unsupported));
        assert!(journal.phase(&moved).unwrap().is_none());
        // A record with saves still waiting refuses a different install.
        journal.clear(&original).unwrap();
        journal.mark_pending(&original).unwrap();
        assert!(journal.load(&moved).is_err());
    }
    #[test]
    fn legacy_journal_defaults_to_standalone_and_stale_ids_cannot_follow_new_mappings() {
        let temp = tempfile::tempdir().unwrap();
        let journal = SaveJournal::new(temp.path().join("cloud-journal"));
        let original = binding(temp.path());
        journal.mark_pending(&original).unwrap();
        let path = journal.root.join(&original.steam_id).join("123.json");
        let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        old["binding"].as_object_mut().unwrap().remove("backend");
        fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        assert_eq!(
            journal.saved_binding(&original.steam_id, 123).unwrap(),
            Some(original.clone())
        );
        let old_id = journal
            .summaries(&original.steam_id)
            .unwrap()
            .remove(0)
            .recovery_id;
        journal.clear(&original).unwrap();
        let mut changed = original.clone();
        changed.home = temp.path().join("new-home");
        journal.mark_pending(&changed).unwrap();
        assert!(journal.binding_by_recovery_id(&old_id).unwrap().is_none());
        let mut other = changed.clone();
        other.backend = CloudBackend::Hybrid;
        assert!(journal.load(&other).unwrap().is_none());
    }
    #[tokio::test]
    async fn opaque_recovery_refuses_wrong_account_before_spawning_a_core() {
        let temp = tempfile::tempdir().unwrap();
        let journal = SaveJournal::new(temp.path().join("cloud-journal"));
        let pending = binding(temp.path());
        journal.mark_pending(&pending).unwrap();
        let id = journal
            .summaries(&pending.steam_id)
            .unwrap()
            .remove(0)
            .recovery_id;
        let session = temp.path().join("session.json");
        fs::write(&session,serde_json::to_vec(&serde_json::json!({"steamId":"76561198000000001","accountName":"fixture","version":2,"credentialRef":"0000000000000000000000000000000000000000000000000000000000000000"})).unwrap()).unwrap();
        fs::set_permissions(&session, fs::Permissions::from_mode(0o600)).unwrap();
        let error = recover_pending_by_id(temp.path(), &id, CloudAction::Retry, &no_copy)
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("account"));
        assert!(!error.to_string().contains("fixture-token"));
        assert!(journal.load(&pending).unwrap().is_some());
        // The background stops quietly until a launch of that account.
        assert!(
            journal
                .load_record(&pending)
                .unwrap()
                .unwrap()
                .waits_for_launch
        );
        assert!(journal.failed_uploads().unwrap().is_empty());
        assert!(
            recover_pending_by_id(temp.path(), &"b".repeat(64), CloudAction::Retry, &no_copy)
                .await
                .err()
                .unwrap()
                .to_string()
                .contains("not found")
        );
    }
    #[tokio::test]
    async fn hybrid_recovery_uses_the_attached_account_without_mygs_credentials() {
        let temp = tempfile::tempdir().unwrap();
        let mut original = core(temp.path(), "up_to_date", "up_to_date").await;
        original.stop().await;
        fs::write(temp.path().join("calls"), "").unwrap();
        fs::write(temp.path().join("core-account"), "76561198000000001").unwrap();
        let mut attached = super::super::Runtime::attach(&super::super::RuntimeConfig {
            binary: temp.path().join("fake-core"),
            root: temp.path().join("runtime"),
            home: temp.path().join("home"),
        })
        .await
        .unwrap();
        let journal = SaveJournal::new(temp.path().join("cloud-journal"));
        let account_a = binding(temp.path());
        journal.mark_pending(&account_a).unwrap();
        let mut account_b = account_a.clone();
        account_b.steam_id = "76561198000000001".into();
        account_b.backend = CloudBackend::Hybrid;
        journal.mark_pending(&account_b).unwrap();
        confirm_record(temp.path(), &account_b, &[save("slot", 'a')]);
        sides(temp.path(), &[save("slot", 'b')], &[save("slot", 'a')]);
        assert!(
            recover_pending_with_core(
                &mut attached,
                &journal,
                &records(temp.path()),
                &account_a,
                CloudAction::Retry,
                &no_copy,
            )
            .await
            .is_err()
        );
        let mut wrong_mode = account_b.clone();
        wrong_mode.backend = CloudBackend::Standalone;
        journal.mark_pending(&wrong_mode).unwrap();
        assert!(
            recover_pending_with_core(
                &mut attached,
                &journal,
                &records(temp.path()),
                &wrong_mode,
                CloudAction::Retry,
                &no_copy,
            )
            .await
            .is_err()
        );
        assert_eq!(
            fs::read_to_string(temp.path().join("calls")).unwrap(),
            "status:\n",
            "wrong account or mode cannot touch Cloud"
        );
        assert_eq!(
            recover_pending_with_core(
                &mut attached,
                &journal,
                &records(temp.path()),
                &account_b,
                CloudAction::Retry,
                &no_copy,
            )
            .await
            .unwrap()
            .state,
            CloudState::UpToDate
        );
        assert!(journal.load(&account_b).unwrap().is_none());
        assert!(journal.load(&account_a).unwrap().is_some());
        assert!(journal.load(&wrong_mode).unwrap().is_some());
        assert!(!temp.path().join("session.json").exists());
        assert_eq!(
            fs::read_to_string(temp.path().join("calls")).unwrap(),
            "status:\ncloud.status:\ncloud.compare:\ncloud.sync:upload\n"
        );
        attached.stop().await;
    }
    #[test]
    fn cross_backend_authority_is_serial_and_inventory_refuses_account_links() {
        let temp = tempfile::tempdir().unwrap();
        let journal = SaveJournal::new(temp.path().join("cloud-journal"));
        let standalone = binding(temp.path());
        let mut hybrid = standalone.clone();
        hybrid.backend = CloudBackend::Hybrid;
        journal.mark_pending(&standalone).unwrap();
        journal.mark_pending(&hybrid).unwrap();
        let lease = journal.authority(&standalone).unwrap();
        assert!(journal.authority(&hybrid).is_err());
        drop(lease);
        assert!(journal.authority(&hybrid).is_ok());
        let outside = temp.path().join("other-account");
        fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, journal.root.join("76561198000000002")).unwrap();
        assert!(journal.all_summaries().is_err());
    }
    #[test]
    fn summaries_are_read_only_account_scoped_and_exclude_paths() {
        let temp = tempfile::tempdir().unwrap();
        let context = binding(temp.path());
        let journal = SaveJournal::new(temp.path().join("journal"));
        journal.mark_pending(&context).unwrap();
        let before = fs::read(
            temp.path()
                .join("journal")
                .join(&context.steam_id)
                .join("123.json"),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(journal.summaries(&context.steam_id).unwrap()).unwrap(),
            serde_json::json!([{"app_id":123,"state":"pending_upload","backend":"standalone","recovery_id":recovery_id(&context).unwrap(),"account_label":"Steam account …0000"}])
        );
        assert!(journal.summaries("76561198000000001").unwrap().is_empty());
        assert!(journal.summaries("../123").is_err());
        assert_eq!(
            fs::read(
                temp.path()
                    .join("journal")
                    .join(&context.steam_id)
                    .join("123.json")
            )
            .unwrap(),
            before
        );
    }
    #[test]
    fn pending_survives_restart_and_account_changes_cannot_consume_it() {
        let temp = tempfile::tempdir().unwrap();
        let context = binding(temp.path());
        let path = temp.path().join("journal");
        SaveJournal::new(path.clone())
            .mark_pending(&context)
            .unwrap();
        let journal = SaveJournal::new(path.clone());
        assert_eq!(
            journal.load(&context).unwrap().unwrap().state,
            CloudState::PendingUpload
        );
        let mut other = context.clone();
        other.steam_id = "76561198000000001".into();
        assert!(journal.load(&other).unwrap().is_none());
        other = context.clone();
        other.app_id += 1;
        assert!(journal.load(&other).unwrap().is_none());
        other = context.clone();
        other.content_path = temp.path().join("other");
        assert!(journal.load(&other).is_err());
        assert!(journal.mark_pending(&other).is_err());
        assert!(journal.clear(&other).is_err());
        assert_eq!(
            fs::metadata(path.join(&context.steam_id).join("123.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        journal.clear(&context).unwrap();
        assert!(journal.load(&context).unwrap().is_none());
    }
    #[test]
    fn terminal_failure_is_loaded_as_failure_without_rewriting() {
        let temp = tempfile::tempdir().unwrap();
        let context = binding(temp.path());
        let journal = SaveJournal::new(temp.path().join("journal"));
        let failure = CloudStatus {
            state: CloudState::Failed,
            reason: Some("sync_timeout".into()),
        };
        journal.mark(&context, failure.clone()).unwrap();
        let path = temp
            .path()
            .join("journal")
            .join(&context.steam_id)
            .join("123.json");
        let before = fs::read(&path).unwrap();
        assert_eq!(journal.load(&context).unwrap(), Some(failure));
        assert_eq!(fs::read(path).unwrap(), before);
    }
    #[test]
    fn refuses_symlinked_private_journal_and_corruption() {
        let temp = tempfile::tempdir().unwrap();
        let context = binding(temp.path());
        let target = temp.path().join("target");
        fs::create_dir(&target).unwrap();
        let root = temp.path().join("journal");
        symlink(&target, &root).unwrap();
        assert!(
            SaveJournal::new(root.clone())
                .mark_pending(&context)
                .is_err()
        );
        fs::remove_file(&root).unwrap();
        let journal = SaveJournal::new(root.clone());
        journal.mark_pending(&context).unwrap();
        let file = root.join(&context.steam_id).join("123.json");
        fs::write(&file, b"invalid JSON").unwrap();
        assert!(journal.load(&context).is_err());
        assert!(journal.mark_pending(&context).is_err());
        fs::remove_file(&file).unwrap();
        symlink(temp.path().join("missing"), &file).unwrap();
        assert!(journal.load(&context).is_err());
    }
    #[test]
    fn orders_same_account_app_mutations_without_blocking_other_apps() {
        let temp = tempfile::tempdir().unwrap();
        let context = binding(temp.path());
        let root = temp.path().join("journal");
        let journal = SaveJournal::new(root.clone());
        journal.mark_pending(&context).unwrap();
        let lock = mutation_lock(&root.join(&context.steam_id), context.app_id).unwrap();
        assert!(journal.mark_pending(&context).is_err());
        assert!(journal.clear(&context).is_err());
        let mut other = context.clone();
        other.app_id += 1;
        journal.mark_pending(&other).unwrap();
        drop(lock);
        journal.clear(&context).unwrap();
    }
    #[test]
    fn a_progress_move_rebinds_only_proton_records_naming_the_old_prefix() {
        let temp = tempfile::tempdir().unwrap();
        let journal = SaveJournal::new(temp.path().join("cloud-journal"));
        let native = binding(temp.path());
        let mut proton = binding(temp.path());
        proton.app_id = 456;
        proton.platform = CloudPlatform::Proton;
        proton.compat_data_path = Some(temp.path().join("environment"));
        let mut other_app = proton.clone();
        other_app.app_id = 789;
        for binding in [&native, &proton, &other_app] {
            journal.mark_pending(binding).unwrap();
        }
        // A native record keeps the core's home; the core mounts the recorded roots.
        let real = temp.path().join("real-home");
        assert_eq!(
            journal.rebind_location(123, &native.home, &real).unwrap(),
            0
        );
        assert!(journal.load(&native).unwrap().is_some());
        // A record an older build wrote at another home still belongs to this install.
        let mut at_real = native.clone();
        at_real.home = real.clone();
        assert_eq!(
            journal.load(&at_real).unwrap().unwrap().state,
            CloudState::PendingUpload
        );
        journal.mark_pending(&at_real).unwrap();
        assert!(journal.load(&at_real).unwrap().is_some());
        let compatdata = temp.path().join("compatdata/456");
        let old = proton.compat_data_path.clone().unwrap();
        assert_eq!(journal.rebind_location(456, &old, &compatdata).unwrap(), 1);
        let mut moved = proton.clone();
        moved.compat_data_path = Some(compatdata.clone());
        assert!(journal.load(&moved).unwrap().is_some());
        // The same install at its old save path reads the record at the current path.
        assert!(journal.load(&proton).unwrap().is_some());
        assert!(journal.load(&other_app).unwrap().is_some());
        assert_eq!(journal.rebind_location(456, &old, &compatdata).unwrap(), 0);
    }
    #[test]
    fn a_startup_backup_reads_the_folder_the_game_spelled_not_the_rule_or_a_stray() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let source = root.join("steam");
        let prefix = root.join("prefix");
        let documents = prefix.join("drive_c/users/steamuser/Documents/BioshockHD");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(documents.join("Bioshock/SaveGames")).unwrap();
        fs::write(documents.join("Bioshock/SaveGames/slot.bsb"), b"mine").unwrap();
        std::os::unix::fs::symlink(".", prefix.join("pfx")).unwrap();
        let mut binding = binding(root);
        binding.platform = CloudPlatform::Proton;
        binding.compat_data_path = Some(prefix.clone());
        let rule = documents.join("BioShock/SaveGames");
        save_startup_rules(
            &source,
            &binding,
            "plan",
            None,
            serde_json::json!({"auto-0": rule}),
            serde_json::json!([{"Name":"auto-0","Root":rule,"Pattern":"*.bsb","Recursive":false,
                "StorageRoot":"WinMyDocuments","Relative":"BioshockHD/BioShock/SaveGames"}]),
        )
        .unwrap();
        let places = HostPlaces {
            steam_root: None,
            native: None,
        };
        let game = documents.join("Bioshock/SaveGames");
        // No stray, then a stray holding only Steam's marker: both back up the game's folder.
        for stray in [false, true] {
            if stray {
                fs::create_dir_all(&rule).unwrap();
                fs::write(rule.join("steam_autocloud.vdf"), b"marker").unwrap();
            }
            let rules = startup_rules_on_host(&source, &binding, &places).unwrap();
            assert_eq!(rules[0].root, game, "stray {stray}");
        }
    }
    /// A Steam root, a recorded last sync and the rules a baseline saved, all agreeing.
    pub(crate) fn recorded_startup_fixture(root: &Path) -> (PathBuf, CloudBinding, PathBuf) {
        use sha1::{Digest, Sha1};
        let source = root.join("steam");
        let saves = root.join("content/saves");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&saves).unwrap();
        fs::create_dir_all(root.join("home")).unwrap();
        fs::create_dir_all(root.join("cloud-conflicts")).unwrap();
        fs::set_permissions(
            root.join("cloud-conflicts"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        fs::write(saves.join("progress.sav"), b"original").unwrap();
        let binding = binding(root);
        save_startup_rules(
            &source,
            &binding,
            "plan",
            None,
            serde_json::json!({"auto-0": saves}),
            serde_json::json!([{"Name":"auto-0","Root":saves,"Pattern":"*.SAV","Recursive":true,
                "StorageRoot":"GameInstall","Relative":"saves"}]),
        )
        .unwrap();
        let sides = Sides {
            remote_version: "7".into(),
            remote: vec![mygs_library::cloud_record::CloudFile {
                name: "%gameinstall%saves/progress.sav".into(),
                size: 8,
                sha1: format!("{:x}", Sha1::digest(b"original")),
            }],
            ..Sides::default()
        };
        let record = SyncRecord::confirmed(
            RECORD_STORE,
            &record_game(&binding),
            &binding.steam_id,
            &sides,
            Direction::Upload,
            None,
        );
        records_at(&source)
            .confirm(&record_game_id(binding.app_id), &record)
            .unwrap();
        (source, binding, saves)
    }
    #[test]
    fn an_equal_baseline_archive_without_a_record_writes_the_first_record() {
        let temp = tempfile::tempdir().unwrap();
        let (source, binding, saves) = recorded_startup_fixture(temp.path());
        let game = record_game_id(binding.app_id);
        let path = temp.path().join("cloud-conflicts/manifest.json");
        let archive = |local: char, remote: char, rule: &str| {
            let sha = |c: char| c.to_string().repeat(40);
            crate::state_files::write_json(
                &path,
                &serde_json::json!({
                    "format": 1, "remoteVersion": "9",
                    "localRules": [{"Name":"auto-0","Root":saves,"Pattern":"*.SAV","Recursive":true,
                        "StorageRoot":"GameInstall","Relative":"saves"}],
                    "files": [
                        {"Side":"local","Name":format!("{rule}/progress.sav"),"Size":8,"Sha1":sha(local).to_uppercase(),"Deleted":false},
                        {"Side":"remote","Name":"%GameInstall%saves/progress.sav","Size":8,"Sha1":sha(remote),"Deleted":false},
                        {"Side":"remote","Name":"%GameInstall%saves/gone.sav","Size":0,"Sha1":"","Deleted":true},
                    ],
                }),
            )
            .unwrap();
            use sha2::{Digest, Sha256};
            StartupProof {
                manifest: path.clone(),
                sha256: format!("{:x}", Sha256::digest(fs::read(&path).unwrap())),
                remote_version: "9".into(),
            }
        };
        let records = records_at(&source);
        let own = || records.get(RECORD_STORE, &binding.steam_id, &game).unwrap();
        // A record already decides: the archive never replaces it.
        let before = own().unwrap();
        assert!(!record_equal_baseline(&source, &binding, &archive('a', 'a', "auto-0")).unwrap());
        assert_eq!(own().unwrap(), before);
        fs::remove_file(
            temp.path()
                .join("cloud-records/steam")
                .join(&binding.steam_id)
                .join(format!("{game}.json")),
        )
        .unwrap();
        // Differing sides, an unmapped local name or a manifest changed since its proof
        // write nothing.
        assert!(!record_equal_baseline(&source, &binding, &archive('a', 'b', "auto-0")).unwrap());
        assert!(!record_equal_baseline(&source, &binding, &archive('a', 'a', "auto-1")).unwrap());
        let stale = archive('a', 'a', "auto-0");
        archive('b', 'b', "auto-0");
        assert!(record_equal_baseline(&source, &binding, &stale).is_err());
        assert!(own().is_none());
        assert!(record_equal_baseline(&source, &binding, &archive('a', 'a', "auto-0")).unwrap());
        let written = own().unwrap();
        assert_eq!(written.direction, Direction::InSync);
        assert_eq!(written.remote_version, "9");
        assert_eq!(written.device, None);
        assert_eq!(written.files.len(), 1);
        assert_eq!(written.files[0].name, "%gameinstall%saves/progress.sav");
        assert_eq!(written.files[0].sha1, "a".repeat(40));
    }
    #[test]
    fn a_record_proves_progress_kept_at_a_native_home_outside_the_core() {
        let temp = tempfile::tempdir().unwrap();
        let (source, binding, core) = recorded_startup_fixture(temp.path());
        // The rules name the core's path, which is empty outside the core's mounts.
        let real = temp.path().join("real-home/saves");
        fs::create_dir_all(&real).unwrap();
        fs::rename(core.join("progress.sav"), real.join("progress.sav")).unwrap();
        assert!(recorded_startup(&source, &binding, "plan", false, &[]).is_none());
        let roots = [crate::core_reference::SaveRoot {
            source: real.clone(),
            target: core.clone(),
            disk: None,
        }];
        let (proof, _) = recorded_startup(&source, &binding, "plan", false, &roots).unwrap();
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&proof.manifest).unwrap()).unwrap();
        // The sandboxed core verifies at its own path, where the real folder is mounted.
        assert_eq!(manifest["localRules"][0]["Root"], serde_json::json!(core));
        assert_eq!(manifest["files"][0]["Name"], "auto-0/progress.sav");
        fs::write(real.join("progress.sav"), b"changed!").unwrap();
        assert!(recorded_startup(&source, &binding, "plan", false, &roots).is_none());
    }
    #[test]
    fn a_matching_cloud_record_proves_the_local_side_without_a_core() {
        let temp = tempfile::tempdir().unwrap();
        let (source, binding, saves) = recorded_startup_fixture(temp.path());
        let (proof, dependencies) =
            recorded_startup(&source, &binding, "plan", false, &[]).unwrap();
        assert_eq!(dependencies, None);
        assert_eq!(proof.remote_version, "7");
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&proof.manifest).unwrap()).unwrap();
        assert!(
            proof
                .manifest
                .starts_with(temp.path().join("cloud-conflicts"))
        );
        assert_eq!(manifest["localVersion"], "local");
        assert_eq!(manifest["localRules"][0]["Pattern"], "*.SAV");
        let files = manifest["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0]["Side"], "local");
        assert_eq!(files[0]["Name"], "auto-0/progress.sav");
        assert_eq!(files[1]["Side"], "remote");
        assert_eq!(files[1]["Name"], "%gameinstall%saves/progress.sav");
        // Files outside the save rules are not progress.
        fs::write(saves.join("asset.bin"), b"asset").unwrap();
        assert!(recorded_startup(&source, &binding, "plan", false, &[]).is_some());
        // Another plan (game, tool or mapping changed) or missing dependencies need a baseline.
        assert!(recorded_startup(&source, &binding, "other", false, &[]).is_none());
        assert!(recorded_startup(&source, &binding, "plan", true, &[]).is_none());
        // Pending Cloud work keeps its recovery path.
        SaveJournal::new(source.join("cloud-journal"))
            .mark_pending(&binding)
            .unwrap();
        assert!(recorded_startup(&source, &binding, "plan", false, &[]).is_none());
        SaveJournal::new(source.join("cloud-journal"))
            .clear(&binding)
            .unwrap();
        assert!(recorded_startup(&source, &binding, "plan", false, &[]).is_some());
        // An offline launch played since the record.
        let records = records_at(&source);
        assert!(
            records
                .mark_local_newer(
                    RECORD_STORE,
                    &binding.steam_id,
                    &record_game_id(binding.app_id)
                )
                .unwrap()
        );
        assert!(recorded_startup(&source, &binding, "plan", false, &[]).is_none());
    }
    #[test]
    fn changed_linked_or_unrecorded_local_files_need_the_baseline() {
        let temp = tempfile::tempdir().unwrap();
        let (source, binding, saves) = recorded_startup_fixture(temp.path());
        fs::write(saves.join("progress.sav"), b"changed!").unwrap();
        assert!(recorded_startup(&source, &binding, "plan", false, &[]).is_none());
        fs::write(saves.join("progress.sav"), b"original").unwrap();
        fs::create_dir_all(saves.join("slot")).unwrap();
        fs::write(saves.join("slot/new.sav"), b"new").unwrap();
        assert!(recorded_startup(&source, &binding, "plan", false, &[]).is_none());
        fs::remove_dir_all(saves.join("slot")).unwrap();
        symlink(saves.join("progress.sav"), saves.join("link.sav")).unwrap();
        assert!(recorded_startup(&source, &binding, "plan", false, &[]).is_none());
        fs::remove_file(saves.join("link.sav")).unwrap();
        assert!(recorded_startup(&source, &binding, "plan", false, &[]).is_some());
        let mut other = binding.clone();
        other.app_id = 456;
        assert!(recorded_startup(&source, &other, "plan", false, &[]).is_none());
    }
    #[test]
    fn save_patterns_match_like_the_pinned_core() {
        for (pattern, name, matched) in [
            ("*.sav", "slot1.SAV", true),
            ("*", "", true),
            ("slot?.dat", "slot1.dat", true),
            ("slot?.dat", "slot12.dat", false),
            ("*.*", "noext", false),
            ("a*b*c", "aXbYc", true),
            ("a*b*c", "aXbY", false),
        ] {
            assert_eq!(simple_match(pattern, name), matched, "{pattern} {name}");
        }
    }
}
