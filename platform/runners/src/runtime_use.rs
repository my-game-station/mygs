//! Managed runtime packages stay immutable while a launch or its descendants use them.
use super::*;
use mygs_library::content_lease::ContentLease;
use std::os::fd::{AsRawFd, RawFd};
pub struct RuntimeUseLeases(Vec<ContentLease>);
impl RuntimeUseLeases {
    pub fn raw_fds(&self) -> Vec<RawFd> {
        self.0.iter().map(AsRawFd::as_raw_fd).collect()
    }
}
impl RuntimeManager {
    fn use_lock_path(&self, id: &str) -> Result<PathBuf> {
        ensure!(safe_id(id), "Invalid runtime identity");
        // Explicit XDG data aliases coordinate on the same physical lock inode.
        Ok(self
            .root
            .canonicalize()?
            .join(".in-use")
            .join(format!("{id}.lock")))
    }
    pub(crate) fn lock_runtime_removal(&self, id: &str) -> Result<ContentLease> {
        ContentLease::write(&self.use_lock_path(id)?)
    }
    pub fn hold_for_launch(
        &self,
        executable: &Path,
        args: &[String],
        env: &BTreeMap<String, String>,
    ) -> Result<RuntimeUseLeases> {
        let Some(encoded) = env.get("MYGS_RUNNER_BINDING") else {
            return Ok(RuntimeUseLeases(vec![]));
        };
        ensure!(encoded.len() <= 16384, "Invalid runtime binding");
        let binding: RunnerBinding =
            serde_json::from_str(encoded).context("Invalid runtime binding")?;
        let mut selected = vec![binding.path.clone(), executable.to_path_buf()];
        selected.extend(
            args.iter()
                .filter(|arg| Path::new(arg).is_absolute())
                .map(PathBuf::from),
        );
        for name in ["PROTONPATH", "UMU_FOLDERS_PATH"] {
            if let Some(value) = env.get(name) {
                selected.extend(std::env::split_paths(value));
            }
        }
        let installed = self.installed()?;
        let mut held = vec![];
        for item in installed {
            let directory = self.root.join(&item.id);
            let canonical = directory.canonicalize()?;
            if !selected
                .iter()
                .any(|path| path.starts_with(&directory) || resolved_within(path, &canonical))
            {
                continue;
            }
            let lease = ContentLease::read(&self.use_lock_path(&item.id)?)?;
            // Removal may have won before the shared descriptor was acquired.
            ensure!(
                self.installed()?.iter().any(|current| current.id == item.id
                    && current.executable == item.executable
                    && current.kind == item.kind
                    && current.version == item.version),
                "Selected runtime changed before launch"
            );
            held.push(lease);
            // Unused-version removal (tool_moves.rs) counts from the last launch.
            if let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
                let _ = self.record_use(&item.id, now.as_secs());
            }
        }
        binding.ensure_available()?;
        for name in ["PROTONPATH", "UMU_FOLDERS_PATH"] {
            if let Some(value) = env.get(name) {
                for path in std::env::split_paths(value).filter(|path| {
                    path.starts_with(&self.root)
                        || self
                            .root
                            .canonicalize()
                            .is_ok_and(|root| path.starts_with(root))
                }) {
                    ensure!(
                        path.is_dir(),
                        "Selected support runtime changed before launch"
                    );
                }
            }
        }
        Ok(RuntimeUseLeases(held))
    }
}
