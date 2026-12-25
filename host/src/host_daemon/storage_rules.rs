//! The rules of a storage cleanup pass, in order: the cheap and the largest
//! first. Each rule lives in the crate that owns the data; this module only hands it what it
//! needs from the host. `storage_sweep` owns when a pass runs and how it stops.
use super::storage_sweep::Rule;
use super::{Shared, client_updates};
use crate::operations::cloud_cleanup;
use mygs_library::sweep::{Stop, Swept, remove_tree};
use mygs_store_contract::Store;
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

/// `home` is where Steam's own Proton versions are looked for; without it the tools rule is
/// left out. Everything else comes from the host's configured roots.
pub(super) fn rules(shared: &Arc<Shared>, home: &Path) -> Vec<Rule> {
    let data = mygs_library::layout::data(&shared.options.library.data_home);
    let mut rules = Vec::new();

    let jobs = shared.stores.registry().clone();
    let stores = shared.stores.store_registry().ok();
    rules.push(Rule {
        name: "partial-downloads",
        run: Box::new(move |now, dry, stop| {
            let Some(stores) = stores else {
                return Swept::default();
            };
            // A store is built on first use, which blocks: done here, on the sweep thread.
            let built: Vec<(String, Arc<dyn Store>)> = stores
                .ids()
                .into_iter()
                .filter_map(|id| Some((id.to_string(), stores.get(id.as_str()).ok()?)))
                .collect();
            jobs.sweep_partial_data(&built, now, dry, stop)
        }),
    });

    if home.is_absolute() {
        // The manager and settings root of the daily tool maintenance.
        let (tools, settings, home) = (
            shared.stores.tools.clone(),
            shared.stores.root().to_owned(),
            home.to_owned(),
        );
        rules.push(Rule {
            name: "compatibility-tools",
            run: Box::new(move |now, dry, stop| {
                tools.sweep_tools(&settings, &home, now, dry, stop)
            }),
        });
    }

    let host = shared.clone();
    let runtime = tokio::runtime::Handle::try_current().ok();
    rules.push(Rule {
        name: "extensions",
        run: Box::new(move |now, dry, stop| extensions_rule(&host, runtime, now, dry, stop)),
    });

    // Extension game builds no longer current, previous or on trial, past their grace.
    let config = shared.stores.root().to_owned();
    rules.push(Rule {
        name: "game-builds",
        run: Box::new(move |now, dry, stop| builds_rule(&config, now, dry, stop)),
    });

    let mut dedupe = None;
    // The environment store of the progress operations (`progress_control::context`).
    if let Some(config) = shared.options.library.local_games.parent() {
        let environments = mygs_runners::EnvironmentStore::new(config.to_owned(), data.clone());
        rules.push(Rule {
            name: "environment-snapshots",
            run: Box::new({
                let environments = environments.clone();
                move |now, dry, stop| environments.sweep_snapshots(now, dry, stop)
            }),
        });
        dedupe = Some(environments);
    }

    let updates = data.join("client-updates");
    rules.push(Rule {
        name: "update-files",
        run: Box::new(move |now, dry, stop| client_updates::sweep(&updates, now, dry, stop)),
    });

    let copies = cloud_cleanup::roots(&data);
    rules.push(Rule {
        name: "conflict-copies",
        run: Box::new(move |now, dry, stop| cloud_cleanup::sweep_removed(&copies, now, dry, stop)),
    });

    // Last, after every removal: identical files of free environments share their blocks,
    // at most weekly; a pass over the limits is continued by the next daily one.
    if let Some(environments) = dedupe {
        let sweeper = shared.storage_sweep.clone();
        rules.push(Rule {
            name: "environment-dedupe",
            run: Box::new(move |now, dry, stop| {
                if !sweeper.dedupe_due(now) {
                    return Swept::default();
                }
                let done = environments.share_identical(dry, Default::default(), stop);
                if !dry && done.finished {
                    sweeper.deduped(now);
                }
                Swept {
                    removed: 0,
                    bytes: done.bytes,
                    failed: done.failed,
                    stopped: done.stopped,
                }
            }),
        });
    }
    rules
}

/// Superseded builds of every extension game (`game_builds::sweep`); removed ones leave the
/// game's build record.
fn builds_rule(config: &Path, now: SystemTime, dry: bool, stop: &dyn Stop) -> Swept {
    use crate::host_library::game_builds;
    let now = now
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut out = Swept::default();
    let Ok(all) = mygs_runners::all_game_settings(config) else {
        return out;
    };
    for (game, settings) in all {
        let Some(record) = settings.builds else {
            continue;
        };
        if stop.stop() {
            out.stopped = true;
            break;
        }
        let (swept, removed) = game_builds::sweep(&record, now, dry, stop);
        out.add(&swept);
        if removed.is_empty() {
            continue;
        }
        if !dry {
            let _ = mygs_runners::update_game_settings(config, &game, |settings| {
                if let Some(record) = settings.builds.as_mut() {
                    record.retired.retain(|id, _| !removed.contains(id));
                    record.kept_after_failure.retain(|id| !removed.contains(id));
                }
                Ok(())
            });
        }
        mygs_library::log::line(
            "storage-sweep",
            &format!(
                "{} kind=game-build game={} count={} bytes={}",
                if dry { "would remove" } else { "removed" },
                mygs_library::log::short_id(&game),
                removed.len(),
                swept.bytes
            ),
        );
    }
    out
}

/// R3. The extension crate decides and renames under the install lock, taken without waiting
/// and released before anything is deleted; the folders it returns are deleted here with no
/// lock held. The change mark is not raised: it would refuse a launch that arrives in that
/// instant, and a launch needs neither the previous version nor a leftover. Every install,
/// update, rollback, repair and removal holds the install lock, and each extension's own
/// release lock keeps adapters and workers out.
fn extensions_rule(
    host: &Arc<Shared>,
    runtime: Option<tokio::runtime::Handle>,
    now: SystemTime,
    dry: bool,
    stop: &dyn Stop,
) -> Swept {
    let root = &host.options.library.extensions;
    let found = mygs_extension::sweep::sweep_extensions(root, now, dry, &|| stop.stop(), || {
        use std::sync::atomic::Ordering;
        let installing = host.install_lock.try_lock().ok()?;
        let busy = host.extension_changing.load(Ordering::SeqCst)
            || super::control::host_busy_without_change(host);
        (!busy).then_some(installing)
    });
    let mut out = Swept {
        failed: found.failed,
        ..Swept::default()
    };
    // The library's copy still names a retired version for Rollback until it is read again.
    if let (false, false, Some(runtime)) = (dry, found.items.is_empty(), runtime) {
        let host = host.clone();
        runtime.spawn(async move { host.library.reload_because("extension").await });
    }
    for item in &found.items {
        if stop.stop() {
            out.stopped = true;
            break;
        }
        let swept = if dry {
            Swept {
                bytes: mygs_store_contract::measure_tree(&item.path).0,
                ..Swept::default()
            }
        } else {
            remove_tree(&item.path, stop).unwrap_or(Swept {
                failed: 1,
                ..Swept::default()
            })
        };
        out.bytes += swept.bytes;
        out.stopped |= swept.stopped;
        let done = match (dry, swept.stopped, swept.failed) {
            (true, ..) => "would remove",
            (_, true, _) => "stopped",
            (_, _, 0) => "removed",
            _ => "failed",
        };
        mygs_library::log::line(
            "storage-sweep",
            &format!(
                "{done} kind=extension-version name={}-{} bytes={}",
                item.id, item.name, swept.bytes
            ),
        );
        if swept.stopped {
            break;
        }
        if swept.failed == 0 {
            out.removed += 1;
        } else {
            out.failed += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_daemon::storage_sweep::StopFlag;
    use crate::host_daemon::store_ops::tests::{page_host_for, registered_host};
    use mygs_downloads::JobKind;
    use mygs_store_contract::testing::TestStore;
    use mygs_store_contract::*;
    use serde_json::json;
    use std::collections::BTreeSet;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::Duration;

    const DAY: Duration = Duration::from_secs(24 * 60 * 60);

    /// The test store with partial install data of games it does not list.
    struct Partial(TestStore, Arc<Mutex<Vec<String>>>);

    impl Store for Partial {
        fn partial_data(&self, busy: &BTreeSet<String>) -> StoreResult<Vec<PartialData>> {
            let games = self.1.lock().unwrap();
            let free = games.iter().filter(|game| !busy.contains(*game));
            Ok(free
                .map(|game| PartialData {
                    game: game.clone(),
                    bytes: 7,
                    written: std::time::UNIX_EPOCH,
                })
                .collect())
        }
        fn discard_partial_data(&self, game: &str, _: &dyn Stop) -> StoreResult<Swept> {
            let mut games = self.1.lock().unwrap();
            let before = games.len();
            games.retain(|kept| kept != game);
            Ok(Swept {
                removed: (before - games.len()) as u32,
                bytes: 7 * (before - games.len()) as u64,
                ..Swept::default()
            })
        }
        fn identity(&self) -> StoreIdentity {
            self.0.identity()
        }
        fn capabilities(&self) -> Capabilities {
            self.0.capabilities()
        }
        fn account(&self) -> StoreResult<Account> {
            self.0.account()
        }
        fn sign_in_step(&self, input: SignInInput) -> StoreResult<SignInStep> {
            self.0.sign_in_step(input)
        }
        fn sign_out(&self) -> StoreResult<()> {
            self.0.sign_out()
        }
        fn library(&self) -> StoreResult<Vec<StoreGame>> {
            self.0.library()
        }
        fn sync(&self) -> StoreResult<()> {
            self.0.sync()
        }
        fn plan_install(&self, request: &InstallRequest) -> StoreResult<InstallPlan> {
            self.0.plan_install(request)
        }
        fn job_worker(&self, action: JobAction) -> StoreResult<Arc<dyn JobWorker>> {
            self.0.job_worker(action)
        }
        fn route_facts(&self, game: &str, evidence: &[EvidenceRecord]) -> StoreResult<RouteFacts> {
            self.0.route_facts(game, evidence)
        }
        fn readiness(&self, request: &LaunchRequest) -> StoreResult<Readiness> {
            self.0.readiness(request)
        }
        fn recipe(&self, request: &LaunchRequest) -> StoreResult<LaunchRecipe> {
            self.0.recipe(request)
        }
        fn cloud(&self, game: &str, request: CloudRequest) -> StoreResult<CloudState> {
            self.0.cloud(game, request)
        }
        fn extras(&self, game: Option<&str>) -> StoreResult<mygs_page::Description> {
            self.0.extras(game)
        }
        fn extra_action(
            &self,
            game: Option<&str>,
            action: &str,
            input: serde_json::Value,
        ) -> StoreResult<serde_json::Value> {
            self.0.extra_action(game, action, input)
        }
    }

    fn write(path: PathBuf, content: &str) -> PathBuf {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }

    /// Sets the last change of a file or folder.
    fn changed(path: &Path, at: SystemTime) {
        fs::File::open(path).unwrap().set_modified(at).unwrap();
    }

    fn find(dir: &Path, name: &str, found: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            if entry.file_name() == name {
                found.push(entry.path());
            } else if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                find(&entry.path(), name, found);
            }
        }
    }

    fn proton(runtimes: &Path, version: &str) -> PathBuf {
        let id = format!("proton-{version}");
        let folder = runtimes.join(&id);
        let executable = write(folder.join("proton"), "fixture, never execute");
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        write(folder.join("files/lib"), "0123456789");
        let record =
            json!({"id": id, "kind": "proton", "version": version, "executable": executable});
        write(folder.join("mygs-runtime.json"), &record.to_string());
        folder
    }

    /// An extension with a current and a previous version and its own data.
    fn extension(root: &Path, id: &str) -> PathBuf {
        let folder = root.join(id);
        write(folder.join("1.0/bin"), "previous");
        write(folder.join("2.0/bin"), "current");
        write(folder.join("data/save"), "progress");
        write(folder.join(".previous"), "1.0\n");
        write(folder.join(".current"), "2.0\n");
        folder
    }

    /// An environment with one stored snapshot; answers the snapshot's record.
    fn snapshot(store: &mygs_runners::EnvironmentStore, tree: &Path, id: &str) -> PathBuf {
        let profile = store.create(id, mygs_runners::WindowsArch::Win64).unwrap();
        fs::write(profile.prefix.join("save.dat"), b"progress").unwrap();
        let wine = write(tree.join(format!("wine-{id}")), "fixture never execute");
        fs::set_permissions(&wine, fs::Permissions::from_mode(0o700)).unwrap();
        let config = mygs_runners::CompatibilityConfig {
            default_runner: mygs_runners::RunnerKind::Wine,
            family: "wine".into(),
            version: wine.to_string_lossy().into_owned(),
            custom_runner_paths: vec![wine.clone()],
            ..Default::default()
        };
        let mut before = Vec::new();
        find(tree, "preparation.json", &mut before);
        store
            .prepare_runner(id, wine.to_str().unwrap(), "copy", &config, &|| false)
            .unwrap();
        let mut after = Vec::new();
        find(tree, "preparation.json", &mut after);
        after.retain(|path| !before.contains(path));
        assert_eq!(after.len(), 1, "one snapshot record for {id}");
        after.remove(0)
    }

    fn update(dir: &Path, digit: char, code: u64) -> PathBuf {
        let hash = digit.to_string().repeat(64);
        let info = json!({
            "package": "app.mygs.tv", "versionCode": code, "versionName": format!("0.{code}"),
            "signerSha256": "a".repeat(64), "sha256": hash, "size": 3
        });
        write(dir.join(format!("{hash}.json")), &info.to_string());
        write(dir.join(format!("{hash}.apk")), "apk")
    }

    /// One removable and one protected item per rule on a host with temporary roots: a dry
    /// pass reports the removable ones and changes nothing, a pass stopped after the first
    /// rule records no completion, and the next pass removes the rest and keeps every
    /// protected item.
    #[tokio::test]
    async fn a_pass_removes_one_item_per_rule_keeps_the_protected_ones_and_continues_after_a_stop()
    {
        let partial = Arc::new(Mutex::new(vec!["orphan".to_owned(), "paused".to_owned()]));
        let store = Partial(TestStore::new(), partial.clone());
        let store_id = store.identity().id.to_string();
        let fixture = registered_host(Box::new(store), Default::default(), false, false);
        let shared = page_host_for(&fixture).await;
        let tree = shared
            .options
            .library
            .data_home
            .parent()
            .unwrap()
            .to_owned();
        let data = mygs_library::layout::data(&shared.options.library.data_home);
        // A fixed pass time: every file time a rule reads is set below, none is the real
        // clock's.
        let now = std::time::UNIX_EPOCH + Duration::from_secs(2_000_000_000);
        let old = now - 40 * DAY;

        // R1: partial data without a job goes; a game with an unfinished job is left alone.
        let game = format!("{store_id}:paused");
        let jobs = shared.stores.registry();
        jobs.submit(
            JobKind::Download,
            &store_id,
            Some(game),
            None,
            None,
            json!({}),
        )
        .unwrap();
        // R2: a superseded GE-Proton never launched goes; the newest stays.
        let unused = proton(&data.join("runtimes"), "GE-Proton10-26");
        let newest = proton(&data.join("runtimes"), "GE-Proton10-27");
        changed(&unused.join("mygs-runtime.json"), old);
        changed(&newest.join("mygs-runtime.json"), now);
        // R3: the previous version goes 14 days after the current one was installed.
        let settled = extension(&shared.options.library.extensions, "emu-settled");
        let updated = extension(&shared.options.library.extensions, "emu-updated");
        changed(&settled.join(".current"), old);
        changed(&updated.join(".current"), now);
        // R4: a snapshot goes after 30 days.
        let config = shared.options.library.local_games.parent().unwrap();
        let environments = mygs_runners::EnvironmentStore::new(config.to_owned(), data.clone());
        let stale = snapshot(&environments, &tree, "stale");
        let recent = snapshot(&environments, &tree, "recent");
        changed(&stale, old);
        changed(&recent, now);
        // R5: a superseded update file goes after a day; the served one stays.
        let updates = data.join("client-updates");
        let superseded = update(&updates, 'c', 1);
        let served = update(&updates, 'd', 2);
        changed(&superseded, old);
        changed(&served, old);
        // R6: copies moved aside 30 days ago go; a live copy and a fresh folder stay.
        let copies = cloud_cleanup::roots(&data);
        let aside = write(
            copies[2].join(".removed-1/conflict-620-1/00000.save"),
            "save",
        );
        let live = write(copies[2].join("conflict-620-2/00000.save"), "save");
        let fresh = write(
            copies[1].join(".removed-1/conflict-620-3/00000.save"),
            "save",
        );
        changed(&copies[2].join(".removed-1"), old);
        changed(&copies[1].join(".removed-1"), now);
        // R7: an extension game's build retired 40 days ago goes; the current one stays.
        let builds = tree.join("games-location/emu/game");
        let retired = write(builds.join("old/bin/game"), "old build");
        let current = write(builds.join("cur/bin/game"), "current build");
        let old_secs = old.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        mygs_runners::update_game_settings(config, &"ab".repeat(32), |settings| {
            settings.builds = Some(mygs_runners::BuildRecord {
                folder: Some(builds.clone()),
                current: Some("cur".into()),
                retired: [("old".to_owned(), old_secs)].into(),
                ..Default::default()
            });
            Ok(())
        })
        .unwrap();

        let removable = [
            unused.clone(),
            settled.join("1.0"),
            stale.clone(),
            superseded.clone(),
            aside.clone(),
            retired.parent().unwrap().parent().unwrap().to_owned(),
        ];
        let protected = [
            newest,
            settled.join("2.0/bin"),
            settled.join("data/save"),
            updated.join("1.0/bin"),
            updated.join(".previous"),
            recent,
            served,
            live,
            fresh,
            current,
        ];
        let home = tree.join("home");
        let names = [
            "partial-downloads",
            "compatibility-tools",
            "extensions",
            "game-builds",
            "environment-snapshots",
            "update-files",
            "conflict-copies",
            "environment-dedupe",
        ];
        let counts = |report: &crate::host_daemon::storage_sweep::Report| -> Vec<(&str, u32)> {
            let rules = report.rules.iter();
            rules.map(|(name, swept)| (*name, swept.removed)).collect()
        };
        let each = |removed: [u32; 8]| names.into_iter().zip(removed).collect::<Vec<_>>();
        let sweeper = &shared.storage_sweep;

        // While an extension is installed or changed, the extensions rule waits for nothing
        // and does nothing.
        let installing = shared.install_lock.lock().await;
        let busy = sweeper
            .pass(rules(&shared, &home), now, true, Default::default())
            .await
            .unwrap();
        assert_eq!(counts(&busy), each([1, 1, 0, 1, 1, 1, 1, 0]));
        assert_eq!(busy.total.failed, 0);
        drop(installing);

        // The rule never raises the change mark, which would refuse a launch: asked while
        // the rule holds its gate (once per extension), the mark is down.
        struct Mark<'a>(&'a Shared, std::sync::atomic::AtomicU32);
        impl Stop for Mark<'_> {
            fn stop(&self) -> bool {
                use std::sync::atomic::Ordering;
                self.1.fetch_add(1, Ordering::SeqCst);
                assert!(!self.0.extension_changing.load(Ordering::SeqCst));
                false
            }
        }
        let mark = Mark(&shared, Default::default());
        assert_eq!(extensions_rule(&shared, None, now, true, &mark).failed, 0);
        assert!(mark.1.load(std::sync::atomic::Ordering::SeqCst) >= 3);

        // A dry pass names one item per rule and removes nothing.
        let dry = sweeper
            .pass(rules(&shared, &home), now, true, Default::default())
            .await
            .unwrap();
        assert_eq!(counts(&dry), each([1, 1, 1, 1, 1, 1, 1, 0]));
        assert_eq!((dry.total.failed, dry.total.stopped), (0, false));
        assert!(removable.iter().all(|path| path.exists()));
        assert_eq!(partial.lock().unwrap().len(), 2);

        // The machine gets busy after the first rule: the pass stops there.
        let stop = Arc::new(StopFlag::default());
        let mut stopped = rules(&shared, &home);
        stopped.insert(
            1,
            Rule {
                name: "busy",
                run: Box::new({
                    let stop = stop.clone();
                    move |_, _, _| {
                        stop.set();
                        Swept::default()
                    }
                }),
            },
        );
        let first = sweeper.pass(stopped, now, false, stop).await.unwrap();
        assert!(first.total.stopped);
        assert_eq!(counts(&first), [("partial-downloads", 1), ("busy", 0)]);
        assert_eq!(*partial.lock().unwrap(), ["paused"]);
        assert!(removable.iter().all(|path| path.exists()));
        assert_eq!(sweeper.last_completed(), None);

        // The next pass does the rest and is the one recorded.
        let second = sweeper
            .pass(rules(&shared, &home), now, false, Default::default())
            .await
            .unwrap();
        assert_eq!(counts(&second), each([0, 1, 1, 1, 1, 1, 1, 0]));
        assert_eq!((second.total.failed, second.total.stopped), (0, false));
        assert_eq!(second.total.bytes, dry.total.bytes - 7);
        for path in &removable {
            assert!(!path.exists(), "{} stays", path.display());
        }
        for path in &protected {
            assert!(path.exists(), "{} is gone", path.display());
        }
        assert!(!settled.join(".previous").exists());
        assert_eq!(*partial.lock().unwrap(), ["paused"]);
        assert_eq!(sweeper.last_completed(), Some(now));
        // Nothing is left behind and nothing more goes.
        let mut leftovers = Vec::new();
        for entry in walk(&tree) {
            let name = entry.file_name().unwrap().to_string_lossy().into_owned();
            if name.starts_with(".removing-") {
                leftovers.push(entry);
            }
        }
        assert_eq!(leftovers, Vec::<PathBuf>::new());
        let third = sweeper
            .pass(rules(&shared, &home), now, false, Default::default())
            .await
            .unwrap();
        assert_eq!(counts(&third), each([0; 8]));
    }

    fn walk(dir: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            found.push(entry.path());
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                found.extend(walk(&entry.path()));
            }
        }
        found
    }
}
