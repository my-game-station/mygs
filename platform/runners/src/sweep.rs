//! Rules of the automatic storage cleanup for compatibility tools and
//! environment snapshots. The host decides when a pass runs and calls these on its sweep
//! thread. Each item is decided and renamed out of the way under its owner's locks, and
//! its contents are deleted after the locks are released, so a launch never waits for a
//! deletion and a stopped pass leaves only `.removing-*` folders the next pass finishes.
use super::*;
use mygs_library::sweep::{Stop, Swept, remove_tree};
use std::collections::BTreeSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const SNAPSHOT_AGE: Duration = Duration::from_secs(GRACE_SECS);

fn log(text: String) {
    mygs_library::log::line("storage-sweep", &text);
}
fn cause(error: &anyhow::Error) -> String {
    mygs_library::log::redact(&format!("{error:#}")).into_owned()
}
/// What `remove_tree` would count for the tree.
fn file_bytes(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.is_dir() {
        fs::read_dir(path).map_or(0, |entries| {
            entries.flatten().map(|e| file_bytes(&e.path())).sum()
        })
    } else if meta.is_file() {
        meta.len()
    } else {
        0
    }
}

/// One item. `retire` decides under the owner's locks and renames the item out of the way
/// (dry: decides only and returns the item itself); a refusal keeps the item and is not a
/// failure. False when the pass has to stop.
fn sweep_item(
    out: &mut Swept,
    kind: &str,
    name: &str,
    dry: bool,
    stop: &dyn Stop,
    retire: impl FnOnce() -> Result<PathBuf>,
) -> bool {
    if stop.stop() {
        out.stopped = true;
        return false;
    }
    let path = match retire() {
        Ok(path) => path,
        Err(error) => {
            log(format!(
                "kept kind={kind} name={name} reason={}",
                cause(&error)
            ));
            return true;
        }
    };
    if dry {
        let bytes = file_bytes(&path);
        out.removed += 1;
        out.bytes += bytes;
        log(format!(
            "would remove kind={kind} name={name} bytes={bytes}"
        ));
        return true;
    }
    // `remove_tree` opens read-only folders as it reaches them, so no walk comes first and
    // a stop is seen within 64 entries.
    let (swept, result) = match remove_tree(&path, stop) {
        Ok(swept) => (swept, Ok(())),
        Err(error) => (Swept::default(), Err(error.into())),
    };
    let result = result.and_then(|()| {
        let parent = path.parent().context("Runtime directory has no parent")?;
        Ok(fs::File::open(parent)?.sync_all()?)
    });
    out.bytes += swept.bytes;
    if swept.stopped {
        out.stopped = true;
        return false;
    }
    match result {
        Ok(()) if swept.failed == 0 => {
            out.removed += 1;
            log(format!(
                "removed kind={kind} name={name} bytes={}",
                swept.bytes
            ));
        }
        // What is left stays a `.removing-*` leftover for the next pass.
        result => {
            out.failed += 1;
            let error = result.err().map_or("entries left".into(), |e| cause(&e));
            log(format!("failed kind={kind} name={name} error={error}"));
        }
    }
    true
}
fn rule_failed(out: &mut Swept, rule: &str, error: &anyhow::Error) {
    out.failed += 1;
    log(format!("rule={rule} error={}", cause(error)));
}

impl RuntimeManager {
    /// R2. Removes, in this order: download caches, staging and removal leftovers that no
    /// tool job needs; versions of a Proton family that are not the newest of their family and were never launched,
    /// or were last launched over 30 days ago; support runtimes no Proton requires that
    /// were unused for 30 days; use marks of tools that are gone. Every tool goes through
    /// the checks of `remove`. Never UMU, Legendary, Wine or graphics packages.
    ///
    /// `settings_root` is the shared compatibility root, as for `remove_unused_proton`;
    /// `home` is where Steam's own Proton versions are looked for.
    pub fn sweep_tools(
        &self,
        settings_root: &Path,
        home: &Path,
        now: SystemTime,
        dry: bool,
        stop: &dyn Stop,
    ) -> Swept {
        let now = now
            .duration_since(UNIX_EPOCH)
            .map_or(0, |age| age.as_secs());
        let mut out = Swept::default();
        let _ = self.sweep_storage(dry, stop, &mut out)
            && self.sweep_installed(settings_root, home, now, dry, stop, &mut out)
            && self.sweep_use_marks(dry, stop, &mut out);
        out
    }

    fn sweep_storage(&self, dry: bool, stop: &dyn Stop, out: &mut Swept) -> bool {
        let items = match self.storage_inventory() {
            Ok(items) => items,
            Err(error) => {
                rule_failed(out, "tool-storage", &error);
                return true;
            }
        };
        items.iter().filter(|item| item.can_remove).all(|item| {
            sweep_item(out, &item.kind, &item.id, dry, stop, || {
                self.retire_storage(&item.id, dry)
            })
        })
    }

    fn sweep_installed(
        &self,
        settings_root: &Path,
        home: &Path,
        now: u64,
        dry: bool,
        stop: &dyn Stop,
        out: &mut Swept,
    ) -> bool {
        let installed = match self.installed() {
            Ok(installed) => installed,
            Err(error) => {
                rule_failed(out, "tools", &error);
                return true;
            }
        };
        let expired = |used: u64| now >= used.saturating_add(GRACE_SECS);
        let proton: Vec<_> = installed
            .iter()
            .filter(|item| is_proton_kind(&item.kind))
            .cloned()
            .collect();
        // Each family keeps its own newest version; an unknown Proton is never swept.
        let newest = crate::tool_moves::newest_per_kind(&proton);
        let newest_installed = |kind: &str| {
            proton
                .iter()
                .find(|item| item.kind == kind && newest.contains(&item.id))
                .and_then(|item| self.installed_at(&item.id))
        };
        for item in &proton {
            // Never launched and superseded (the newest version was installed after it, as
            // the daily update does): gone at once. Otherwise kept 30 days after its last
            // launch (rollback) or, never launched, after its install: a version the
            // owner downloaded on purpose after the newest one is not superseded.
            let superseded = !self.use_marked(&item.id)
                && self.installed_at(&item.id).is_some_and(|installed| {
                    newest_installed(&item.kind).is_some_and(|new| new > installed)
                });
            if newest.contains(&item.id)
                || !superseded && self.last_use(&item.id).is_none_or(|used| !expired(used))
            {
                continue;
            }
            if !sweep_item(out, &item.kind, &item.id, dry, stop, || {
                self.retire_unreferenced(&item.id, settings_root, dry)
            }) {
                return false;
            }
        }
        let support: Vec<_> = installed
            .iter()
            .filter(|item| support_runtime::is_support_kind(&item.kind))
            .collect();
        if support.is_empty() {
            return true;
        }
        // Read after the Proton step, so a version it removed no longer counts.
        let required = match self.required_support(settings_root, home) {
            Ok(required) => required,
            // An unreadable declaration could be one that needs a runtime: keep them all.
            Err(error) => {
                log(format!(
                    "kept kind=support-runtime reason={}",
                    cause(&error)
                ));
                return true;
            }
        };
        for item in support {
            if required.contains(item.kind.as_str())
                || self.last_use(&item.id).is_none_or(|used| !expired(used))
            {
                continue;
            }
            if !sweep_item(out, "support-runtime", &item.id, dry, stop, || {
                self.retire_unreferenced(&item.id, settings_root, dry)
            }) {
                return false;
            }
        }
        true
    }

    /// The support runtime kinds declared by every Proton a launch could pick: managed and
    /// Steam's own versions, custom and pinned ones of the shared, per-game and provider
    /// settings, and provider paths. Wine and graphics packages (Older tools) declare none.
    fn required_support(
        &self,
        settings_root: &Path,
        home: &Path,
    ) -> Result<BTreeSet<&'static str>> {
        let shared = shared_root(settings_root);
        let config = CompatibilityConfig::load(shared)?;
        let mut tools: Vec<PathBuf> = config
            .catalogue_at(home, self, std::ffi::OsStr::new(""))?
            .into_iter()
            .filter(|runner| runner.kind == RunnerKind::Proton)
            .map(|runner| runner.path)
            .collect();
        let mut configs = vec![config];
        configs.extend(
            all_game_settings(shared)?
                .into_values()
                .filter_map(|settings| settings.runtime),
        );
        for references in provider_references::provider_references(shared)? {
            tools.extend(references.paths);
            configs.extend(references.configurations);
        }
        for config in configs {
            tools.extend(config.custom_runner_paths);
            if config.version != "latest" {
                tools.push(config.version.into());
            }
        }
        let mut required = BTreeSet::new();
        for tool in tools {
            let folder = if tool.is_dir() {
                tool.as_path()
            } else {
                tool.parent().unwrap_or(&tool)
            };
            let manifest = folder.join("toolmanifest.vdf");
            // Wine and a tool that is gone declare nothing.
            if !manifest.try_exists()? {
                continue;
            }
            required.extend(
                support_runtime::declared_tool(&manifest)?
                    .and_then(|app| support_runtime::support_kind(&app)),
            );
        }
        Ok(required)
    }

    /// `.in-use/<id>.lock` and `<id>.used` of tools that are gone.
    fn sweep_use_marks(&self, dry: bool, stop: &dyn Stop, out: &mut Swept) -> bool {
        let folder = self.root.join(".in-use");
        let Ok(entries) = fs::read_dir(&folder) else {
            return true;
        };
        let ids: BTreeSet<String> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let id = name
                    .strip_suffix(".lock")
                    .or_else(|| name.strip_suffix(".used"))?;
                safe_id(id).then(|| id.to_owned())
            })
            .collect();
        for id in ids {
            if stop.stop() {
                out.stopped = true;
                return false;
            }
            let gone = || fs::symlink_metadata(self.root.join(&id)).is_err();
            if !gone() {
                continue;
            }
            // The write lease: no launch holds the tool, and none starts on it meanwhile.
            let Ok(_lease) = self.lock_runtime_removal(&id) else {
                continue;
            };
            if !gone() {
                continue;
            }
            // Empty bookkeeping files: not counted as removed items.
            if !dry {
                for mark in ["used", "lock"] {
                    let _ = fs::remove_file(folder.join(format!("{id}.{mark}")));
                }
            }
        }
        true
    }
}

impl EnvironmentStore {
    /// R4. Discards environment snapshots that `stored_snapshots` marks `can_discard` and
    /// whose preparation record (without one: the folder) was last written over 30 days ago, and finishes
    /// `.removing-*` leftovers, also those of removed setups, whose other copies only the owner
    /// deletes. Never an environment or a prefix.
    pub fn sweep_snapshots(&self, now: SystemTime, dry: bool, stop: &dyn Stop) -> Swept {
        let mut out = Swept::default();
        let records = match self.list() {
            Ok(records) => records,
            Err(error) => {
                rule_failed(&mut out, "environment-snapshots", &error);
                return out;
            }
        };
        for record in records {
            let id = &record.profile.id;
            let name = mygs_library::log::short_id(id);
            let available =
                record.lease.is_none() && record.profile.state == EnvironmentState::Ready;
            let snapshots = match self.stored_snapshots(id, &record, available) {
                Ok(snapshots) => snapshots,
                Err(error) => {
                    rule_failed(&mut out, "environment-snapshots", &error);
                    continue;
                }
            };
            for snapshot in snapshots.iter().filter(|snapshot| snapshot.can_discard) {
                let operation = &snapshot.operation_id;
                let old = snapshot.retired
                    || self
                        .transaction_root(id, operation)
                        .and_then(|root| {
                            // Without its record, the folder's own time counts.
                            let written = fs::metadata(root.join("preparation.json"))
                                .or_else(|_| fs::metadata(&root))?;
                            Ok(written.modified()?)
                        })
                        .is_ok_and(|written| {
                            now.duration_since(written)
                                .is_ok_and(|age| age >= SNAPSHOT_AGE)
                        });
                if old
                    && !sweep_item(&mut out, "environment-snapshot", &name, dry, stop, || {
                        self.retire_snapshot(id, operation, dry)
                    })
                {
                    return out;
                }
            }
        }
        match self.removed_setup_leftovers() {
            Ok(leftovers) => {
                for (id, path) in leftovers {
                    let name = mygs_library::log::short_id(&id);
                    if !sweep_item(&mut out, "environment-snapshot", &name, dry, stop, || {
                        Ok(path)
                    }) {
                        return out;
                    }
                }
            }
            Err(error) => rule_failed(&mut out, "environment-snapshots", &error),
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    const DAY: u64 = 24 * 60 * 60;
    fn at(days: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(days * DAY)
    }

    /// Answers true from the given call on, counts the calls and runs a probe on each.
    struct StopAt<'a>(u32, AtomicU32, &'a (dyn Fn() + Sync));
    impl Stop for StopAt<'_> {
        fn stop(&self) -> bool {
            (self.2)();
            self.1.fetch_add(1, Ordering::SeqCst) + 1 >= self.0
        }
    }
    fn never() -> StopAt<'static> {
        StopAt(u32::MAX, AtomicU32::new(0), &|| {})
    }
    /// Fails when another descriptor holds the lock file of `root`.
    fn assert_unlocked(root: &Path) {
        use std::os::fd::AsRawFd;
        let Ok(file) = fs::File::open(root.join(".lock")) else {
            return;
        };
        // A process another test starts holds a copy of every open descriptor until it
        // executes, so a lock released a moment ago can still look held: ask for a second.
        let free = (0..100).any(|attempt| {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
        });
        assert!(
            free,
            "{} is locked while contents are deleted",
            root.display()
        );
    }

    struct Tools {
        dir: tempfile::TempDir,
        manager: RuntimeManager,
        config: PathBuf,
        installs: AtomicU32,
    }
    impl Tools {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let config = dir.path().join("config");
            fs::create_dir_all(&config).unwrap();
            Self {
                manager: RuntimeManager::with_config_root(
                    dir.path().join("runtimes"),
                    config.clone(),
                ),
                config,
                dir,
                installs: AtomicU32::new(0),
            }
        }
        /// Installs a fixture tool; `used` is its last launch in days, `requires` the
        /// Steam tool app id its manifest declares.
        fn install(
            &self,
            kind: &str,
            version: &str,
            used: Option<u64>,
            requires: Option<&str>,
        ) -> String {
            let id = format!("{kind}-{version}");
            let folder = self.manager.root().join(&id);
            fs::create_dir_all(folder.join("files")).unwrap();
            let executable = folder.join(if is_proton_kind(kind) {
                "proton"
            } else {
                "run"
            });
            fs::write(&executable, "fixture, never execute").unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
            for index in 0..3 {
                fs::write(folder.join(format!("files/lib{index}")), b"0123456789").unwrap();
            }
            if let Some(app) = requires {
                manifest(&folder, app);
            }
            let installed = Installed {
                id: id.clone(),
                kind: kind.into(),
                version: version.into(),
                executable,
            };
            let record = folder.join("mygs-runtime.json");
            fs::write(&record, serde_json::to_vec(&installed).unwrap()).unwrap();
            // Installed on day 1, each a second after the one before.
            let order = self.installs.fetch_add(1, Ordering::SeqCst) as u64;
            fs::File::options()
                .write(true)
                .open(&record)
                .unwrap()
                .set_modified(at(1) + Duration::from_secs(order))
                .unwrap();
            if let Some(days) = used {
                self.manager.record_use(&id, days * DAY).unwrap();
            }
            id
        }
        fn ids(&self) -> BTreeSet<String> {
            self.manager
                .installed()
                .unwrap()
                .into_iter()
                .map(|item| item.id)
                .collect()
        }
        fn leftovers(&self) -> usize {
            fs::read_dir(self.manager.root())
                .unwrap()
                .flatten()
                .filter(|entry| {
                    entry
                        .file_name()
                        .as_encoded_bytes()
                        .starts_with(b".removing-")
                })
                .count()
        }
        fn sweep(&self, days: u64, dry: bool, stop: &dyn Stop) -> Swept {
            self.manager.sweep_tools(
                &self.config,
                &self.dir.path().join("home"),
                at(days),
                dry,
                stop,
            )
        }
    }
    fn manifest(folder: &Path, app: &str) {
        fs::create_dir_all(folder).unwrap();
        fs::write(
            folder.join("toolmanifest.vdf"),
            format!("\"manifest\"\n{{\n\t\"require_tool_appid\" \"{app}\"\n}}\n"),
        )
        .unwrap();
    }

    #[test]
    fn a_superseded_proton_never_launched_goes_and_protected_versions_stay() {
        let t = Tools::new();
        let recent = t.install("proton", "GE-Proton10-23", Some(90), None);
        let stale = t.install("proton", "GE-Proton10-24", Some(60), None);
        let pinned = t.install("proton", "GE-Proton10-25", None, None);
        let unused = t.install("proton", "GE-Proton10-26", None, None);
        let newest = t.install("proton", "GE-Proton10-27", None, None);
        let umu = t.install("umu", "1.2", Some(1), None);
        let legendary = t.install("legendary", "0.20", None, None);
        update_game_settings(&t.config, &"cd".repeat(32), |settings| {
            settings.proton = Some(ProtonState {
                current: t.manager.root().join(&pinned).join("proton"),
                worked: true,
                ..Default::default()
            });
            Ok(())
        })
        .unwrap();
        let before = t.ids();

        let dry = t.sweep(100, true, &never());
        assert_eq!((dry.removed, dry.failed, dry.stopped), (2, 0, false));
        assert_eq!(t.ids(), before, "a dry pass removes nothing");
        assert!(t.manager.used_mark(&stale).is_some());

        let swept = t.sweep(100, false, &never());
        assert_eq!((swept.removed, swept.failed, swept.stopped), (2, 0, false));
        assert_eq!(swept.bytes, dry.bytes);
        let expected: BTreeSet<String> = [recent, pinned.clone(), newest, umu, legendary].into();
        assert_eq!(t.ids(), expected);
        assert_eq!(t.leftovers(), 0);
        assert!(
            !t.manager
                .root()
                .join(format!(".in-use/{stale}.used"))
                .exists()
        );
        assert!(
            !t.manager
                .root()
                .join(format!(".in-use/{stale}.lock"))
                .exists()
        );
        assert!(!t.manager.root().join(&unused).exists());
        // The version a game names was refused from a plain read: its lease, which a
        // launch of that game takes without waiting, was never touched.
        assert!(
            !t.manager
                .root()
                .join(format!(".in-use/{pinned}.lock"))
                .exists()
        );
        // Nothing more to do.
        assert_eq!(t.sweep(100, false, &never()), Swept::default());
    }

    #[test]
    fn each_proton_family_keeps_its_own_newest_version() {
        let t = Tools::new();
        let old_ge = t.install("proton", "GE-Proton10-26", None, None);
        let ge = t.install("proton", "GE-Proton10-27", None, None);
        let old_cachyos = t.install("proton-cachyos", "cachyos-11.0-20261014-slr", None, None);
        let cachyos = t.install("proton-cachyos", "cachyos-11.0-20261015-slr", None, None);
        let swept = t.sweep(2, false, &never());
        assert_eq!((swept.removed, swept.failed), (2, 0));
        assert_eq!(t.ids(), BTreeSet::from([ge, cachyos]));
        assert!(!t.ids().contains(&old_ge) && !t.ids().contains(&old_cachyos));
    }

    #[test]
    fn a_version_installed_after_the_newest_one_is_kept_30_days() {
        let t = Tools::new();
        t.install("proton", "GE-Proton11-14", None, None);
        // Installed later than the newest one and never launched: not superseded.
        let chosen = t.install("proton", "GE-Proton10-28", None, None);
        // Launched once; its mark was damaged since.
        let damaged = t.install("proton", "GE-Proton10-20", Some(5), None);
        fs::write(
            t.manager.root().join(format!(".in-use/{damaged}.used")),
            b"?",
        )
        .unwrap();
        let before = t.ids();
        assert_eq!(t.sweep(20, false, &never()), Swept::default());
        assert_eq!(t.ids(), before);
        // 30 days after their install both go; the newest stays.
        let swept = t.sweep(40, false, &never());
        assert_eq!((swept.removed, swept.failed), (2, 0));
        assert!(!t.ids().contains(&chosen) && !t.ids().contains(&damaged));
        assert_eq!(t.ids().len(), 1);
    }

    #[test]
    fn a_support_runtime_goes_only_when_no_proton_requires_it_and_it_was_unused_30_days() {
        let t = Tools::new();
        t.install("proton", "GE-Proton11-1", None, Some("4183110"));
        let required = t.install("steamrt4", "4.0.1", Some(10), None);
        let recent = t.install("steamrt2", "2.0.1", Some(90), None);
        let orphan = t.install("steamrt3", "3.0.1", Some(10), None);
        // A custom Proton of one game's settings still declares runtime 3.
        let custom = t.dir.path().join("custom-proton");
        manifest(&custom, "1628350");
        let game = "ef".repeat(32);
        update_game_settings(&t.config, &game, |settings| {
            settings.runtime = Some(CompatibilityConfig {
                custom_runner_paths: vec![custom.clone()],
                ..Default::default()
            });
            Ok(())
        })
        .unwrap();
        let before = t.ids();
        assert_eq!(t.sweep(100, false, &never()), Swept::default());
        assert_eq!(t.ids(), before);

        // An unreadable declaration keeps every runtime.
        fs::write(
            custom.join("toolmanifest.vdf"),
            "\"manifest\" { \"require_tool_appid\" \"1\" \"require_tool_appid\" \"2\" }",
        )
        .unwrap();
        assert_eq!(t.sweep(100, false, &never()).removed, 0);
        assert_eq!(t.ids(), before);

        update_game_settings(&t.config, &game, |settings| {
            settings.runtime = None;
            Ok(())
        })
        .unwrap();
        let dry = t.sweep(100, true, &never());
        assert_eq!(dry.removed, 1);
        assert_eq!(t.ids(), before);
        let swept = t.sweep(100, false, &never());
        assert_eq!((swept.removed, swept.failed), (1, 0));
        assert_eq!(swept.bytes, dry.bytes);
        assert!(!t.ids().contains(&orphan));
        assert!(t.ids().contains(&required) && t.ids().contains(&recent));
        assert_eq!(t.leftovers(), 0);
    }

    #[test]
    fn a_never_used_support_runtime_counts_from_its_install_time() {
        let t = Tools::new();
        let id = t.install("steamrt3", "3.0.1", None, None);
        let record = t.manager.root().join(&id).join("mygs-runtime.json");
        let installed = |days| {
            fs::File::options()
                .write(true)
                .open(&record)
                .unwrap()
                .set_modified(at(days))
                .unwrap();
        };
        installed(80);
        assert_eq!(t.sweep(100, false, &never()).removed, 0);
        installed(60);
        assert_eq!(t.sweep(100, false, &never()).removed, 1);
        assert!(t.ids().is_empty());
    }

    #[test]
    fn caches_staging_and_leftovers_go_and_read_only_folders_do_not_stop_it() {
        let t = Tools::new();
        let root = t.manager.root().to_path_buf();
        let cache = root.join(".downloads").join("ab".repeat(32));
        let staging = root.join(".runtime-stale");
        let leftover = root.join(".removing-old");
        for folder in [&cache, &staging, &leftover] {
            fs::create_dir_all(folder.join("sealed")).unwrap();
            fs::write(folder.join("sealed/payload"), b"12345").unwrap();
            fs::set_permissions(folder.join("sealed"), fs::Permissions::from_mode(0o555)).unwrap();
        }
        let kept = t.install("umu", "1.2", None, None);
        let dry = t.sweep(100, true, &never());
        assert_eq!((dry.removed, dry.bytes), (3, 15));
        assert!(cache.exists() && staging.exists() && leftover.exists());
        let swept = t.sweep(100, false, &never());
        assert_eq!((swept.removed, swept.bytes, swept.failed), (3, 15, 0));
        assert!(!cache.exists() && !staging.exists() && !leftover.exists());
        assert_eq!(t.leftovers(), 0);
        assert!(t.ids().contains(&kept));
    }

    #[test]
    fn a_stopped_pass_leaves_the_tool_retired_and_the_next_pass_finishes_it() {
        let t = Tools::new();
        let old = t.install("proton", "GE-Proton10-26", None, None);
        t.install("proton", "GE-Proton10-27", None, None);
        for index in 0..200 {
            fs::write(
                t.manager.root().join(&old).join(format!("files/f{index}")),
                b"12345",
            )
            .unwrap();
        }
        // Asked before the item, at the first entry and after 64 entries.
        let stop = StopAt(3, AtomicU32::new(0), &|| {});
        let first = t.sweep(100, false, &stop);
        assert!(first.stopped);
        assert_eq!((first.removed, first.failed), (0, 0));
        assert!(first.bytes > 0);
        assert!(!t.ids().contains(&old), "retired at once for every reader");
        assert_eq!(t.leftovers(), 1);

        let dry = t.sweep(100, true, &never());
        assert_eq!(dry.removed, 1);
        assert_eq!(t.leftovers(), 1);
        let second = t.sweep(100, false, &never());
        assert_eq!(
            (second.removed, second.failed, second.stopped),
            (1, 0, false)
        );
        assert_eq!(second.bytes, dry.bytes);
        assert_eq!(t.leftovers(), 0);
        assert_eq!(t.ids().len(), 1);
    }

    #[test]
    fn no_tool_lock_is_held_while_contents_are_deleted() {
        let t = Tools::new();
        let old = t.install("proton", "GE-Proton10-26", None, None);
        t.install("proton", "GE-Proton10-27", None, None);
        let cache = t.manager.root().join(".downloads").join("ab".repeat(32));
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("archive"), b"12345").unwrap();
        let lease = t
            .manager
            .root()
            .canonicalize()
            .unwrap()
            .join(format!(".in-use/{old}.lock"));
        let probe = || {
            assert_unlocked(&t.manager.root().join(".jobs"));
            assert_unlocked(&t.config);
            assert_unlocked(&t.config.join("environments"));
            if lease.exists() {
                mygs_library::content_lease::ContentLease::read(&lease).unwrap();
            }
        };
        let stop = StopAt(u32::MAX, AtomicU32::new(0), &probe);
        let swept = t.sweep(100, false, &stop);
        assert_eq!((swept.removed, swept.failed), (2, 0));
        // Before each item and at least once inside each removal.
        assert!(stop.1.load(Ordering::SeqCst) >= 4);
    }

    struct Snapshots {
        _dir: tempfile::TempDir,
        store: EnvironmentStore,
        prefix: PathBuf,
        snapshot: PathBuf,
    }
    /// An environment with one stored snapshot whose record was written on day 100.
    fn snapshots() -> Snapshots {
        let dir = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(dir.path().join("config"), dir.path().join("data"));
        let profile = store.create("game", WindowsArch::Win64).unwrap();
        fs::write(profile.prefix.join("save.dat"), b"progress").unwrap();
        let wine = dir.path().join("wine");
        fs::write(&wine, b"fixture never execute").unwrap();
        fs::set_permissions(&wine, fs::Permissions::from_mode(0o700)).unwrap();
        let config = CompatibilityConfig {
            default_runner: RunnerKind::Wine,
            family: "wine".into(),
            version: wine.to_string_lossy().into_owned(),
            custom_runner_paths: vec![wine.clone()],
            ..Default::default()
        };
        store
            .prepare_runner("game", wine.to_str().unwrap(), "copy", &config, &|| false)
            .unwrap();
        let snapshot = store.transaction_root("game", "copy").unwrap();
        fs::File::options()
            .write(true)
            .open(snapshot.join("preparation.json"))
            .unwrap()
            .set_modified(at(100))
            .unwrap();
        Snapshots {
            store,
            prefix: profile.prefix,
            snapshot,
            _dir: dir,
        }
    }

    fn stored(store: &EnvironmentStore) -> Vec<StoredSnapshot> {
        let record = store.record("game").unwrap();
        store.stored_snapshots("game", &record, true).unwrap()
    }

    #[test]
    fn a_snapshot_goes_after_30_days_and_never_while_the_environment_is_in_use() {
        let s = snapshots();
        assert_eq!(
            s.store.sweep_snapshots(at(129), false, &never()),
            Swept::default()
        );
        s.store
            .acquire("game", "playing", EnvironmentOperation::Game)
            .unwrap();
        assert_eq!(
            s.store.sweep_snapshots(at(131), false, &never()),
            Swept::default()
        );
        assert!(s.snapshot.exists());
        s.store.release("game", "playing").unwrap();

        let dry = s.store.sweep_snapshots(at(131), true, &never());
        assert_eq!(dry.removed, 1);
        assert!(dry.bytes >= 8);
        assert!(s.snapshot.join("preparation.json").exists());

        let registry = s.store.root.clone();
        let probe = || assert_unlocked(&registry);
        let stop = StopAt(u32::MAX, AtomicU32::new(0), &probe);
        let swept = s.store.sweep_snapshots(at(131), false, &stop);
        assert_eq!((swept.removed, swept.failed, swept.stopped), (1, 0, false));
        assert_eq!(swept.bytes, dry.bytes);
        assert!(stop.1.load(Ordering::SeqCst) >= 2);
        assert!(
            !s.snapshot
                .parent()
                .unwrap()
                .read_dir()
                .unwrap()
                .any(|_| true)
        );
        assert_eq!(fs::read(s.prefix.join("save.dat")).unwrap(), b"progress");
        assert!(s.store.record("game").unwrap().prepared_migration.is_none());
        assert!(stored(&s.store).is_empty());
    }

    #[test]
    fn a_stopped_snapshot_removal_is_finished_by_the_next_pass_at_any_age() {
        let s = snapshots();
        for index in 0..200 {
            fs::write(s.snapshot.join(format!("prefix/f{index}")), b"12345").unwrap();
        }
        let stop = StopAt(3, AtomicU32::new(0), &|| {});
        let first = s.store.sweep_snapshots(at(131), false, &stop);
        assert!(first.stopped && first.removed == 0);
        assert!(!s.snapshot.exists(), "retired at once");
        let listed = stored(&s.store);
        assert!(listed.len() == 1 && listed[0].retired);
        assert_eq!(fs::read(s.prefix.join("save.dat")).unwrap(), b"progress");
        // The leftover has no age: the pass that finds it finishes it.
        let second = s.store.sweep_snapshots(at(0), false, &never());
        assert_eq!(
            (second.removed, second.failed, second.stopped),
            (1, 0, false)
        );
        assert!(stored(&s.store).is_empty());
    }

    #[test]
    fn a_folder_without_its_record_goes_after_30_days_and_never_holds_up_the_others() {
        let s = snapshots();
        let bare = s.snapshot.with_file_name("launch-1-1");
        fs::create_dir(&bare).unwrap();
        fs::write(bare.join(".tmpabc"), b"{").unwrap();
        fs::File::open(&bare)
            .unwrap()
            .set_modified(at(100))
            .unwrap();
        assert_eq!(
            s.store.sweep_snapshots(at(129), false, &never()),
            Swept::default()
        );
        let swept = s.store.sweep_snapshots(at(131), false, &never());
        assert_eq!((swept.removed, swept.failed), (2, 0));
        assert!(!bare.exists() && !s.snapshot.exists());
        assert_eq!(fs::read(s.prefix.join("save.dat")).unwrap(), b"progress");
    }

    #[test]
    fn a_copy_without_its_record_is_never_removed() {
        let s = snapshots();
        fs::remove_file(s.snapshot.join("preparation.json")).unwrap();
        // Also when the environment no longer names it.
        for named in [true, false] {
            let mut record = s.store.record("game").unwrap();
            assert!(record.prepared_migration.is_some());
            if !named {
                record.prepared_migration = None;
                s.store.write(&record).unwrap();
            }
            let swept = s.store.sweep_snapshots(at(1000), false, &never());
            assert_eq!((swept.removed, swept.failed), (0, 1), "named: {named}");
            assert!(s.snapshot.join("prefix/save.dat").exists());
        }
    }

    /// Its recovery needs the record: something is wrong, and that is not for a sweep.
    #[test]
    fn an_empty_folder_the_environment_names_is_never_removed() {
        let s = snapshots();
        fs::remove_file(s.snapshot.join("preparation.json")).unwrap();
        fs::remove_dir_all(s.snapshot.join("prefix")).unwrap();
        (fs::File::open(&s.snapshot).unwrap().set_modified(at(100))).unwrap();
        let swept = s.store.sweep_snapshots(at(1000), false, &never());
        assert_eq!((swept.removed, swept.failed), (0, 1));
        assert!(s.snapshot.exists());
    }
}
