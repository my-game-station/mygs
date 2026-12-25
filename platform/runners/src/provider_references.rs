//! Providers publish their tool dependencies without exposing their private schemas.
use super::*;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderToolReferences {
    #[serde(default)]
    pub paths: Vec<PathBuf>,
    #[serde(default)]
    pub configurations: Vec<CompatibilityConfig>,
}
impl ProviderToolReferences {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.paths.len() <= 1024 && self.configurations.len() <= 1024,
            "Too many provider tool references"
        );
        for path in &self.paths {
            ensure!(
                path.is_absolute()
                    && path.as_os_str().len() <= 4096
                    && !path.as_os_str().as_encoded_bytes().contains(&0),
                "Invalid provider tool path"
            );
        }
        for configuration in &self.configurations {
            configuration.validate()?;
        }
        Ok(())
    }
}
fn path(root: &Path, provider: &str) -> Result<PathBuf> {
    ensure!(
        safe_id(provider) && !provider.starts_with('.'),
        "Invalid tool provider"
    );
    Ok(root
        .join("tool-references")
        .join(format!("{provider}.json")))
}
fn load(path: &Path) -> Result<ProviderToolReferences> {
    match fs::read(path) {
        Ok(bytes) => {
            ensure!(
                bytes.len() <= 4 * 1024 * 1024,
                "Provider tool references are too large"
            );
            let references: ProviderToolReferences = serde_json::from_slice(&bytes)
                .context("Repair unreadable provider tool references before removing a runtime")?;
            references.validate()?;
            Ok(references)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(error) => Err(error.into()),
    }
}
impl RuntimeManager {
    /// Publish old plus proposed references before the provider commits its settings.
    /// A failed or interrupted save keeps a conservative union until a successful retry.
    pub fn save_provider_references<T>(
        &self,
        root: &Path,
        provider: &str,
        proposed: &ProviderToolReferences,
        persist: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        proposed.validate()?;
        let environments = EnvironmentStore::with_config_root(root.to_path_buf())?;
        let _lock = environment::private_lock(&environments.root)?;
        let path = path(root, provider)?;
        let mut combined = load(&path)?;
        combined.paths.extend(proposed.paths.iter().cloned());
        combined.paths.sort();
        combined.paths.dedup();
        // Keep both configurations if publication is interrupted; each resolves
        // against the installed catalogue when removal is reviewed.
        combined
            .configurations
            .extend(proposed.configurations.iter().cloned());
        let mut configurations = BTreeMap::new();
        for config in combined.configurations {
            configurations
                .entry(serde_json::to_string(&config)?)
                .or_insert(config);
        }
        combined.configurations = configurations.into_values().collect();
        combined.validate()?;
        private_dir(path.parent().unwrap())?;
        atomic(&path, &serde_json::to_vec(&combined)?)?;
        let result = persist()?;
        atomic(&path, &serde_json::to_vec(proposed)?)
            .context("Provider settings were saved, but tool reference cleanup must be retried")?;
        Ok(result)
    }
    pub(crate) fn provider_references_runtime(
        &self,
        root: &Path,
        runtime: &Path,
        canonical: &Path,
    ) -> Result<bool> {
        for references in provider_references(root)? {
            let referenced =
                |path: &Path| path.starts_with(runtime) || resolved_within(path, canonical);
            if references.paths.iter().any(|path| referenced(path)) {
                return Ok(true);
            }
            for configuration in references.configurations {
                if configuration
                    .custom_runner_paths
                    .iter()
                    .any(|path| referenced(path))
                    || configuration
                        .umu_executable
                        .as_ref()
                        .is_some_and(|path| referenced(path))
                    || (configuration.version != "latest"
                        && referenced(Path::new(&configuration.version)))
                {
                    return Ok(true);
                }
                if compatibility::references_selected(
                    &serde_json::to_value(configuration)?,
                    self,
                    runtime,
                )? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}
/// Every provider's published references.
pub(crate) fn provider_references(root: &Path) -> Result<Vec<ProviderToolReferences>> {
    let directory = root.join("tool-references");
    let mut all = vec![];
    if !directory.try_exists()? {
        return Ok(all);
    }
    for (index, entry) in fs::read_dir(directory)?.enumerate() {
        ensure!(index < 64, "Too many tool providers");
        let entry = entry?;
        ensure!(
            entry.file_type()?.is_file() && !entry.file_type()?.is_symlink(),
            "Invalid provider tool registry"
        );
        all.push(load(&entry.path())?);
    }
    Ok(all)
}
