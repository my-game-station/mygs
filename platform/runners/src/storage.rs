//! Explicit cache/retirement cleanup. Pending, failed retryable and active tool
//! payloads are retained; installed tools keep their own reference-checked removal.
use super::*;
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolStorageItem {
    pub id: String,
    pub kind: String,
    pub bytes: u64,
    pub can_remove: bool,
    pub reason: String,
}
fn size(path: &Path) -> Result<u64> {
    fn scan(directory: &fs::File, depth: usize, count: &mut usize) -> Result<u64> {
        ensure!(depth <= 64, "Storage tree exceeds its depth limit");
        let mut total = 0u64;
        for entry in migration::directory_entries(directory)? {
            let entry = entry?;
            *count += 1;
            ensure!(*count <= 200000, "Storage tree exceeds its entry limit");
            let kind = entry.file_type()?;
            total = total.saturating_add(if kind.is_dir() {
                scan(
                    &migration::child(directory, &entry.file_name(), true)?,
                    depth + 1,
                    count,
                )?
            } else {
                fs::symlink_metadata(entry.path())?.len()
            });
        }
        Ok(total)
    }
    scan(&migration::open_directory(path)?, 0, &mut 0)
}
impl RuntimeManager {
    pub fn storage_inventory(&self) -> Result<Vec<ToolStorageItem>> {
        self.storage_items(true)
    }
    /// `measure` false skips the size walk, for the check made under the jobs lock.
    fn storage_items(&self, measure: bool) -> Result<Vec<ToolStorageItem>> {
        let protected = self.protected_payloads()?;
        let active = self.tool_jobs()?.iter().any(|job| {
            job.active
                || matches!(
                    job.state,
                    mygs_downloads::JobStatus::Queued
                        | mygs_downloads::JobStatus::Running
                        | mygs_downloads::JobStatus::Paused
                )
        });
        let mut items = vec![];
        for (parent, scope) in [
            (self.root.clone(), ""),
            (self.root.join("components"), "component-"),
            (self.root.join(".downloads"), "cache-"),
        ] {
            if !parent.try_exists()? {
                continue;
            }
            for (index, entry) in fs::read_dir(&parent)?.enumerate() {
                ensure!(index < 2048, "Too many stored tool entries");
                let entry = entry?;
                if !entry.file_type()?.is_dir() {
                    continue;
                }
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                let (id, kind, retained) = if scope == "cache-"
                    && name.len() == 64
                    && name.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    (
                        format!("cache:{name}"),
                        "download-cache",
                        protected.get(&entry.path()).copied().unwrap_or(false),
                    )
                } else if name.starts_with(".removing-") {
                    (
                        format!("{scope}retired:{name}"),
                        "removal-leftovers",
                        active,
                    )
                } else if name.starts_with(".runtime-")
                    || name.starts_with(".component-")
                    || name.starts_with(".support-")
                {
                    (format!("{scope}staging:{name}"), "staging", active)
                } else {
                    continue;
                };
                let bytes = if measure { size(&entry.path()) } else { Ok(0) };
                let inspectable = bytes.is_ok();
                items.push(ToolStorageItem {
                    id,
                    kind: kind.into(),
                    bytes: bytes.unwrap_or(0),
                    can_remove: !retained && inspectable,
                    reason: if retained {
                        "Retained for an active or retryable operation"
                    } else if !inspectable {
                        "Storage could not be inspected"
                    } else {
                        "Unused MyGS data"
                    }
                    .into(),
                });
            }
        }
        Ok(items)
    }
    pub fn remove_storage(&self, id: &str) -> Result<()> {
        // The size walk proves the item inspectable before the jobs lock, as the sweep does,
        // so a large cache never stalls a tool job being queued.
        let item = self
            .storage_items(true)?
            .into_iter()
            .find(|item| item.id == id)
            .context("Refresh stored tools before removing data")?;
        ensure!(
            item.can_remove,
            "Stored data is needed by a resumable or active operation"
        );
        let retired = self.retire_storage(id, false)?;
        remove_retired(&retired, |path| {
            fs::remove_dir_all(path).map_err(Into::into)
        })
    }
    /// Checks one stored item again and renames it out of the way (`dry`: the check only,
    /// returning the item itself). The jobs lock is released on return.
    pub(crate) fn retire_storage(&self, id: &str, dry: bool) -> Result<PathBuf> {
        // Enqueue and cleanup share this barrier, preventing a newly admitted job from
        // claiming a reviewed cache between the protection check and retirement.
        let _jobs = environment::private_lock(&self.root.join(".jobs"))?;
        let item = self
            .storage_items(false)?
            .into_iter()
            .find(|item| item.id == id)
            .context("Refresh stored tools before removing data")?;
        ensure!(
            item.can_remove,
            "Stored data is needed by a resumable or active operation"
        );
        let (kind, name) = id.split_once(':').context("Invalid storage identity")?;
        ensure!(safe_id(name), "Invalid storage identity");
        let path = match kind {
            "cache" => self.root.join(".downloads").join(name),
            "retired" | "staging" => self.root.join(name),
            "cache-retired" | "cache-staging" => self.root.join(".downloads").join(name),
            "component-retired" | "component-staging" => self.root.join("components").join(name),
            _ => bail!("Unsupported storage identity"),
        };
        ensure!(
            path.is_dir() && !path.is_symlink(),
            "Storage changed after review"
        );
        // A leftover is already out of the way.
        if dry || name.starts_with(".removing-") {
            return Ok(path);
        }
        retire_directory(&path)
    }
}
