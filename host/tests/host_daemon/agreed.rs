//! The owner agrees to exactly one release: these files of this commit under this tag. Anything
//! else is refused before a download, at the first try, a retry and after a restart.
use super::recomp_changes::tree;
use super::test_releases::{mark_all, only_tests};
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
};

const OLD: &str = r#"{"format":1,"name":"Sample","start":{"program":["ExampleGame"]}}"#;

/// Counts package downloads; release lists wait while `hold` is set, with the install lock held.
struct Watched {
    inner: DirFetch,
    downloads: Arc<AtomicUsize>,
    hold: Arc<AtomicBool>,
    waiting: Arc<AtomicBool>,
}

impl mygs_extension::install::Fetch for Watched {
    fn bytes(&self, url: &str, limit: u64) -> anyhow::Result<Vec<u8>> {
        while url.contains("/releases?") && self.hold.load(SeqCst) {
            self.waiting.store(true, SeqCst);
            std::thread::sleep(Duration::from_millis(20));
        }
        self.inner.bytes(url, limit)
    }
    fn file(&self, url: &str, dest: &Path, limit: u64) -> anyhow::Result<()> {
        self.downloads.fetch_add(1, SeqCst);
        self.inner.file(url, dest, limit)
    }
}

/// An installed extension with version 1.0.0 and the project its updates come from.
struct Project {
    id: &'static str,
    repo: &'static str,
    /// What its tags start with.
    v: &'static str,
    base: PathBuf,
    gh: PathBuf,
}

impl Project {
    fn native(f: &Fixture) -> Self {
        Self {
            id: "testemu",
            repo: "r",
            v: "v",
            base: f.base.clone(),
            gh: f.base.join("fx-testemu/gh"),
        }
    }
    fn recomp(f: &Fixture) -> Self {
        let project = Self {
            id: "sample-recomp",
            repo: "Sample_Recomp",
            v: "",
            base: f.base.clone(),
            gh: f.base.join("recomp-forge"),
        };
        project.publish('a', "1.0.0", 0);
        project
    }
    fn url(&self) -> String {
        format!("https://github.com/o/{}", self.repo)
    }
    /// The release `version` at commit `sha`; another `build` is another package.
    fn publish(&self, sha: char, version: &str, build: u8) {
        let sha = sha.to_string().repeat(40);
        if self.id == "testemu" {
            put(&self.base, "fx-testemu/tree/build", &[build]);
            publish_release(&self.base, "testemu", version, &sha, false);
        } else {
            self.publish_files(&sha, version, OLD, OLD, &[build]);
        }
    }
    fn publish_files(&self, sha: &str, version: &str, shown: &str, own: &str, build: &[u8]) {
        let game: &[u8] = b"#!/bin/sh\necho game\n";
        publish_recomp_release_with_archive(
            &self.base,
            "o",
            self.repo,
            sha,
            version,
            false,
            shown,
            own,
            true,
            &[("ExampleGame", game, 0o755), ("build", build, 0o644)],
        );
    }
    /// The install of `version` with what an inspect shows now.
    async fn update(&self, host: &Host, version: &str) -> Value {
        let tag = format!("{}{version}", self.v);
        let mut request = json!({"type": "extensions.install_release", "id": self.id,
            "tag": tag, "confirm_runs_as_user": true});
        request["agreed"] = host.agree(&request).await;
        assert_eq!(request["agreed"]["tag"], tag, "{request}");
        request
    }
    async fn check(&self, host: &Host) -> Value {
        let check = json!({"type": "extensions.check_updates", "id": self.id});
        host.op(check).await["updates"][self.id].clone()
    }
    async fn listed(&self, host: &Host) -> Value {
        let list = host.op(json!({"type": "extensions.list"})).await;
        let mut all = list["extensions"].as_array().unwrap().iter();
        all.find(|e| e["id"] == self.id).unwrap().clone()
    }
    async fn notice(&self, host: &Host) -> Value {
        let all = host.op(json!({"type": "notifications.list"})).await;
        let mut all = all["notifications"].as_array().unwrap().iter();
        let key = format!("extension-update:{}", self.id);
        all.find(|n| n["key"] == key && n["resolved"] == false)
            .unwrap()
            .clone()
    }
    /// Every installed file, without what a check writes.
    fn files(&self, host: &Host) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let ext = host.f.inputs.extensions.join(self.id);
        let mut files = tree(&ext);
        files.retain(|path, _| {
            let rel = path.strip_prefix(&ext).unwrap();
            !rel.starts_with("data") && rel != ".update.json" && rel != ".releases.json"
        });
        files.extend(tree(&self.base.join("games")));
        files
    }
}

struct Watch {
    downloads: Arc<AtomicUsize>,
    hold: Arc<AtomicBool>,
    waiting: Arc<AtomicBool>,
}

async fn serve(f: Fixture, gh: &Path) -> (Host, Watch) {
    let watch = Watch {
        downloads: Default::default(),
        hold: Default::default(),
        waiting: Default::default(),
    };
    let config = host_daemon::extensions::InstallerConfig {
        fetch: Arc::new(Watched {
            inner: DirFetch(gh.to_path_buf()),
            downloads: watch.downloads.clone(),
            hold: watch.hold.clone(),
            waiting: watch.waiting.clone(),
        }),
        ..fixture_installer_config(PathBuf::new())
    };
    let host = sockets_up(start_full(f, false, None, None, timing(), config)).await;
    (host, watch)
}

/// Both kinds of project, each installed at 1.0.0 on its own host.
async fn projects() -> Vec<(Project, Host, Watch)> {
    let mut all = Vec::new();
    for kind in [Project::native, Project::recomp] {
        let f = fixture();
        local_host_profile(&f);
        recomp_location(&f);
        let project = kind(&f);
        let (host, watch) = serve(f, &project.gh).await;
        if project.id == "sample-recomp" {
            let (_, installed) = recomp_inspect_and_install(&host, &project.url()).await;
            assert_eq!(installed["ok"], true, "{installed}");
        }
        fs::write(host.f.data.join("version"), "1.1.0").unwrap();
        watch.downloads.store(0, SeqCst);
        all.push((project, host, watch));
    }
    all
}

/// What the owner reads in the notification of a job that waits.
async fn asked_with(host: &Host, id: &str) -> Value {
    let key = format!("job:{id}:needs_owner");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let all = host.op(json!({"type": "notifications.list"})).await;
        let mut all = all["notifications"].as_array().unwrap().iter();
        if let Some(n) = all.find(|n| n["key"] == key && n["resolved"] == false) {
            return n["body"].clone();
        }
        assert!(Instant::now() < deadline, "no notification for {id}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn changed(reply: &Value) {
    assert_eq!(reply["error"]["code"], "release-changed", "{reply}");
}

/// The job a request started, once it ended.
async fn ended(host: &Host, request: &Value) -> Value {
    let started = host.op(request.clone()).await;
    assert_eq!(started["ok"], true, "{started}");
    finished_job(host, started["job_id"].as_str().unwrap()).await
}

fn refused(job: &Value) -> &str {
    assert_eq!(job["phase"]["state"], "failed", "{job}");
    assert_eq!(job["last_error_code"], "release-changed", "{job}");
    assert_eq!(job["last_error"], "conflict", "{job}");
    job["id"].as_str().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replaced_package_or_a_moved_tag_is_never_installed() {
    for (project, mut host, mut watch) in projects().await {
        project.publish('b', "1.1.0", 0);
        let offer = project.check(&host).await;
        let shown = project.update(&host, "1.1.0").await;
        assert_eq!(offer["agreed"], shown["agreed"], "{offer}");
        let before = project.files(&host);
        for (sha, build) in [('b', 1), ('c', 1)] {
            // Between the offer and Update: another package, then another commit.
            let update = project.update(&host, "1.1.0").await;
            project.publish(sha, "1.1.0", build + sha as u8);
            let job = ended(&host, &update).await;
            let last = refused(&job);
            // A retry compares again.
            let again = host.op(json!({"type": "jobs.resume", "id": last})).await;
            refused(&finished_job(&host, again["id"].as_str().unwrap()).await);
            // Between inspect and a direct install.
            let mut direct = json!({"type": "extensions.install", "url": project.url(),
                "confirm_runs_as_user": true});
            direct["agreed"] = update["agreed"].clone();
            changed(&host.op(direct).await);
        }
        // Between the queue and the run: a check has the install lock meanwhile.
        let update = project.update(&host, "1.1.0").await;
        watch.hold.store(true, SeqCst);
        let check = {
            let control = host.control();
            let request = json!({"type": "extensions.check_updates", "id": project.id});
            tokio::spawn(async move { wire::call(&control, &request).await })
        };
        let waiting = watch.waiting.clone();
        wait_for("the check never started", || waiting.load(SeqCst)).await;
        let queued = host.op(update).await;
        project.publish('c', "1.1.0", 9);
        watch.hold.store(false, SeqCst);
        let _ = check.await;
        let last =
            refused(&finished_job(&host, queued["job_id"].as_str().unwrap()).await).to_owned();
        assert_eq!(watch.downloads.load(SeqCst), 0);

        // After a restart.
        host.shutdown().await.unwrap();
        (host, watch) = serve(host.f, &project.gh).await;
        let again = host.op(json!({"type": "jobs.resume", "id": last})).await;
        assert_eq!(again["ok"], true, "{again}");
        refused(&finished_job(&host, again["id"].as_str().unwrap()).await);
        assert_eq!(watch.downloads.load(SeqCst), 0);
        assert_eq!(project.files(&host), before);

        // Agreed to as it is now, it installs.
        let done = ended(&host, &project.update(&host, "1.1.0").await).await;
        assert_eq!(done["phase"]["state"], "completed", "{done}");
        assert_eq!(watch.downloads.load(SeqCst), 1);
        host.shutdown().await.unwrap();
    }
}

/// The offer that led to a refused update is out of date: it names nothing to agree to until a
/// check read the release again, also when the next check fails.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_update_forgets_what_its_offer_agreed_to() {
    for (project, mut host, _) in projects().await {
        project.publish('b', "1.1.0", 0);
        let offer = project.check(&host).await;
        assert!(offer["agreed"].is_object(), "{offer}");
        let posted = project.notice(&host).await;
        assert_eq!(posted["action"]["target"]["agreed"], offer["agreed"]);
        let update = project.update(&host, "1.1.0").await;
        project.publish('b', "1.1.0", 1);
        refused(&ended(&host, &update).await);
        // The same notification, without what was refused: no new time, count or banner.
        let mut silent = posted;
        silent["action"]["target"]["agreed"] = json!(null);
        assert_eq!(project.notice(&host).await, silent);
        let list = project.gh.join(format!("api/repos/o/{}", project.repo));
        let away = project.gh.join("away");
        fs::rename(&list, &away).unwrap();
        fs::create_dir_all(list.join("releases?per_page=100")).unwrap();
        fs::write(list.join("releases?per_page=100/_"), "broken").unwrap();
        project.check(&host).await;
        let listed = project.listed(&host).await;
        assert_eq!(listed["update"]["version"], "1.1.0", "{listed}");
        assert_eq!(listed["update"]["agreed"], Value::Null, "{listed}");
        fs::remove_dir_all(&list).unwrap();
        fs::rename(&away, &list).unwrap();
        let offer = project.check(&host).await;
        assert_eq!(
            offer["agreed"],
            project.update(&host, "1.1.0").await["agreed"]
        );
        // Refused at once, for a value that names another release.
        let mut other = update;
        other["agreed"]["tag"] = json!("9.9.9");
        changed(&host.op(other).await);
        let listed = project.listed(&host).await;
        assert_eq!(listed["update"]["agreed"], Value::Null, "{listed}");
        host.shutdown().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_install_needs_exactly_what_was_shown() {
    for (project, mut host, watch) in projects().await {
        project.publish('b', "1.1.0", 0);
        let before = project.files(&host);
        let update = project.update(&host, "1.1.0").await;
        let agreed = &update["agreed"];
        let with = |field: &str, value: Value| {
            let mut other = agreed.clone();
            other[field] = value;
            other
        };
        let mut direct = json!({"type": "extensions.install", "url": project.url(),
            "confirm_runs_as_user": true});
        for bad in [
            json!(null),
            json!("yes"),
            json!({}),
            with("commit", json!(null)),
        ] {
            for request in [&update, &direct] {
                let mut request = request.clone();
                request["agreed"] = bad.clone();
                changed(&host.op(request).await);
            }
        }
        direct["agreed"] = with("repository", json!("github.com/o/other"));
        changed(&host.op(direct.clone()).await);
        for other in [
            with("repository", json!("github.com/o/other")),
            with("prerelease", json!(null)),
            with("file", json!({"name": "other", "sha256": "0".repeat(64)})),
            with("method", json!("source")),
        ] {
            let mut request = update.clone();
            request["agreed"] = other;
            let reply = host.op(request).await;
            match reply["job_id"].as_str() {
                Some(id) => {
                    refused(&finished_job(&host, id).await);
                }
                None => changed(&reply),
            }
        }
        // Another release of the project under this tag.
        let mut other = update.clone();
        other["agreed"] = project.update(&host, "1.0.0").await["agreed"].clone();
        changed(&host.op(other).await);
        assert_eq!(watch.downloads.load(SeqCst), 0);
        assert_eq!(project.files(&host), before);

        // Shown as a test release and stable now: only with the same files.
        only_tests(&project.gh, project.repo);
        let tested = project.update(&host, "1.1.0").await;
        assert_eq!(tested["agreed"]["prerelease"], true, "{tested}");
        refused(&ended(&host, &update).await);
        mark_all(&project.gh, project.repo, false);
        project.publish('b', "1.1.0", 1);
        refused(&ended(&host, &tested).await);
        only_tests(&project.gh, project.repo);
        let tested = project.update(&host, "1.1.0").await;
        mark_all(&project.gh, project.repo, false);
        let done = ended(&host, &tested).await;
        assert_eq!(done["phase"]["state"], "completed", "{done}");
        host.shutdown().await.unwrap();
    }
}

/// A version kept on this machine is switched to when it is the release agreed to. Another build
/// of it is downloaded and takes its place.
#[tokio::test(flavor = "multi_thread")]
async fn a_kept_version_of_another_build_is_replaced_not_switched_to() {
    let f = fixture();
    recomp_location(&f);
    let project = Project::native(&f);
    project.publish('b', "1.1.0", 0);
    let (mut host, watch) = serve(f, &project.gh).await;
    let kept = project.update(&host, "1.0.0").await;
    fs::write(host.f.data.join("version"), "1.1.0").unwrap();
    let done = ended(&host, &project.update(&host, "1.1.0").await).await;
    assert_eq!(done["phase"]["state"], "completed", "{done}");
    // The commit of the kept copy, with a package that never existed.
    let mut repacked = kept.clone();
    repacked["agreed"]["file"]["sha256"] = json!("0".repeat(64));
    let before = project.files(&host);
    refused(&ended(&host, &repacked).await);
    assert_eq!(project.files(&host), before);

    // Published again: the new build is agreed to, downloaded and installed.
    project.publish('d', "1.0.0", 7);
    let again = project.update(&host, "1.0.0").await;
    fs::write(host.f.data.join("version"), "1.0.0").unwrap();
    watch.downloads.store(0, SeqCst);
    let done = ended(&host, &again).await;
    assert_eq!(done["phase"]["state"], "completed", "{done}");
    assert_eq!(watch.downloads.load(SeqCst), 1);
    assert_eq!(installed_version(&host).await, "1.0.0");
    let build = host.f.inputs.extensions.join("testemu/1.0.0/build");
    assert_eq!(fs::read(build).unwrap(), [7]);

    // The kept 1.1.0 is the one agreed to: no download.
    let done = ended(&host, &project.update(&host, "1.1.0").await).await;
    assert_eq!(done["phase"]["state"], "completed", "{done}");
    assert_eq!(watch.downloads.load(SeqCst), 1);
    assert_eq!(installed_version(&host).await, "1.1.0");
    host.shutdown().await.unwrap();
}

/// One release is inspected by address or by an installed extension, with the same answer.
#[tokio::test(flavor = "multi_thread")]
async fn one_release_is_inspected_by_address_or_extension() {
    let f = fixture();
    let project = Project::native(&f);
    project.publish('b', "1.1.0", 0);
    let (mut host, _) = serve(f, &project.gh).await;
    let by = |fields: Value| {
        let mut request = json!({"type": "extensions.inspect", "tag": "v1.0.0"});
        let fields = fields.as_object().unwrap().clone();
        request.as_object_mut().unwrap().extend(fields);
        request
    };
    let id = host.op(by(json!({"id": "testemu"}))).await;
    assert_eq!(id["summary"]["tag"], "v1.0.0", "{id}");
    assert_eq!(id["summary"]["agreed"]["commit"], SHA, "{id}");
    let url = host.op(by(json!({"url": project.url()}))).await;
    assert_eq!(url["summary"], id["summary"]);
    for (bad, error) in [
        (json!({"id": "testemu", "tag": null}), "Invalid request."),
        (
            json!({"id": "testemu", "url": project.url()}),
            "Invalid request.",
        ),
        (json!({"id": "../x"}), "Invalid request."),
        (json!({}), "Enter a repository URL."),
    ] {
        let reply = host.op(by(bad)).await;
        assert_eq!(reply, json!({"ok": false, "error": error}));
    }
    let unknown = host.op(by(json!({"id": "nope"}))).await;
    assert_eq!(unknown["ok"], false, "{unknown}");
    host.shutdown().await.unwrap();
}

/// The launcher file of a version that starts a program and a setup step that leave a mark.
fn marking(program: &str, argument: &str) -> String {
    json!({"format": 1, "name": "Sample",
        "prepare": {"program": ["Setup"], "done": ["{data}/done"]},
        "start": {"program": [program], "args": [argument]}})
    .to_string()
}

/// An update that starts other programs asks once, compared with the installed version. Nothing
/// of it runs or stays before the yes, and a no leaves the installed version as it was.
#[tokio::test(flavor = "multi_thread")]
async fn an_update_that_starts_other_programs_asks_first() {
    let f = fixture();
    local_host_profile(&f);
    let location = recomp_location(&f);
    let project = Project::recomp(&f);
    let (mut host, _) = serve(f, &project.gh).await;
    let (_, installed) = recomp_inspect_and_install(&host, &project.url()).await;
    assert_eq!(installed["ok"], true, "{installed}");
    let mark = project.base.join("ran");
    let script = format!("#!/bin/sh\ntouch '{}'\n", mark.display());
    let publish = |sha: &str, version: &str, own: &str, more: &[u8]| {
        publish_recomp_release_with_archive(
            &project.base,
            "o",
            project.repo,
            &sha.repeat(40),
            version,
            false,
            own,
            own,
            true,
            &[
                ("Other", script.as_bytes(), 0o755),
                ("Setup", script.as_bytes(), 0o755),
                ("build", more, 0o644),
            ],
        );
    };
    let plan = async |host: &Host| {
        let reload = json!({"type": "reload-library", "wait": true});
        assert_eq!(host.op(reload).await, json!({"ok": true}));
        let game = recomp_game_id("sample-recomp");
        let (game, _) =
            launch_resolver::resolve_local_planned(&host.api(), &local_client(), &game, None, None)
                .await
                .unwrap();
        (game.executable, game.args)
    };
    let own = marking("Other", "--one");
    publish("b", "2.0.0", &own, b"0");
    let offer = project.check(&host).await;
    assert!(offer["agreed"]["file"].is_object(), "{offer}");
    assert_eq!(offer["agreed"]["launcher"], Value::Null, "{offer}");
    let started = |offer: &Value| {
        json!({"type": "extensions.install_release", "id": project.id,
            "tag": offer["tag"], "agreed": offer["agreed"], "confirm_runs_as_user": true})
    };
    let before = (project.files(&host), plan(&host).await);
    let entry = project.listed(&host).await;
    let same = async |host: &Host| {
        assert!(!mark.exists());
        assert!(!location.join("Recomps/sample-recomp.staging").exists());
        assert_eq!((project.files(host), plan(host).await), before);
    };
    let asked = async |host: &Host, id: &str| {
        let job = job_in_phase(host, id, "needs_owner", None).await;
        assert_eq!(job["last_error_code"], "recomp-file-changed", "{job}");
        assert_eq!(job["changes"]["against"], "installed", "{job}");
        assert_eq!(job["changes"]["items"][0]["kind"], "programs", "{job}");
        assert_eq!(job["changes"]["file"], sha256_hex(&own), "{job}");
        same(host).await;
    };
    let id = host.op(started(&offer)).await["job_id"]
        .as_str()
        .unwrap()
        .to_owned();
    asked(&host, &id).await;
    assert_eq!(
        asked_with(&host, &id).await,
        "This update may run differently than the installed version."
    );
    let (_, jobs) = paired_job_request(&host, "GET", "/mygs/v1/jobs", json!(null)).await;
    assert!(!jobs.to_string().contains("against"), "{jobs}");
    host.op(json!({"type": "jobs.cancel", "id": id})).await;
    finished_job(&host, &id).await;
    same(&host).await;
    assert_eq!(project.listed(&host).await, entry);

    // The yes is for these files: a package replaced after the question is refused.
    let id = host.op(started(&offer)).await["job_id"]
        .as_str()
        .unwrap()
        .to_owned();
    asked(&host, &id).await;
    publish("b", "2.0.0", &own, b"1");
    let yes = |id: &str| json!({"type": "jobs.resume", "id": id, "accept_file": sha256_hex(&own)});
    host.op(yes(&id)).await;
    refused(&finished_job(&host, &id).await);
    same(&host).await;

    let offer = project.check(&host).await;
    let id = host.op(started(&offer)).await["job_id"]
        .as_str()
        .unwrap()
        .to_owned();
    asked(&host, &id).await;
    host.op(yes(&id)).await;
    let done = finished_job(&host, &id).await;
    assert_eq!(done["phase"]["state"], "completed", "{done}");
    assert!(!mark.exists());

    // The same programs again: no second question, whatever else the project says about itself.
    publish("c", "3.0.0", &marking("Other", "--two"), b"0");
    let offer = project.check(&host).await;
    assert!(offer["agreed"]["launcher"].is_string(), "{offer}");
    let done = ended(&host, &started(&offer)).await;
    assert_eq!(done["phase"]["state"], "completed", "{done}");
    host.shutdown().await.unwrap();
}

/// Without the programs a first install is refused, and an update still asks about a package
/// that differs from its project.
#[tokio::test(flavor = "multi_thread")]
async fn unseen_programs_are_only_for_an_update() {
    let f = fixture();
    recomp_location(&f);
    let project = Project::recomp(&f);
    let (mut host, _) = serve(f, &project.gh).await;
    let mut first = json!({"type": "extensions.install_release", "url": project.url(),
        "tag": "1.0.0", "confirm_runs_as_user": true});
    first["agreed"] = host.agree(&first).await;
    first["agreed"]["launcher"] = json!(null);
    refused(&ended(&host, &first).await);
    let mut direct = first;
    direct["type"] = json!("extensions.install");
    changed(&host.op(direct).await);

    let (_, installed) = recomp_inspect_and_install(&host, &project.url()).await;
    assert_eq!(installed["ok"], true, "{installed}");
    let own = r#"{"format":1,"name":"Sample","start":{"program":["ExampleGame"],"env":{"LD_PRELOAD":"x.so"}}}"#;
    project.publish_files(&"b".repeat(40), "2.0.0", OLD, own, b"0");
    let mut update = project.update(&host, "2.0.0").await;
    update["agreed"]["launcher"] = json!(null);
    let id = host.op(update).await["job_id"].as_str().unwrap().to_owned();
    let job = job_in_phase(&host, &id, "needs_owner", None).await;
    assert_eq!(job["changes"]["against"], "shown", "{job}");
    assert_eq!(asked_with(&host, &id).await, "The release changed");
    assert_eq!(job["changes"]["items"][0]["label"], "LD_PRELOAD", "{job}");

    // The project's own file is another one since the question: its answer no longer counts.
    let raw = format!(
        "raw/o/Sample_Recomp/{}/recomplauncher.json/_",
        "b".repeat(40)
    );
    let args = OLD.replace(
        "[\"ExampleGame\"]",
        "[\"ExampleGame\"],\"args\":[\"--one\"]",
    );
    assert_ne!(args, OLD);
    put(&project.gh, &raw, args.as_bytes());
    let yes = json!({"type": "jobs.resume", "id": id, "accept_file": sha256_hex(own)});
    assert_eq!(host.op(yes.clone()).await, json!({"ok": true}));
    let job = job_in_phase(&host, &id, "needs_owner", None).await;
    assert_eq!(job["changes"]["items"][0]["old"], "--one", "{job}");
    host.op(yes).await;
    let done = finished_job(&host, &id).await;
    assert_eq!(done["phase"]["state"], "completed", "{done}");
    host.shutdown().await.unwrap();
}

/// Repair brings back the recorded files, never others under the same version.
#[tokio::test(flavor = "multi_thread")]
async fn a_repair_brings_back_only_the_recorded_files() {
    let f = fixture();
    recomp_location(&f);
    let project = Project::recomp(&f);
    let (mut host, _) = serve(f, &project.gh).await;
    let (_, installed) = recomp_inspect_and_install(&host, &project.url()).await;
    assert_eq!(installed["ok"], true, "{installed}");
    let mut repair = json!({"type": "extensions.install", "url": project.url(),
        "confirm_runs_as_user": true, "repair": true});
    let repaired = host.agreed_op(repair.clone()).await;
    assert_eq!(repaired["ok"], true, "{repaired}");
    let before = project.files(&host);
    for (sha, build) in [('a', 7), ('b', 8)] {
        project.publish(sha, "1.0.0", build);
        // Also when the owner was shown the new files.
        repair["agreed"] = host.agree(&repair).await;
        assert!(repair["agreed"].is_object());
        changed(&host.op(repair.clone()).await);
        assert_eq!(project.files(&host), before);
    }
    host.shutdown().await.unwrap();
}

/// An app that cannot mark test releases gets none in the list of a project with only those.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_app_gets_no_test_release_in_a_list() {
    let f = fixture();
    let project = Project::native(&f);
    project.publish('b', "1.1.0", 0);
    only_tests(&project.gh, project.repo);
    let (mut host, _) = serve(f, &project.gh).await;
    let mut inspect = json!({"type": "extensions.inspect", "id": "testemu", "tag": "v1.1.0"});
    let old = host.op(inspect.clone()).await;
    assert_eq!(old["releases"], json!([]), "{old}");
    inspect["test_releases"] = json!(true);
    let new = host.op(inspect).await;
    assert_eq!(new["releases"][0]["tag"], "v1.1.0", "{new}");
    host.shutdown().await.unwrap();
}
