//! Shared installed-tool selection. Resolution never installs or downloads tools.
use super::*;
use mygs_library::settings_registry::{valid_play_dimension, valid_play_fps};
use std::{
    collections::{BTreeMap, BTreeSet},
    os::unix::fs::PermissionsExt,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunnerKind {
    Native,
    #[default]
    Wine,
    Proton,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CompatibilityConfig {
    pub default_runner: RunnerKind,
    /// A stored file without a family is from before families: its plain `latest` meant
    /// Automatic, so it reads as Latest of the Automatic family.
    #[serde(default = "automatic_family_id")]
    pub family: String,
    pub version: String,
    pub custom_runner_paths: Vec<PathBuf>,
    pub umu_executable: Option<PathBuf>,
    pub components: ComponentSettings,
    pub esync: bool,
    pub fsync: bool,
    #[serde(skip_serializing_if = "PerformanceSettings::is_empty")]
    pub perf: PerformanceSettings,
    /// `input.pad_substitutions`; absent is on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pad_substitutions: Option<bool>,
    /// `input.pad_mouse_hold`; absent is off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pad_mouse_hold: Option<bool>,
    /// `hosting.stream_notices`; absent is on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_notices: Option<bool>,
}
fn automatic_family_id() -> String {
    automatic_family().id.clone()
}
impl Default for CompatibilityConfig {
    fn default() -> Self {
        Self {
            default_runner: RunnerKind::Proton,
            family: default_family().id.clone(),
            version: "latest".into(),
            custom_runner_paths: vec![],
            umu_executable: None,
            components: Default::default(),
            esync: true,
            fsync: true,
            perf: PerformanceSettings::default(),
            pad_substitutions: None,
            pad_mouse_hold: None,
            stream_notices: None,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Runner {
    pub name: String,
    pub path: PathBuf,
    pub kind: RunnerKind,
    pub family: String,
    pub version: String,
    pub managed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}
/// Device play preferences only. Transport settings remain shared device choices.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct PlaySettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_resolution: Option<bool>,
    /// Follow the game: the stream follows the size the game renders.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub follow_game: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_rate: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vrr: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub controller: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub windowed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aspect: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hide_cursor: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hdr: Option<bool>,
}

impl PlaySettings {
    pub fn validate(&self) -> Result<()> {
        for dimension in [self.width, self.height].into_iter().flatten() {
            ensure!(
                valid_play_dimension(dimension),
                "Resolution must use even dimensions between 64 and 8192"
            );
        }
        ensure!(
            self.fps.is_none_or(valid_play_fps),
            "Frame rate must be between 30 and 360"
        );
        ensure!(
            self.refresh_rate
                .is_none_or(|rate| (30..=360).contains(&rate)),
            "Refresh rate must be between 30 and 360"
        );
        ensure!(
            self.controller
                .as_ref()
                .is_none_or(|controller| controller.len() <= 256
                    && !controller.chars().any(char::is_control)),
            "Invalid controller selection"
        );
        ensure!(
            self.aspect
                .as_deref()
                .is_none_or(|aspect| matches!(aspect, "fit" | "fill" | "stretch")),
            "Unknown aspect mode"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PerformanceSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upscaling: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub render_scale: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upscaler: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub low_latency: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_generation: Option<String>,
}

impl PerformanceSettings {
    fn is_empty(&self) -> bool {
        self.upscaling.is_none()
            && self.render_scale.is_none()
            && self.upscaler.is_none()
            && self.low_latency.is_none()
            && self.frame_generation.is_none()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GameSettings {
    pub runtime: Option<CompatibilityConfig>,
    pub extra_args: Vec<String>,
    /// The owner's `KEY=VALUE` environment variables for this game's launches. Values are
    /// never logged.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
    pub play: Option<PlaySettings>,
    #[serde(skip_serializing_if = "PerformanceSettings::is_empty")]
    pub perf: PerformanceSettings,
    pub environment_id: Option<String>,
    pub components: Option<ComponentSettings>,
    /// MyGS-managed Proton version for this game's MyGS prefix (tool_moves.rs). Steam-installed
    /// games never have one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proton: Option<ProtonState>,
    /// The owner's choice to make every player's controller when the game starts; absent,
    /// the host decides from the game's files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reserve_controllers: Option<bool>,
    /// Frames shown per rendered frame by frame generation MyGS does not run (1 to 4).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_generation_multiplier: Option<u32>,
    /// Gamescope runs this game at this whole multiple of the stream rate (1 to 4).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub game_fps_multiple: Option<u32>,
    /// `input.virtual_pad` for this game: `auto`, `xbox` or `dualsense`;
    /// absent is Automatic.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub virtual_pad: Option<String>,
    /// `input.pad_mouse_hold` for this game. Absent follows the host's choice.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pad_mouse_hold: Option<bool>,
    /// What the owner supplied for an extension game (protocol 3 inputs), by input id:
    /// absolute paths its extension accepted.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub inputs: BTreeMap<String, PathBuf>,
    /// The builds MyGS keeps for an extension game (`host_library::game_builds`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub builds: Option<BuildRecord>,
    /// `downloads.automatic_updates` for this game; absent follows the host's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub automatic_updates: Option<bool>,
    /// An extension game's update channel; absent follows the game's first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    /// The version the owner pinned: never updated automatically.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned: Option<String>,
}

/// An extension game's builds in a game location, by build id (`<version>-<8 hex>`). It
/// follows [`ProtonState`]: a new build is a trial until its first launch works, and a failed
/// trial leaves the last good build current.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BuildRecord {
    /// `<location>/<extension>/<game>`, the folder that holds the build folders.
    pub folder: Option<PathBuf>,
    pub current: Option<String>,
    pub previous: Option<String>,
    pub trial: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub kept_after_failure: Vec<String>,
    /// The current build has launched and worked once.
    pub worked: bool,
    /// Builds no longer current, previous or in trial, with when they left (Unix seconds);
    /// storage cleanup removes them after the grace period.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub retired: BTreeMap<String, u64>,
}
impl GameSettings {
    /// The runtime a launch uses: an owner's per-game choice, else the managed Proton record
    /// of the followed family (a running trial's version first), else the shared default. A
    /// game in a shared environment always uses the shared default. Esync and Fsync are
    /// always on; Proton falls back by itself where the kernel lacks them.
    pub fn effective_runtime(&self, root: &Path) -> Result<CompatibilityConfig> {
        let shared = self
            .environment_id
            .as_deref()
            .is_some_and(crate::shared_environment);
        let mut config = match &self.runtime {
            Some(runtime) if !shared => runtime.clone(),
            _ => CompatibilityConfig::load(root)?,
        };
        (config.esync, config.fsync) = (true, true);
        if shared {
            return Ok(config);
        }
        if let Some(family) = self.followed_family(&config)
            && let Some(state) = self
                .proton
                .as_ref()
                .filter(|state| Self::follows(state, Some(family)))
        {
            let path = state
                .trial
                .as_ref()
                .map_or(&state.current, |trial| &trial.to);
            config.default_runner = RunnerKind::Proton;
            config.family = family.id.clone();
            config.version = path.to_str().context("Invalid Proton path")?.into();
        }
        Ok(config)
    }
    /// The family whose managed version record steers this game: an old own "Latest <family>"
    /// (no longer offered), or with no own choice the default's family.
    /// Any other own choice is a pin. `default` is the shared default.
    pub(crate) fn followed_family(&self, default: &CompatibilityConfig) -> Option<&'static Family> {
        match &self.runtime {
            Some(runtime) if runtime.version == "latest" => family_by_id(&runtime.family),
            Some(_) => None,
            None => Some(family_by_id(&default.family).unwrap_or_else(default_family)),
        }
    }
    /// Whether a record belongs to the followed family; an unknown Proton is never followed.
    pub(crate) fn follows(state: &ProtonState, family: Option<&Family>) -> bool {
        family.is_some_and(|family| {
            family_for_folder(&state.current.to_string_lossy())
                .is_some_and(|own| own.id == family.id)
        })
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            [self.frame_generation_multiplier, self.game_fps_multiple]
                .into_iter()
                .flatten()
                .all(|n| (1..=4).contains(&n)),
            "Frame rate multiples must be 1 to 4"
        );
        if let Some(state) = &self.proton {
            ensure!(
                std::iter::once(&state.current)
                    .chain(state.previous.as_ref())
                    .chain(state.trial.as_ref().map(|trial| &trial.to))
                    .all(|path| valid_path(path))
                    && state
                        .trial
                        .as_ref()
                        .is_none_or(|trial| safe_id(&trial.backup))
                    && state.kept_after_failure.len() <= 256
                    && state
                        .notice
                        .as_ref()
                        .is_none_or(|notice| notice.len() <= 512),
                "Invalid Proton state"
            );
        }
        ensure!(
            self.environment_id.as_deref().is_none_or(safe_id),
            "Invalid environment identity"
        );
        if let Some(components) = &self.components {
            components.validate()?;
        }
        if let Some(runtime) = &self.runtime {
            runtime.validate()?;
        }
        if let Some(play) = &self.play {
            play.validate()?;
        }
        ensure!(
            self.extra_args.len() <= 256
                && self
                    .extra_args
                    .iter()
                    .all(|a| a.len() <= 8192 && !a.contains('\0')),
            "Invalid launch arguments"
        );
        ensure!(
            self.env.len() <= 64
                && self.env.iter().all(|entry| {
                    entry.len() <= 4096
                        && mygs_library::settings_registry::environment_entry(entry).is_some()
                }),
            "Invalid environment variables"
        );
        Ok(())
    }
    /// The owner's environment variables as pairs, applied last to a launch.
    pub fn environment(&self) -> Vec<(String, String)> {
        self.env
            .iter()
            .filter_map(|entry| mygs_library::settings_registry::environment_entry(entry))
            .map(|(key, value)| (key.into(), value.into()))
            .collect()
    }
}
/// The family the default's "Latest <family>" follows. A game has no Latest of its
/// own: it follows the default or pins one version.
pub(crate) fn latest_families(root: &Path) -> Result<BTreeSet<String>> {
    let default = CompatibilityConfig::load(root)?;
    Ok((default.version == "latest")
        .then(|| default.family.clone())
        .into_iter()
        .collect())
}
fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => {
            ensure!(
                bytes.len() <= 4 * 1024 * 1024,
                "Compatibility settings too large"
            );
            Ok(Some(
                serde_json::from_slice(&bytes).context("Invalid compatibility settings")?,
            ))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
impl CompatibilityConfig {
    pub fn root_from_home() -> Result<PathBuf> {
        Ok(mygs_library::layout::config(
            mygs_library::home::get()
                .config
                .as_deref()
                .context("HOME is unset")?,
        ))
    }
    pub fn load(root: &Path) -> Result<Self> {
        if let Some(config) = read::<Self>(&root.join("compatibility.json"))? {
            config.validate()?;
            return Ok(config);
        }
        Ok(Self::default())
    }
    pub fn validate(&self) -> Result<()> {
        self.components.validate()?;
        ensure!(
            family_by_id(&self.family).is_some() || OTHER_FAMILIES.contains(&self.family.as_str()),
            "Unknown runtime family"
        );
        ensure!(
            self.default_runner == RunnerKind::Native
                || (self.default_runner == RunnerKind::Wine)
                    == matches!(self.family.as_str(), "wine" | "wine-ge"),
            "Runtime kind and family disagree"
        );
        ensure!(
            self.version == "latest" || valid_path(Path::new(&self.version)),
            "Select Latest installed or an absolute runtime path"
        );
        ensure!(
            self.custom_runner_paths.len() <= 64
                && self.custom_runner_paths.iter().all(|p| valid_path(p)),
            "Invalid custom runtime paths"
        );
        ensure!(
            self.umu_executable.as_ref().is_none_or(|p| valid_path(p)),
            "Invalid UMU path"
        );
        Ok(())
    }
    pub fn save(&self, root: &Path) -> Result<()> {
        self.validate()?;
        let _lock = crate::environment::private_lock(root)?;
        self.save_unlocked(root)
    }
    fn save_unlocked(&self, root: &Path) -> Result<()> {
        private_dir(root)?;
        atomic(
            &root.join("compatibility.json"),
            &serde_json::to_vec_pretty(self)?,
        )
    }
    pub fn catalogue(&self) -> Result<Vec<Runner>> {
        let home = mygs_library::home::get()
            .home
            .clone()
            .context("HOME is unset")?;
        let manager = RuntimeManager::from_home()?;
        self.catalogue_at(
            &home,
            &manager,
            &std::env::var_os("PATH").unwrap_or_default(),
        )
    }
    pub fn catalogue_at(
        &self,
        home: &Path,
        manager: &RuntimeManager,
        search: &std::ffi::OsStr,
    ) -> Result<Vec<Runner>> {
        let mut result = vec![];
        let mut seen = BTreeSet::new();
        for item in manager.installed()? {
            let kind = match item.kind.as_str() {
                "wine" => RunnerKind::Wine,
                kind if crate::is_proton_kind(kind) => RunnerKind::Proton,
                _ => continue,
            };
            add(
                &mut result,
                &mut seen,
                item.executable,
                kind,
                Some((item.id, item.version)),
            );
        }
        let mut steam_roots = vec![
            home.join(".steam/steam"),
            home.join(".local/share/Steam"),
            home.join(".var/app/com.valvesoftware.Steam/data/Steam"),
        ];
        for root in steam_roots.clone() {
            steam_roots.extend(steam_library_paths(
                &root.join("steamapps/libraryfolders.vdf"),
            ));
        }
        for root in steam_roots {
            for tools in [
                root.join("compatibilitytools.d"),
                root.join("steamapps/common"),
            ] {
                if let Ok(entries) = fs::read_dir(tools) {
                    for entry in entries.take(512).flatten() {
                        add(
                            &mut result,
                            &mut seen,
                            entry.path().join("proton"),
                            RunnerKind::Proton,
                            None,
                        );
                    }
                }
            }
        }
        for dir in std::env::split_paths(search).filter(|p| p.is_absolute()) {
            for name in ["wine", "wine64"] {
                add(
                    &mut result,
                    &mut seen,
                    dir.join(name),
                    RunnerKind::Wine,
                    None,
                );
            }
        }
        for path in &self.custom_runner_paths {
            let path = if path.is_dir() {
                if path.join("proton").is_file() {
                    path.join("proton")
                } else {
                    path.join("bin/wine")
                }
            } else {
                path.clone()
            };
            let kind = if path.file_name().is_some_and(|n| n == "proton") {
                RunnerKind::Proton
            } else {
                RunnerKind::Wine
            };
            add(&mut result, &mut seen, path, kind, None);
        }
        Ok(result)
    }
    pub fn resolve(&self, catalogue: &[Runner]) -> Result<Option<Runner>> {
        self.validate()?;
        if self.default_runner == RunnerKind::Native {
            return Ok(None);
        }
        if self.version != "latest" {
            let path = Path::new(&self.version);
            if !executable(path) {
                return Err(
                    anyhow::Error::msg(ToolMissing).context("Pinned runtime is not installed")
                );
            }
            if let Some(r) = catalogue.iter().find(|r| r.path == path) {
                ensure!(
                    r.kind == self.default_runner && same_family(&r.family, &self.family),
                    "Pinned runtime family disagrees"
                );
                return Ok(Some(r.clone()));
            }
            let mut found = vec![];
            add(
                &mut found,
                &mut BTreeSet::new(),
                path.into(),
                self.default_runner,
                None,
            );
            let runner = found
                .pop()
                .context(ToolMissing)
                .context("Pinned runtime is not installed")?;
            ensure!(
                same_family(&runner.family, &self.family),
                "Pinned runtime family disagrees"
            );
            return Ok(Some(runner));
        }
        catalogue
            .iter()
            .filter(|r| r.kind == self.default_runner && r.family == self.family)
            .max_by(|a, b| {
                version_key(&a.version)
                    .cmp(&version_key(&b.version))
                    .then_with(|| a.version.cmp(&b.version))
                    .then_with(|| {
                        (a.path.file_name().is_some_and(|name| name == "wine"))
                            .cmp(&b.path.file_name().is_some_and(|name| name == "wine"))
                    })
                    .then_with(|| a.path.cmp(&b.path))
            })
            .cloned()
            .map(Some)
            .context(ToolMissing)
            .context("No installed runtime in the selected family")
    }
}
// Read only quoted path entries from Steam's bounded KeyValues catalogue. This
// supports modern path objects and legacy numeric path pairs without a crate cycle.
fn steam_library_paths(file: &Path) -> Vec<PathBuf> {
    let Ok(file) = fs::File::open(file) else {
        return vec![];
    };
    let mut bytes = vec![];
    if file.take(1024 * 1024 + 1).read_to_end(&mut bytes).is_err() || bytes.len() > 1024 * 1024 {
        return vec![];
    }
    let text = String::from_utf8_lossy(&bytes);
    let Ok(tokens) = crate::support_runtime::key_values(&text) else {
        return vec![];
    };
    let quoted: Vec<_> = tokens.into_iter().filter(|token| token.1).collect();
    quoted
        .windows(2)
        .filter(|pair| pair[0].0 == "path" || pair[0].0.bytes().all(|b| b.is_ascii_digit()))
        .map(|pair| PathBuf::from(&pair[1].0))
        .filter(|path| valid_path(path))
        .collect()
}
fn valid_path(path: &Path) -> bool {
    path.is_absolute() && !path.as_os_str().as_encoded_bytes().contains(&0)
}
fn executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}
/// A version's numbers in order, so GE-Proton10-3 sorts above GE-Proton9-27.
pub fn version_key(version: &str) -> Vec<u64> {
    version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|v| !v.is_empty())
        .map(|v| v.parse().unwrap_or(0))
        .collect()
}
fn wine_version(path: &Path) -> Option<String> {
    use std::io::{Read, Seek};
    use std::os::unix::fs::MetadataExt;
    type Identity = (PathBuf, u64, u64, u64, i64, i64);
    // A probe that ran out of time says nothing about this Wine: it is asked again later, not
    // at every catalogue read.
    const RETRY: std::time::Duration =
        std::time::Duration::from_secs(if cfg!(test) { 0 } else { 10 });
    type Answer = (Option<String>, Option<std::time::Instant>);
    static CACHE: OnceLock<Mutex<BTreeMap<Identity, Answer>>> = OnceLock::new();
    let meta = path.metadata().ok()?;
    let key = (
        path.canonicalize().ok()?,
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec(),
    );
    let cache = CACHE.get_or_init(Default::default);
    if let Some((found, late)) = cache.lock().ok()?.get(&key)
        && late.is_none_or(|at| at.elapsed() < RETRY)
    {
        return found.clone();
    }
    let late = std::cell::Cell::new(None);
    let probe = (|| -> Option<String> {
        let workspace = tempfile::tempdir().ok()?;
        let mut output = tempfile::tempfile().ok()?;
        let mut command = Command::new(path);
        command
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(output.try_clone().ok()?)
            .stderr(Stdio::null())
            .process_group(0)
            .env("WINEPREFIX", workspace.path().join("prefix"))
            .env("WINEDEBUG", "-all")
            .env("XDG_CONFIG_HOME", workspace.path().join("config"))
            .env("XDG_DATA_HOME", workspace.path().join("data"))
            .env("XDG_CACHE_HOME", workspace.path().join("cache"))
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY");
        let parent = unsafe { libc::getpid() };
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0
                    || libc::getppid() != parent
                {
                    return Err(std::io::Error::other("Version probe owner exited"));
                }
                Ok(())
            });
        }
        let mut child = command.spawn().ok()?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(750);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {}
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
            let talks = output.metadata().is_ok_and(|meta| meta.len() > 1024);
            if talks || std::time::Instant::now() >= deadline {
                late.set((!talks).then(std::time::Instant::now));
                // The unreaped leader reserves this group id until wait below.
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.wait();
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        if !status.success() {
            return None;
        }
        output.rewind().ok()?;
        let mut bytes = vec![];
        output.take(1025).read_to_end(&mut bytes).ok()?;
        if bytes.len() > 1024 {
            return None;
        }
        let text = std::str::from_utf8(&bytes).ok()?;
        let version = text
            .trim()
            .strip_prefix("wine-")?
            .split_whitespace()
            .next()?;
        if version.len() > 128
            || !version.starts_with(|c: char| c.is_ascii_digit())
            || !version
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            return None;
        }
        Some(version.into())
    })();
    if let Ok(mut values) = cache.lock() {
        values.insert(key, (probe.clone(), late.get()));
        while values.len() > 256 {
            values.pop_first();
        }
    }
    probe
}
fn add(
    out: &mut Vec<Runner>,
    seen: &mut BTreeSet<PathBuf>,
    path: PathBuf,
    kind: RunnerKind,
    managed: Option<(String, String)>,
) {
    if !executable(&path) {
        return;
    }
    if !seen.insert(path.canonicalize().unwrap_or_else(|_| path.clone())) {
        return;
    }
    let name = path
        .parent()
        .and_then(|p| {
            if p.file_name().is_some_and(|n| n == "bin") {
                p.parent()
            } else {
                Some(p)
            }
        })
        .and_then(Path::file_name)
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let family = if kind == RunnerKind::Wine {
        if managed.is_some()
            || name.to_ascii_lowercase().contains("wine-ge")
            || name.to_ascii_lowercase().contains("wine-lutris-ge")
        {
            "wine-ge"
        } else {
            "wine"
        }
    } else {
        // A managed tool's id is `<kind>-<version>` (the longest kind wins); any other Proton
        // is named by its folders, and one no family claims is unknown (`proton`).
        managed
            .as_ref()
            .and_then(|(id, _)| {
                families()
                    .iter()
                    .filter(|f| id.starts_with(&format!("{}-", f.kind)))
                    .max_by_key(|f| f.kind.len())
            })
            .or_else(|| family_for_folder(&path.to_string_lossy()))
            .map_or("proton", |f| f.id.as_str())
    };
    let version = managed.as_ref().map(|(_, v)| v.clone()).unwrap_or_else(|| {
        if kind == RunnerKind::Wine {
            wine_version(&path).unwrap_or_else(|| {
                if name.to_ascii_lowercase().contains("wine")
                    && name.bytes().any(|c| c.is_ascii_digit())
                {
                    name.clone()
                } else {
                    "unknown".into()
                }
            })
        } else {
            name.clone()
        }
    });
    let name = if kind == RunnerKind::Wine && matches!(name.as_str(), "usr" | "local" | "bin" | "")
    {
        "Wine".into()
    } else {
        name
    };
    out.push(Runner {
        name,
        path,
        kind,
        family: family.into(),
        version,
        managed: managed.is_some(),
        id: managed.map(|(id, _)| id),
    });
}
pub(crate) fn valid_game(id: &str) -> Result<()> {
    ensure!(
        id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid library game ID"
    );
    Ok(())
}
/// Atomically update only fields owned by a provider without replaying its old snapshot.
pub fn update_compatibility_config(
    root: &Path,
    edit: impl FnOnce(&mut CompatibilityConfig) -> Result<()>,
) -> Result<CompatibilityConfig> {
    let _lock = crate::environment::private_lock(root)?;
    let mut current = CompatibilityConfig::load(root)?;
    edit(&mut current)?;
    current.validate()?;
    current.save_unlocked(root)?;
    Ok(current)
}
/// Widened to every family on 1 December
/// 2026: the default for new games. `value` is a [`default_runtime_value`]: `latest`
/// (Automatic), `latest:<family id>` (the newest installed of that family) or the path of any
/// installed Proton. "Games that already work keep
/// their own version": before the default changes, every game in `games` (the caller's
/// installed MyGS-managed non-Steam games) that has no own choice but a recorded version it
/// ran on (`GameSettings.proton`, written once a launch on a managed Proton worked) is pinned to that
/// version, so it no longer moves with the default or automatic updates. A game with its own
/// choice keeps it; a game with no record follows the new default. Nothing is pinned while
/// the current default does not resolve (removed outside MyGS), and never to a version that is
/// no longer installed. Returns the games that were pinned.
pub fn pin_then_set_default(root: &Path, games: &[String], value: &str) -> Result<Vec<String>> {
    let catalogue = CompatibilityConfig::load(root)?.catalogue()?;
    pin_then_set_default_in(root, games, value, &catalogue)
}
pub fn pin_then_set_default_in(
    root: &Path,
    games: &[String],
    value: &str,
    catalogue: &[Runner],
) -> Result<Vec<String>> {
    for id in games {
        valid_game(id)?;
    }
    let installed = |path: &Path| {
        catalogue
            .iter()
            .find(|runner| runner.path == path && runner.kind == RunnerKind::Proton)
    };
    let (family, version) = match value.strip_prefix("latest:") {
        _ if value == "latest" => (automatic_family().id.clone(), value),
        Some(id) => (
            family_by_id(id)
                .context("Choose a Proton family")?
                .id
                .clone(),
            "latest",
        ),
        None => (
            installed(Path::new(value))
                .context("Choose an installed Proton version")?
                .family
                .clone(),
            value,
        ),
    };
    let _lock = crate::environment::private_lock(root)?;
    let global = CompatibilityConfig::load(root)?;
    let next = CompatibilityConfig {
        default_runner: RunnerKind::Proton,
        family,
        version: version.into(),
        ..global.clone()
    };
    if (
        global.default_runner,
        global.family.as_str(),
        global.version.as_str(),
    ) == (next.default_runner, next.family.as_str(), version)
    {
        return Ok(vec![]);
    }
    let resolves = matches!(global.resolve(catalogue), Ok(Some(_)));
    let mut all: BTreeMap<String, GameSettings> =
        read(&root.join("compatibility-games.json"))?.unwrap_or_default();
    let mut pinned = vec![];
    for id in games.iter().filter(|_| resolves) {
        let Some(settings) = all.get_mut(id) else {
            continue;
        };
        // A running trial finishes through tool_moves first; it is not pinned mid-way.
        let Some(state) = settings
            .proton
            .as_ref()
            .filter(|state| state.trial.is_none() && settings.runtime.is_none())
        else {
            continue;
        };
        let Some(runner) = installed(&state.current) else {
            continue;
        };
        settings.runtime = Some(CompatibilityConfig {
            default_runner: RunnerKind::Proton,
            family: runner.family.clone(),
            version: state
                .current
                .to_str()
                .context("Invalid Proton path")?
                .into(),
            ..global.clone()
        });
        pinned.push(id.clone());
    }
    private_dir(root)?;
    // The per-game pins are durable before the default changes; a crash in between leaves
    // the old default with the games already pinned, and repeating the change is safe.
    if !pinned.is_empty() {
        atomic(
            &root.join("compatibility-games.json"),
            &serde_json::to_vec_pretty(&all)?,
        )?;
    }
    next.validate()?;
    next.save_unlocked(root)?;
    Ok(pinned)
}
/// Every game's settings as stored, for a caller that already holds the settings lock.
pub(crate) fn game_settings_unlocked(root: &Path) -> Result<BTreeMap<String, GameSettings>> {
    Ok(read(&root.join("compatibility-games.json"))?.unwrap_or_default())
}
pub fn all_game_settings(root: &Path) -> Result<BTreeMap<String, GameSettings>> {
    let _lock = crate::environment::private_lock(root)?;
    let all: BTreeMap<String, GameSettings> =
        read(&root.join("compatibility-games.json"))?.unwrap_or_default();
    for (id, settings) in &all {
        valid_game(id)?;
        settings.validate()?;
    }
    Ok(all)
}
pub fn game_settings(root: &Path, id: &str) -> Result<GameSettings> {
    valid_game(id)?;
    Ok(all_game_settings(root)?.remove(id).unwrap_or_default())
}
/// Serialize partial provider updates with settings UI writes, preserving other games.
pub fn update_game_settings(
    root: &Path,
    id: &str,
    change: impl FnOnce(&mut GameSettings) -> Result<()>,
) -> Result<GameSettings> {
    valid_game(id)?;
    let _lock = crate::environment::private_lock(root)?;
    let mut all: BTreeMap<String, GameSettings> =
        read(&root.join("compatibility-games.json"))?.unwrap_or_default();
    let settings = all.entry(id.into()).or_default();
    change(settings)?;
    settings.validate()?;
    let updated = settings.clone();
    atomic(
        &root.join("compatibility-games.json"),
        &serde_json::to_vec_pretty(&all)?,
    )?;
    Ok(updated)
}
pub fn save_game_settings(root: &Path, id: &str, settings: &GameSettings) -> Result<()> {
    update_game_settings(root, id, |current| {
        *current = settings.clone();
        Ok(())
    })
    .map(|_| ())
}

/// Check the effective Latest installed selection when guarding managed removal.
pub(crate) fn references_selected(
    value: &Value,
    manager: &RuntimeManager,
    path: &Path,
) -> Result<bool> {
    if value.get("defaultRunner").is_some() && value.get("version").is_some() {
        let config: CompatibilityConfig = serde_json::from_value(value.clone())?;
        config.validate()?;
        if config.version == "latest" && config.default_runner != RunnerKind::Native {
            let home = mygs_library::home::get().home.clone().unwrap_or_default();
            let tools = config.catalogue_at(
                &home,
                manager,
                &std::env::var_os("PATH").unwrap_or_default(),
            )?;
            if let Ok(Some(selected)) = config.resolve(&tools)
                && selected.path.starts_with(path)
            {
                return Ok(true);
            }
        }
    }
    match value {
        Value::Object(values) => {
            for child in values.values() {
                if references_selected(child, manager, path)? {
                    return Ok(true);
                }
            }
        }
        Value::Array(values) => {
            for child in values {
                if references_selected(child, manager, path)? {
                    return Ok(true);
                }
            }
        }
        _ => {}
    }
    Ok(false)
}

/// In the cause chain of an error whose selected compatibility tool is not on disk, so a
/// caller can give it a typed refusal without matching wording.
#[derive(Debug)]
pub struct ToolMissing;

impl std::fmt::Display for ToolMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Compatibility tool missing")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wine_too_slow_to_answer_once_is_asked_again() {
        let temp = tempfile::tempdir().unwrap();
        let slow = temp.path().join("slow");
        fs::write(&slow, "").unwrap();
        let wine = temp.path().join("wine");
        let script = format!(
            "#!/bin/sh\n[ -e '{}' ] && sleep 5\necho wine-9.1\n",
            slow.display()
        );
        fs::write(&wine, script).unwrap();
        fs::set_permissions(&wine, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(wine_version(&wine), None);
        fs::remove_file(&slow).unwrap();
        assert_eq!(wine_version(&wine).as_deref(), Some("9.1"));
    }
    /// The missing-launcher answer is gone; a file that still has it reads, and the
    /// value is dropped at the next save.
    #[test]
    fn an_old_launcher_own_copy_still_reads() {
        let old: GameSettings =
            serde_json::from_value(serde_json::json!({"launcherOwnCopy": true})).unwrap();
        assert!(
            serde_json::to_value(old)
                .unwrap()
                .get("launcherOwnCopy")
                .is_none()
        );
    }

    /// Run before and after, and Controllers per game, are gone: a file an
    /// older build wrote still reads, and the values are dropped at the next save.
    #[test]
    fn removed_settings_in_older_files_are_ignored() {
        use serde_json::json;

        let host: CompatibilityConfig = serde_json::from_value(json!({
            "maxControllers": 16, "runBefore": ["/bin/true"], "runAfter": ["/bin/true"],
            "streamNotices": false, "padMouseHold": true,
        }))
        .unwrap();
        assert_eq!(host.stream_notices, Some(false));
        assert_eq!(host.pad_mouse_hold, Some(true));
        let saved = serde_json::to_value(&host).unwrap();
        assert!(saved.get("maxControllers").is_none() && saved.get("runBefore").is_none());
        let game: GameSettings = serde_json::from_value(json!({
            "runBefore": ["/bin/true"], "runAfter": [], "reserveControllers": true,
        }))
        .unwrap();
        assert_eq!(game.reserve_controllers, Some(true));
        assert!(
            serde_json::to_value(&game)
                .unwrap()
                .get("runBefore")
                .is_none()
        );
    }

    #[test]
    fn standard_play_settings_validate_refresh_and_vrr() {
        use serde_json::json;

        let play = json!({"refreshRate": 144, "vrr": false});
        let settings: PlaySettings = serde_json::from_value(play.clone()).unwrap();
        settings.validate().unwrap();
        assert_eq!(serde_json::to_value(settings).unwrap(), play);
        for refresh_rate in [20, 400] {
            let invalid: PlaySettings =
                serde_json::from_value(json!({"refreshRate": refresh_rate})).unwrap();
            assert!(invalid.validate().is_err(), "{refresh_rate}");
        }
        assert!(
            serde_json::to_value(GameSettings::default())
                .unwrap()
                .get("perf")
                .is_none()
        );
    }
    fn tool(dir: &Path, name: &str) -> PathBuf {
        let p = dir.join(name).join("proton");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, "fixture").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        p
    }
    #[test]
    fn provider_config_patch_rejects_invalid_edits_without_publishing_them() {
        let root = tempfile::tempdir().unwrap();
        CompatibilityConfig::default().save(root.path()).unwrap();
        assert!(
            update_compatibility_config(root.path(), |config| {
                config.family = "invalid-family".into();
                Ok(())
            })
            .is_err()
        );
        assert_eq!(
            CompatibilityConfig::load(root.path()).unwrap().family,
            default_family().id
        );
    }
    #[test]
    fn environment_variables_are_stored_checked_and_paired() {
        let dir = tempfile::tempdir().unwrap();
        let id = "c3".repeat(32);
        let settings = GameSettings {
            env: vec!["DXVK_HUD=fps".into(), "WINEDLLOVERRIDES=d3d9=n,b".into()],
            ..Default::default()
        };
        save_game_settings(dir.path(), &id, &settings).unwrap();
        let file: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.path().join("compatibility-games.json")).unwrap())
                .unwrap();
        assert_eq!(file[&id]["env"][1], "WINEDLLOVERRIDES=d3d9=n,b");
        assert_eq!(
            game_settings(dir.path(), &id).unwrap().environment(),
            vec![
                ("DXVK_HUD".to_string(), "fps".to_string()),
                ("WINEDLLOVERRIDES".to_string(), "d3d9=n,b".to_string())
            ]
        );
        for bad in ["lower=1", "NOEQUALS", "A=b\0c"] {
            let settings = GameSettings {
                env: vec![bad.into()],
                ..Default::default()
            };
            assert!(settings.validate().is_err(), "{bad}");
        }
        // Games without variables keep their file shape.
        save_game_settings(dir.path(), &id, &GameSettings::default()).unwrap();
        let file: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.path().join("compatibility-games.json")).unwrap())
                .unwrap();
        assert!(file[&id].get("env").is_none());
    }
    #[test]
    fn concurrent_provider_updates_preserve_other_games_and_fields() {
        let dir = tempfile::tempdir().unwrap();
        let id = "a1".repeat(32);
        save_game_settings(
            dir.path(),
            &id,
            &GameSettings {
                extra_args: vec!["--existing".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        std::thread::scope(|scope| {
            for index in 0..8 {
                let barrier = barrier.clone();
                let root = dir.path();
                let id = id.clone();
                scope.spawn(move || {
                    barrier.wait();
                    update_game_settings(root, &id, |settings| {
                        settings.extra_args.push(format!("--{index}"));
                        Ok(())
                    })
                    .unwrap();
                });
            }
        });
        assert_eq!(game_settings(dir.path(), &id).unwrap().extra_args.len(), 9);
        assert_eq!(
            game_settings(dir.path(), &id).unwrap().extra_args[0],
            "--existing"
        );
    }
    #[test]
    fn effective_runtime_follows_the_managed_version_and_keeps_esync_and_fsync_on() {
        let dir = tempfile::tempdir().unwrap();
        CompatibilityConfig {
            family: "ge-proton".into(),
            esync: false,
            fsync: false,
            ..Default::default()
        }
        .save(dir.path())
        .unwrap();
        let mut settings = GameSettings::default();
        let shared = settings.effective_runtime(dir.path()).unwrap();
        assert_eq!(shared.version, "latest");
        assert!(shared.esync && shared.fsync);
        settings.proton = Some(ProtonState {
            current: "/t/proton-GE-Proton10-25/proton".into(),
            trial: Some(Trial {
                to: "/t/proton-GE-Proton10-26/proton".into(),
                backup: "w-1".into(),
                started: 1,
                launches: 0,
            }),
            ..Default::default()
        });
        let trial = settings.effective_runtime(dir.path()).unwrap();
        assert_eq!(trial.version, "/t/proton-GE-Proton10-26/proton");
        assert_eq!(
            (trial.default_runner, trial.family.as_str()),
            (RunnerKind::Proton, "ge-proton")
        );
        // An own "Latest <family>" follows the record like Automatic does; an own version
        // or a Proton no family claims is a pin.
        settings.runtime = Some(CompatibilityConfig {
            family: "ge-proton".into(),
            esync: false,
            ..Default::default()
        });
        let latest = settings.effective_runtime(dir.path()).unwrap();
        assert_eq!(latest.version, "/t/proton-GE-Proton10-26/proton");
        assert!(latest.esync);
        for (family, version) in [
            ("ge-proton", "/t/proton-GE-Proton10-24/proton"),
            ("proton", "latest"),
        ] {
            settings.runtime = Some(CompatibilityConfig {
                family: family.into(),
                version: version.into(),
                ..Default::default()
            });
            assert_eq!(
                settings.effective_runtime(dir.path()).unwrap().version,
                version
            );
        }
        settings.runtime = None;
        settings.proton.as_mut().unwrap().current = "/t/Proton 9.0/proton".into();
        settings.proton.as_mut().unwrap().trial = None;
        assert_eq!(
            settings.effective_runtime(dir.path()).unwrap().version,
            "latest"
        );
    }
    #[test]
    fn a_shared_environment_game_uses_the_default_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let default = CompatibilityConfig {
            family: "proton-cachyos".into(),
            version: "latest".into(),
            ..Default::default()
        };
        default.save(root).unwrap();
        let settings = GameSettings {
            runtime: Some(CompatibilityConfig {
                family: "ge-proton".into(),
                version: "/t/proton-GE-Proton10-24/proton".into(),
                ..Default::default()
            }),
            environment_id: Some("ext-ubisoft-connect".into()),
            proton: Some(ProtonState {
                current: "/t/proton-cachyos-11.0-20261015-slr/proton".into(),
                worked: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let got = settings.effective_runtime(root).unwrap();
        assert_eq!((got.family, got.version), (default.family, default.version));
        assert!(got.esync && got.fsync);
    }
    #[test]
    fn proton_cachyos_is_its_own_family_by_install_kind() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let manager = RuntimeManager::new(root.join("managed"));
        let install = |kind: &str, version: &str, folder: &str| {
            let id = format!("{kind}-{version}");
            let executable = manager.root().join(&id).join(folder).join("proton");
            fs::create_dir_all(executable.parent().unwrap()).unwrap();
            fs::write(&executable, "fixture, never execute").unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
            let record =
                json!({"id": id, "kind": kind, "version": version, "executable": executable});
            fs::write(
                manager.root().join(&id).join("mygs-runtime.json"),
                record.to_string(),
            )
            .unwrap();
            executable
        };
        let ge = install("proton", "GE-Proton10-25", "GE-Proton10-25");
        let cachyos = install(
            "proton-cachyos",
            "cachyos-11.0-20261015-slr",
            "proton-cachyos-11.0-20261015-slr-x86_64_v3",
        );
        let list = catalogue(root, &CompatibilityConfig::default());
        let family = |path: &Path| {
            let runner = list.iter().find(|r| r.path == path).unwrap();
            assert_eq!(runner.kind, RunnerKind::Proton);
            runner.family.clone()
        };
        assert_eq!(family(&ge), "ge-proton");
        assert_eq!(family(&cachyos), "proton-cachyos");
        let chosen = CompatibilityConfig {
            family: "proton-cachyos".into(),
            ..Default::default()
        };
        chosen.validate().unwrap();
        assert_eq!(chosen.resolve(&list).unwrap().unwrap().path, cachyos);
        assert_eq!(
            CompatibilityConfig {
                family: "ge-proton".into(),
                ..Default::default()
            }
            .resolve(&list)
            .unwrap()
            .unwrap()
            .path,
            ge
        );
        // A game set to Proton-CachyOS (newest) keeps the CachyOS version it last worked on.
        CompatibilityConfig::default().save(root).unwrap();
        let mut settings = GameSettings {
            runtime: Some(chosen),
            proton: Some(ProtonState {
                current: cachyos.clone(),
                worked: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let effective = settings.effective_runtime(root).unwrap();
        assert_eq!(
            (effective.family.as_str(), Path::new(&effective.version)),
            ("proton-cachyos", cachyos.as_path())
        );
        // A GE-Proton record never steers a game set to Proton-CachyOS.
        settings.proton.as_mut().unwrap().current = ge;
        assert_eq!(settings.effective_runtime(root).unwrap().version, "latest");
    }
    fn catalogue(root: &Path, config: &CompatibilityConfig) -> Vec<Runner> {
        config
            .catalogue_at(
                root,
                &RuntimeManager::new(root.join("managed")),
                std::ffi::OsStr::new(""),
            )
            .unwrap()
    }
    #[test]
    fn changing_the_default_pins_only_games_with_a_recorded_version() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let nine = tool(root, "GE-Proton9-9");
        let ten = tool(root, "GE-Proton10-2");
        let shared = CompatibilityConfig {
            family: "ge-proton".into(),
            custom_runner_paths: vec![nine.clone(), ten.clone()],
            umu_executable: Some("/opt/umu-run".into()),
            ..Default::default()
        };
        shared.save(root).unwrap();
        let list = catalogue(root, &shared);
        let id = |n: &str| n.repeat(32);
        let (a, b, c, d, e, t) = (id("a1"), id("b2"), id("c3"), id("d4"), id("e5"), id("f6"));
        let record = |current: &Path| ProtonState {
            current: current.to_path_buf(),
            worked: true,
            ..Default::default()
        };
        // a: no choice and no record (never ran): follows the new default.
        update_game_settings(root, &a, |s| {
            s.extra_args = vec!["--a".into()];
            Ok(())
        })
        .unwrap();
        // b: its own choice, kept as it is.
        let own = CompatibilityConfig {
            version: ten.to_string_lossy().into(),
            ..Default::default()
        };
        update_game_settings(root, &b, |s| {
            s.runtime = Some(own.clone());
            s.proton = Some(record(&nine));
            Ok(())
        })
        .unwrap();
        // c: ran on 9-9 (recorded): pinned to it. d: the same, but not in the caller's list
        // (a Steam game). e: its recorded version is gone. t: in the middle of a trial.
        for (game, current) in [(&c, &nine), (&d, &nine), (&e, &root.join("gone/proton"))] {
            update_game_settings(root, game, |s| {
                s.proton = Some(record(current));
                Ok(())
            })
            .unwrap();
        }
        update_game_settings(root, &t, |s| {
            s.proton = Some(ProtonState {
                trial: Some(Trial {
                    to: ten.clone(),
                    backup: "w-1".into(),
                    started: 1,
                    launches: 0,
                }),
                ..record(&nine)
            });
            Ok(())
        })
        .unwrap();
        let games = [a.clone(), b.clone(), c.clone(), e.clone(), t.clone()];
        let ten_text = ten.to_string_lossy().into_owned();
        let nine_text = nine.to_string_lossy().into_owned();
        let moved = pin_then_set_default_in(root, &games, &nine_text, &list).unwrap();
        assert_eq!(moved, std::slice::from_ref(&c));
        let settings = |id: &str| game_settings(root, id).unwrap();
        let pin = settings(&c).runtime.unwrap();
        assert_eq!(
            (pin.version.as_str(), pin.family.as_str()),
            (nine_text.as_str(), "ge-proton")
        );
        assert_eq!(pin.umu_executable, shared.umu_executable);
        assert!(settings(&a).runtime.is_none());
        assert_eq!(settings(&a).extra_args, ["--a"]);
        assert_eq!(settings(&b).runtime.unwrap().version, ten_text);
        for game in [&d, &e, &t] {
            assert!(settings(game).runtime.is_none());
        }
        let global = CompatibilityConfig::load(root).unwrap();
        assert_eq!(global.version, nine_text);
        assert_eq!(global.umu_executable, shared.umu_executable);
        assert_eq!(global.custom_runner_paths, shared.custom_runner_paths);
        // The same choice again changes nothing.
        assert!(
            pin_then_set_default_in(root, &games, &nine_text, &list)
                .unwrap()
                .is_empty()
        );
        // A game added since, with no record, follows "latest" again.
        let f = id("17");
        assert!(
            pin_then_set_default_in(root, std::slice::from_ref(&f), "latest", &list)
                .unwrap()
                .is_empty()
        );
        assert!(settings(&f).runtime.is_none());
        assert_eq!(CompatibilityConfig::load(root).unwrap().version, "latest");
    }
    #[test]
    fn a_default_that_no_longer_resolves_pins_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let nine = tool(root, "GE-Proton9-9");
        let ten = tool(root, "GE-Proton10-2");
        let shared = CompatibilityConfig {
            custom_runner_paths: vec![nine.clone(), ten.clone()],
            version: nine.to_string_lossy().into(),
            ..Default::default()
        };
        shared.save(root).unwrap();
        let list = catalogue(root, &shared);
        let game = "a1".repeat(32);
        update_game_settings(root, &game, |s| {
            s.proton = Some(ProtonState {
                current: ten.clone(),
                worked: true,
                ..Default::default()
            });
            Ok(())
        })
        .unwrap();
        // The pinned default was removed outside MyGS.
        fs::remove_dir_all(nine.parent().unwrap()).unwrap();
        let list: Vec<Runner> = list.into_iter().filter(|r| r.path != nine).collect();
        assert!(
            pin_then_set_default_in(root, std::slice::from_ref(&game), "latest", &list)
                .unwrap()
                .is_empty()
        );
        assert!(game_settings(root, &game).unwrap().runtime.is_none());
        assert_eq!(CompatibilityConfig::load(root).unwrap().version, "latest");
    }
    #[test]
    fn the_default_is_latest_of_any_family_or_any_installed_proton() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let other = tool(root, "Proton99");
        let missing = root.join("GE-Proton1-1/proton");
        let shared = CompatibilityConfig {
            custom_runner_paths: vec![other.clone()],
            ..Default::default()
        };
        shared.save(root).unwrap();
        let list = catalogue(root, &shared);
        let game = ["a1".repeat(32)];
        for value in [
            missing.to_string_lossy().into_owned(),
            "latest:nope".into(),
            "latest:proton".into(),
        ] {
            assert!(pin_then_set_default_in(root, &game, &value, &list).is_err());
        }
        assert!(pin_then_set_default_in(root, &["../x".into()], "latest", &list).is_err());
        assert_eq!(CompatibilityConfig::load(root).unwrap().version, "latest");
        let value_now = || default_runtime_value(&CompatibilityConfig::load(root).unwrap());
        assert_eq!(value_now(), format!("latest:{}", default_family().id));
        for family in families() {
            let value = format!("latest:{}", family.id);
            pin_then_set_default_in(root, &game, &value, &list).unwrap();
            let saved = CompatibilityConfig::load(root).unwrap();
            assert_eq!(
                (saved.family.as_str(), saved.version.as_str()),
                (family.id.as_str(), "latest")
            );
            assert_eq!(value_now(), value);
        }
        // Any installed Proton, also one no family claims, keeps its own family.
        let other = other.to_string_lossy();
        pin_then_set_default_in(root, &game, &other, &list).unwrap();
        let saved = CompatibilityConfig::load(root).unwrap();
        assert_eq!(
            (saved.family.as_str(), saved.version.as_str()),
            ("proton", &*other)
        );
        assert_eq!(value_now(), other);
        pin_then_set_default_in(root, &game, "latest", &list).unwrap();
        assert_eq!(
            CompatibilityConfig::load(root).unwrap().family,
            automatic_family().id
        );
    }
    #[test]
    fn latest_is_semantic_installed_and_family_scoped_and_pin_stays_fixed() {
        let d = tempfile::tempdir().unwrap();
        let nine = tool(d.path(), "GE-Proton9-9");
        let ten = tool(d.path(), "GE-Proton10-2");
        let other = tool(d.path(), "Proton99");
        let mut c = CompatibilityConfig {
            default_runner: RunnerKind::Proton,
            family: "ge-proton".into(),
            custom_runner_paths: vec![nine.clone(), ten.clone(), other],
            ..Default::default()
        };
        let list = c
            .catalogue_at(
                d.path(),
                &RuntimeManager::new(d.path().join("managed")),
                std::ffi::OsStr::new(""),
            )
            .unwrap();
        assert_eq!(c.resolve(&list).unwrap().unwrap().path, ten);
        c.version = nine.to_string_lossy().into_owned();
        assert_eq!(c.resolve(&list).unwrap().unwrap().path, nine);
        c.family = "proton-cachyos".into();
        assert!(c.resolve(&list).is_err());
    }
    #[test]
    fn a_pin_saved_as_unknown_proton_resolves_once_a_family_claims_its_folder() {
        let d = tempfile::tempdir().unwrap();
        let wineland = tool(d.path(), "proton-wineland-11.0-20261127-x86_64");
        let c = CompatibilityConfig {
            default_runner: RunnerKind::Proton,
            family: "proton".into(),
            version: wineland.to_string_lossy().into_owned(),
            custom_runner_paths: vec![wineland.clone()],
            ..Default::default()
        };
        let list = c
            .catalogue_at(
                d.path(),
                &RuntimeManager::new(d.path().join("managed")),
                std::ffi::OsStr::new(""),
            )
            .unwrap();
        let runner = c.resolve(&list).unwrap().unwrap();
        assert_eq!(
            (runner.path, runner.family.as_str()),
            (wineland.clone(), "proton-wineland")
        );
        assert_eq!(c.resolve(&[]).unwrap().unwrap().path, wineland);
    }
    #[test]
    fn catalogue_finds_proton_in_additional_steam_libraries() {
        let dir = tempfile::tempdir().unwrap();
        let steam = dir.path().join(".local/share/Steam/steamapps");
        fs::create_dir_all(&steam).unwrap();
        let extra = dir.path().join("library with spaces");
        let tool = tool(&extra.join("steamapps/common"), "Proton10");
        fs::write(
            steam.join("libraryfolders.vdf"),
            format!(
                r#""libraryfolders" {{ "1" {{ "path" "{}" }} }}"#,
                extra.display()
            ),
        )
        .unwrap();
        let config = CompatibilityConfig::default();
        let tools = config
            .catalogue_at(
                dir.path(),
                &RuntimeManager::new(dir.path().join("managed")),
                std::ffi::OsStr::new(""),
            )
            .unwrap();
        assert!(
            tools
                .iter()
                .any(|runner| runner.path == tool && runner.family == "proton")
        );
        fs::write(
            steam.join("libraryfolders.vdf"),
            format!(r#""LibraryFolders" {{ "1" "{}" }}"#, extra.display()),
        )
        .unwrap();
        assert_eq!(
            steam_library_paths(&steam.join("libraryfolders.vdf")),
            vec![extra]
        );
    }
    #[test]
    fn play_overrides_roundtrip_inherit_and_reject_invalid_values() {
        let dir = tempfile::tempdir().unwrap();
        let id = "cd".repeat(32);
        assert!(all_game_settings(dir.path()).unwrap().is_empty());
        assert!(game_settings(dir.path(), &id).unwrap().play.is_none());
        let settings: GameSettings = serde_json::from_value(json!({"play": {"width": 1920, "height": 1080, "fps": 144, "controller": "", "windowed": false, "aspect": "fit", "hideCursor": true, "hdr": false}})).unwrap();
        save_game_settings(dir.path(), &id, &settings).unwrap();
        let saved = all_game_settings(dir.path()).unwrap().remove(&id).unwrap();
        assert!(saved.runtime.is_none());
        assert_eq!(
            serde_json::to_value(saved.play).unwrap(),
            serde_json::to_value(settings.play).unwrap()
        );
        for play in [
            json!({"width": 63}),
            json!({"height": 1081}),
            json!({"width": 8194}),
            json!({"fps": 29}),
            json!({"fps": 361}),
            json!({"aspect": "invented"}),
            json!({"controller": "bad\nvalue"}),
        ] {
            let settings: GameSettings = serde_json::from_value(json!({"play": play})).unwrap();
            assert!(save_game_settings(dir.path(), &id, &settings).is_err());
        }
        assert!(
            serde_json::from_value::<GameSettings>(json!({"play": {"bitrateKbps": 10000}}))
                .is_err()
        );
        assert!(
            serde_json::from_value::<GameSettings>(json!({"play": {"width": 1920.5}})).is_err()
        );
        fs::remove_file(dir.path().join("compatibility-games.json")).unwrap();
        assert!(game_settings(dir.path(), &id).unwrap().play.is_none());
        assert!(all_game_settings(dir.path()).unwrap().is_empty());
        fs::write(
            dir.path().join("compatibility-games.json"),
            serde_json::to_vec(&json!({(id): {"play": {"fps": 1}}})).unwrap(),
        )
        .unwrap();
        assert!(all_game_settings(dir.path()).is_err());
    }
    #[test]
    fn migration_and_overrides_preserve_inheritance() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(
            CompatibilityConfig::load(d.path()).unwrap().default_runner,
            RunnerKind::Proton
        );
        fs::create_dir(d.path().join("epic")).unwrap();
        fs::write(d.path().join("epic/config.json"), b"{}").unwrap();
        assert_eq!(
            CompatibilityConfig::load(d.path()).unwrap().default_runner,
            RunnerKind::Proton
        );
        fs::write(
            d.path().join("epic/config.json"),
            br#"{"defaultRunner":"proton","customRunnerPaths":["/opt/GE-Proton10"]}"#,
        )
        .unwrap();
        let c = CompatibilityConfig::load(d.path()).unwrap();
        assert_eq!(c.family, default_family().id);
        c.save(d.path()).unwrap();
        let id = "ab".repeat(32);
        assert!(game_settings(d.path(), &id).unwrap().runtime.is_none());
        save_game_settings(
            d.path(),
            &id,
            &GameSettings {
                extra_args: vec!["--test".into()],
                runtime: Some(c),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(game_settings(d.path(), &id).unwrap().runtime.is_some());
        fs::remove_file(d.path().join("compatibility-games.json")).unwrap();
        assert!(game_settings(d.path(), &id).unwrap().runtime.is_none());
        assert!(game_settings(d.path(), "../escape").is_err());
    }
}
#[cfg(test)]
mod latest_families_tests {
    use super::*;
    #[test]
    fn only_the_defaults_latest_choice_is_followed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let family = |n: usize| families()[n].id.clone();
        let latest = |id: String| CompatibilityConfig {
            family: id,
            version: "latest".into(),
            ..Default::default()
        };
        std::fs::write(
            root.join("compatibility.json"),
            serde_json::to_vec(&latest(family(1))).unwrap(),
        )
        .unwrap();
        let mut games = BTreeMap::new();
        games.insert(
            "a".to_string(),
            GameSettings {
                runtime: Some(latest(family(2))),
                ..Default::default()
            },
        );
        games.insert(
            "b".to_string(),
            GameSettings {
                runtime: Some(CompatibilityConfig {
                    family: family(0),
                    version: "/pinned/proton".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        std::fs::write(
            root.join("compatibility-games.json"),
            serde_json::to_vec(&games).unwrap(),
        )
        .unwrap();
        // A game's old own Latest is no longer kept current.
        assert_eq!(latest_families(root).unwrap(), BTreeSet::from([family(1)]));
    }
    #[test]
    fn a_fresh_default_is_latest_of_the_default_family_and_an_old_plain_latest_keeps_automatic() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let fresh = CompatibilityConfig::load(root).unwrap();
        assert_eq!(
            default_runtime_value(&fresh),
            format!("latest:{}", default_family().id)
        );
        // Written before families: no family field, a plain latest meant Automatic.
        std::fs::write(
            root.join("compatibility.json"),
            br#"{"defaultRunner":"proton","version":"latest"}"#,
        )
        .unwrap();
        let old = CompatibilityConfig::load(root).unwrap();
        assert_eq!(
            default_runtime_value(&old),
            format!("latest:{}", automatic_family().id)
        );
        // Choosing plain latest from an old client is the same choice, and repeats are safe.
        for _ in 0..2 {
            pin_then_set_default_in(root, &[], "latest", &[]).unwrap();
            assert_eq!(
                default_runtime_value(&CompatibilityConfig::load(root).unwrap()),
                format!("latest:{}", automatic_family().id)
            );
        }
    }
}
