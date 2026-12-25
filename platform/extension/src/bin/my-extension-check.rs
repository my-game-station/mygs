//! `my-extension-check <extension folder> [data folder]`: starts the folder's adapter as MyGS
//! would, sends `hello`, then calls the read methods its types and features require once and
//! checks each reply's shape with the same validators the host uses. Prints one line per
//! failure and exits 1; prints `ok` and exits 0 when everything holds. The adapter's data
//! folder is a fresh temporary one unless given. Its `secret.*` calls are answered from memory
//! and dropped at exit, so no secret is kept anywhere. Nothing that changes an account or a game
//! is called (no sign-out, job, launch or install plan).
use mygs_extension::adapter::{Adapter, AdapterSpec, HostCalls};
use mygs_extension::manifest::{Manifest, Role};
use mygs_extension::protocol::{GameEntry, Hello, Roots, hello_params};
use mygs_extension::protocol3::{GameEntryV3, ModInfo, VersionInfo};
use mygs_page::Description;
use mygs_page::validate::{PageKind, sanitize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const T: Duration = Duration::from_secs(15);

/// `secret.get` and `secret.set` kept in memory for this run only.
#[derive(Default)]
struct MemorySecrets(Mutex<HashMap<String, String>>);

impl HostCalls for MemorySecrets {
    fn call(&self, _ext: &str, method: &str, params: Value) -> Result<Value, (String, String)> {
        let key = params["key"].as_str().unwrap_or_default().to_owned();
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match method {
            "secret.get" => Ok(json!({"value": map.get(&key)})),
            "secret.set" => {
                match params["value"].as_str() {
                    Some(v) => map.insert(key, v.to_owned()),
                    None => map.remove(&key),
                };
                Ok(json!({}))
            }
            _ => Err((
                "invalid-request".into(),
                format!("{method} is not a host call"),
            )),
        }
    }
}

struct Check {
    failures: Vec<String>,
}

impl Check {
    fn fail(&mut self, line: String) {
        self.failures.push(line);
    }

    /// One call; a failure line names the type and the method.
    async fn ask(&mut self, a: &Adapter, what: &str, method: &str, params: Value) -> Option<Value> {
        match a.call(method, params, T).await {
            Ok(v) => Some(v),
            Err(e) => {
                self.fail(format!("{what}: {method}: {e:#}"));
                None
            }
        }
    }

    /// `ok` is the reply's shape check; a failure is one line.
    fn shape(&mut self, what: &str, method: &str, ok: anyhow::Result<()>) {
        if let Err(e) = ok {
            self.fail(format!("{what}: {method}: invalid reply: {e:#}"));
        }
    }
}

fn field<'a>(v: &'a Value, key: &str) -> anyhow::Result<&'a str> {
    v[key]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("`{key}` must be a string"))
}

fn page(v: Value, kind: PageKind) -> anyhow::Result<()> {
    let (_, dropped) = sanitize(serde_json::from_value::<Description>(v)?, kind)?;
    anyhow::ensure!(dropped.is_empty(), "{}", dropped.join("; "));
    Ok(())
}

async fn games(c: &mut Check, a: &Adapter, hello: &Hello, roots: &Roots) {
    let what = "library";
    let Some(reply) = c.ask(a, what, "library.list", json!({})).await else {
        return;
    };
    let Some(list) = reply["games"].as_array() else {
        return c.fail(format!(
            "{what}: library.list: invalid reply: `games` must be a list"
        ));
    };
    let mut first: Option<GameEntryV3> = None;
    for (i, g) in list.iter().enumerate() {
        let checked = if hello.protocol >= 3 {
            serde_json::from_value::<GameEntryV3>(g.clone())
                .map_err(anyhow::Error::from)
                .and_then(|e| e.validate(roots).map(|()| e))
        } else {
            serde_json::from_value::<GameEntry>(g.clone())
                .map_err(anyhow::Error::from)
                .and_then(|base| {
                    base.validate(roots)?;
                    // Seen as protocol 3 with no shared features.
                    Ok(GameEntryV3 {
                        base,
                        inputs: Vec::new(),
                        build: None,
                        channels: Vec::new(),
                        mods: false,
                    })
                })
        };
        match checked {
            Ok(e) => {
                first.get_or_insert(e);
            }
            Err(e) => c.fail(format!("{what}: library.list: game #{i}: {e:#}")),
        }
    }
    if hello.has("page") {
        if let Some(v) = c.ask(a, "page", "page.describe", json!({})).await {
            c.shape("page", "page.describe", page(v, PageKind::Extension));
        }
        if let Some(g) = &first {
            let params = json!({"game": g.base.id});
            if let Some(v) = c.ask(a, "page", "page.describe", params).await {
                c.shape("page", "page.describe", page(v, PageKind::Game));
            }
        }
    }
    let Some(g) = first.filter(|_| hello.protocol >= 3) else {
        return;
    };
    let game = g.base.id.as_str();
    if let Some(channel) = g.channels.first() {
        let params = json!({"game": game, "channel": channel});
        if let Some(v) = c.ask(a, "versions", "versions.list", params.clone()).await {
            let ok = serde_json::from_value::<Vec<VersionInfo>>(v)
                .map_err(anyhow::Error::from)
                .and_then(|l| l.iter().try_for_each(VersionInfo::validate));
            c.shape("versions", "versions.list", ok);
        }
        if let Some(v) = c.ask(a, "versions", "updates.check", params).await {
            let ok = match &v["version"] {
                Value::Null | Value::String(_) => Ok(()),
                _ => Err(anyhow::anyhow!("`version` must be a string or null")),
            };
            c.shape("versions", "updates.check", ok);
        }
    }
    if !g.mods {
        return;
    }
    if let Some(v) = c.ask(a, "mods", "mods.list", json!({"game": game})).await {
        let ok = serde_json::from_value::<Vec<ModInfo>>(v)
            .map_err(anyhow::Error::from)
            .and_then(|l| l.iter().try_for_each(ModInfo::validate));
        c.shape("mods", "mods.list", ok);
    }
}

async fn store(c: &mut Check, a: &Adapter, hello: &Hello) {
    let what = "store";
    let account = hello
        .store
        .as_ref()
        .is_some_and(|s| s.capabilities.iter().any(|w| w == "account"));
    if account {
        if let Some(v) = c.ask(a, what, "account.get", json!({})).await {
            c.shape(what, "account.get", field(&v, "state").map(drop));
        }
        let start = json!({"input": {"input": "start"}});
        if let Some(v) = c.ask(a, what, "account.sign_in_step", start).await {
            c.shape(what, "account.sign_in_step", field(&v, "step").map(drop));
            // Leave no sign-in open.
            let cancel = json!({"input": {"input": "cancel"}});
            c.ask(a, what, "account.sign_in_step", cancel).await;
        }
    }
    if let Some(v) = c.ask(a, what, "store.library", json!({})).await {
        let ok = match v["games"].as_array() {
            Some(list) => list.iter().try_for_each(|g| {
                field(g, "id")?;
                field(g, "title").map(drop)
            }),
            None => Err(anyhow::anyhow!("`games` must be a list")),
        };
        c.shape(what, "store.library", ok);
    }
}

async fn run(c: &mut Check, folder: &Path, manifest: Manifest, data: PathBuf) {
    let spec = AdapterSpec {
        program: folder.join(&manifest.adapter),
        data_dir: data.clone(),
        manifest: manifest.clone(),
    };
    let (events, _keep) = tokio::sync::broadcast::channel(64);
    let adapter = match Adapter::spawn(&spec, events, Arc::new(MemorySecrets::default())) {
        Ok(a) => a,
        Err(e) => return c.fail(format!("adapter: {e:#}")),
    };
    let Some(reply) = c.ask(&adapter, "adapter", "hello", hello_params()).await else {
        return;
    };
    let hello = match serde_json::from_value::<Hello>(reply) {
        Ok(h) => h,
        Err(e) => return c.fail(format!("adapter: hello: invalid reply: {e}")),
    };
    match hello.validate(&manifest) {
        Ok(warnings) => warnings.iter().for_each(|w| eprintln!("warning: {w}")),
        Err(e) => return c.fail(format!("adapter: hello: {e:#}")),
    }
    let roles = manifest.roles();
    let roots = Roots {
        install: folder.to_path_buf(),
        data,
        user: Vec::new(),
        generated: Default::default(),
        builds: Vec::new(),
        games: Vec::new(),
    };
    if roles.contains(&Role::Emulator) || roles.contains(&Role::Launcher) || hello.has("library") {
        games(c, &adapter, &hello, &roots).await;
    }
    if roles.contains(&Role::Store) {
        store(c, &adapter, &hello).await;
    }
    adapter.kill();
}

fn check(folder: &Path, data: Option<PathBuf>) -> Vec<String> {
    let mut c = Check {
        failures: Vec::new(),
    };
    let manifest = std::fs::read_to_string(folder.join(mygs_extension::manifest::FILE))
        .map_err(anyhow::Error::from)
        .and_then(|t| Manifest::parse(&t));
    let manifest = match manifest {
        Ok(m) if m.usable() => m,
        Ok(m) => {
            return vec![format!(
                "manifest: protocol {} is not supported",
                m.protocol
            )];
        }
        Err(e) => return vec![format!("manifest: {e:#}")],
    };
    let temp = match data {
        Some(_) => None,
        None => match tempfile::tempdir() {
            Ok(t) => Some(t),
            Err(e) => return vec![format!("data folder: {e}")],
        },
    };
    let data = data.unwrap_or_else(|| temp.as_ref().unwrap().path().to_path_buf());
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => return vec![format!("runtime: {e}")],
    };
    runtime.block_on(run(&mut c, folder, manifest, data));
    c.failures
}

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let Some(folder) = args.next() else {
        eprintln!("usage: my-extension-check <extension folder> [data folder]");
        return ExitCode::from(2);
    };
    let failures = check(&folder, args.next());
    for f in &failures {
        println!("{f}");
    }
    if failures.is_empty() {
        println!("ok");
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
