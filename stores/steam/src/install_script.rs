//! Steam install scripts (`installscript.vdf`): the first-run steps Steam applies to a
//! Windows game. MyGS runs them itself in the game's own prefix before its first launch,
//! with the game's compatibility tool. Our own reader of the KeyValues
//! layout; Valve's evaluator is not used. Only section and step names are logged.
use crate::{state_files, vdf};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// All steps of one launch share this window; the preparation window is 180 seconds.
const LIMIT: Duration = Duration::from_secs(150);
/// Installer results that mean "installed": success, restart required (3010) and a newer
/// version already present (1638), as Wine reports them (low eight bits).
const ACCEPTED: [i32; 3] = [0, 3010 & 0xff, 1638 & 0xff];
const REG: &str = "C:\\windows\\system32\\reg.exe";
const RECORD_VERSION: u32 = 1;

/// What a launch needs to apply a game's install scripts; built from the owned library at
/// resolution and handed to preparation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setup {
    /// Absolute script paths inside the installation.
    pub scripts: Vec<PathBuf>,
    #[serde(default)]
    pub shared: Vec<SharedScripts>,
    pub language: String,
    pub install: PathBuf,
    /// The game executable in the launch arguments: what comes before it is the tool.
    pub game: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedScripts {
    pub app: String,
    #[serde(default)]
    pub depot_manifests: BTreeMap<String, String>,
    pub install: PathBuf,
    pub scripts: Vec<PathBuf>,
}

/// Values substituted for Steam's `%TOKEN%`s.
pub struct Tokens<'a> {
    /// The installation as the prefix sees it (`Z:\...`).
    pub install: &'a str,
    pub language: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RegValue {
    /// Empty for the key's default value.
    pub name: String,
    pub kind: &'static str,
    pub data: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Registry {
        key: String,
        values: Vec<RegValue>,
    },
    Run {
        name: String,
        has_run_key: Option<String>,
        /// Program and its arguments, in order (`process 1`, `command 1`, ...).
        commands: Vec<(String, Vec<String>)>,
    },
}

impl Step {
    fn label(&self) -> String {
        match self {
            Self::Registry { .. } => "Registry".into(),
            Self::Run { name, .. } => clean(name),
        }
    }
}

/// A name from the script as it may be logged or shown: no control characters, 64 at most.
fn clean(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).take(64).collect()
}

/// Splits a Windows command line the way `CommandLineToArgvW` splits its arguments: quotes
/// group, `\"` is a literal quote, `""` inside quotes is a quote, other backslashes stay.
fn windows_arguments(line: &str) -> Vec<String> {
    let (mut args, mut current, mut quoted, mut started) = (vec![], String::new(), false, false);
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' => {
                let run = chars[i..].iter().take_while(|&&c| c == '\\').count();
                i += run;
                if chars.get(i) == Some(&'"') {
                    current.extend(std::iter::repeat_n('\\', run / 2));
                    if run % 2 == 1 {
                        current.push('"');
                        i += 1;
                    }
                } else {
                    current.extend(std::iter::repeat_n('\\', run));
                }
                started = true;
                continue;
            }
            '"' if quoted && chars.get(i + 1) == Some(&'"') => {
                current.push('"');
                i += 1;
            }
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    args.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            c => {
                current.push(c);
                started = true;
            }
        }
        i += 1;
    }
    if started {
        args.push(current);
    }
    args
}

/// A DWORD as Steam writes it: decimal, `0x` hex, or negative (two's complement).
fn dword(data: &str) -> Option<u32> {
    let data = data.trim();
    match data.get(..2) {
        Some("0x" | "0X") => u32::from_str_radix(&data[2..], 16).ok(),
        _ => data
            .parse::<i64>()
            .ok()
            .filter(|n| (i64::from(i32::MIN)..=i64::from(u32::MAX)).contains(n))
            .map(|n| n as u32),
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Script {
    pub steps: Vec<Step>,
    /// Sections (and registry value kinds) MyGS does not apply, by name.
    pub ignored: Vec<String>,
}

fn get<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    map.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

fn substitute(text: &str, tokens: &Tokens) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let value = match after[..end].to_ascii_uppercase().as_str() {
            "INSTALLDIR" => Some(tokens.install),
            "ROOTDRIVE" => Some("C:"),
            "LANGUAGE" => Some(tokens.language),
            _ => None,
        };
        match value {
            Some(value) => {
                out.push_str(value);
                rest = &after[end + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Reads an install script. Values are taken for the game's language: a value may be one
/// string, or one string per language (`"Language" { "english" "en" }`), or a language may
/// hold its own values (`"english" { "Language" "en" }`).
/// shortcut: sections and entries apply in name order (the KeyValues map is sorted), not
/// file order; keep file order if a game's steps turn out to depend on it.
pub fn parse(bytes: &[u8], tokens: &Tokens) -> Result<Script> {
    let root = vdf::parse(bytes).context("The install script is not valid KeyValues")?;
    let body = get(&root, "InstallScript")
        .and_then(Value::as_object)
        .context("The file is not an install script")?;
    let mut script = Script::default();
    let text = |value: &str| substitute(value, tokens);
    for (section, content) in body {
        let Some(content) = content.as_object() else {
            script.ignored.push(clean(section));
            continue;
        };
        if section.eq_ignore_ascii_case("Registry") {
            for (key, kinds) in content {
                let mut values = vec![];
                for (kind, entries) in kinds.as_object().into_iter().flatten() {
                    let kind_name = match kind.to_ascii_lowercase().as_str() {
                        "string" => "REG_SZ",
                        "dword" => "REG_DWORD",
                        _ => {
                            script.ignored.push(format!("Registry {}", clean(kind)));
                            continue;
                        }
                    };
                    let mut add = |name: &str, data: &str| {
                        let data = text(data);
                        let data = if kind_name == "REG_DWORD" {
                            match dword(&data) {
                                Some(number) => number.to_string(),
                                None => {
                                    // One bad number skips its value, not the script.
                                    script
                                        .ignored
                                        .push(format!("Registry dword {}", clean(name)));
                                    return;
                                }
                            }
                        } else {
                            data
                        };
                        values.push(RegValue {
                            name: text(name),
                            kind: kind_name,
                            data,
                        });
                    };
                    let entries = entries.as_object();
                    // Values grouped by language take the game's language, else English.
                    let block = if entries.is_some_and(|entries| {
                        get(entries, tokens.language).is_some_and(Value::is_object)
                    }) {
                        tokens.language
                    } else {
                        "english"
                    };
                    for (name, value) in entries.into_iter().flatten() {
                        match value {
                            Value::String(data) => add(name, data),
                            Value::Object(inner) if name.eq_ignore_ascii_case(block) => {
                                for (name, data) in inner {
                                    if let Some(data) = data.as_str() {
                                        add(name, data);
                                    }
                                }
                            }
                            Value::Object(inner) => {
                                if let Some(data) = get(inner, tokens.language)
                                    .or_else(|| get(inner, "english"))
                                    .and_then(Value::as_str)
                                {
                                    add(name, data);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                script.steps.push(Step::Registry {
                    key: text(key),
                    values,
                });
            }
        } else if section.eq_ignore_ascii_case("Run Process") {
            for (name, entry) in content {
                let Some(entry) = entry.as_object() else {
                    continue;
                };
                let mut commands = vec![];
                for number in 1..=16 {
                    let Some(program) =
                        get(entry, &format!("process {number}")).and_then(Value::as_str)
                    else {
                        break;
                    };
                    let args = get(entry, &format!("command {number}"))
                        .and_then(Value::as_str)
                        .map(|command| windows_arguments(&text(command)))
                        .unwrap_or_default();
                    commands.push((text(program), args));
                }
                if commands.is_empty() {
                    script.ignored.push(format!("Run Process {}", clean(name)));
                    continue;
                }
                script.steps.push(Step::Run {
                    name: name.clone(),
                    has_run_key: get(entry, "HasRunKey").and_then(Value::as_str).map(&text),
                    commands,
                });
            }
        } else {
            script.ignored.push(clean(section));
        }
    }
    Ok(script)
}

/// The prefix's registry, as Wine keeps it: `pfx` inside a Proton prefix.
fn wine_directory(prefix: &Path) -> PathBuf {
    let pfx = prefix.join("pfx");
    if pfx.is_dir() { pfx } else { prefix.into() }
}

/// Whether the prefix's registry holds `name` under `key`, in the 32-bit view Steam's
/// scripts write to. Read from Wine's registry files, so no process runs for it.
pub fn has_run(prefix: &Path, key: &str, name: &str) -> bool {
    let Some((hive, path)) = key.split_once('\\') else {
        return false;
    };
    let (file, mut path) = match hive.to_ascii_uppercase().as_str() {
        "HKEY_LOCAL_MACHINE"
        | "HKLM"
        | "HKEY_LOCAL_MACHINE_WOW64_32"
        | "HKEY_LOCAL_MACHINE_WOW64_64" => ("system.reg", path.to_owned()),
        "HKEY_CURRENT_USER" | "HKCU" => ("user.reg", path.to_owned()),
        _ => return false,
    };
    let lower = path.to_ascii_lowercase();
    if file == "system.reg"
        && !hive.eq_ignore_ascii_case("HKEY_LOCAL_MACHINE_WOW64_64")
        && lower.starts_with("software\\")
        && !lower.starts_with("software\\wow6432node")
    {
        path.insert_str("software\\".len(), "Wow6432Node\\");
    }
    let Some(bytes) = std::fs::read(wine_directory(prefix).join(file)).ok() else {
        return false;
    };
    let registry = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
    let header = format!("[{}]", path.replace('\\', "\\\\").to_ascii_lowercase());
    let value = format!("\"{}\"=", name.to_ascii_lowercase());
    let mut lines = registry
        .lines()
        .skip_while(|line| !line.starts_with(&header));
    lines.next().is_some()
        && lines
            .take_while(|line| !line.starts_with('['))
            .any(|line| line.starts_with(&value))
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Record {
    version: u32,
    prefix: PathBuf,
    /// The prefix directory's identity: a recreated prefix at the same path runs again.
    prefix_id: String,
    scripts: String,
}

fn record_path(root: &Path, app: &str) -> PathBuf {
    root.join("install-scripts").join(format!("{app}.json"))
}

fn prefix_id(prefix: &Path) -> String {
    // Followed like `wine_directory`, which uses the linked directory too.
    std::fs::metadata(wine_directory(prefix))
        .map(|m| format!("{}:{}", m.dev(), m.ino()))
        .unwrap_or_default()
}

/// Whether the app's install scripts have no run recorded yet, so the next launch runs them.
/// shortcut: ignores a changed prefix or script hash (those run again too, unlabelled); upgrade
/// when Play should name a rerun after a script change.
pub fn pending(root: &Path, app: &str) -> bool {
    crate::valid_app(app).is_ok()
        && !state_files::read_json::<Record>(&record_path(root, app), 4096, true)
            .ok()
            .flatten()
            .is_some_and(|record| record.version == RECORD_VERSION)
}

/// Forgets that the app's scripts ran, so the next launch runs them again (Repair).
pub fn forget(root: &Path, app: &str) {
    if crate::valid_app(app).is_ok() {
        let _ = std::fs::remove_file(record_path(root, app));
    }
}

/// The tool command a launch runs its game with: the executable and the arguments before
/// the game, with the environment and working directory of the launch.
pub struct Tool<'a> {
    pub executable: &'a Path,
    pub args: &'a [String],
    pub env: &'a BTreeMap<String, String>,
    /// When the launch's preparation window ends; steps never run past it.
    pub deadline: Instant,
    /// Whether installers may run. A preparation window too short for them (an older
    /// receiver's) runs registry steps only and refuses a pending installer by name.
    pub installers: bool,
}

/// Drops Run commands whose program lies in the installation but was never downloaded:
/// Rayman Origins' script still names a Ubisoft Connect installer its depot no
/// longer ships. A step left with no commands is dropped too, so its HasRunKey is not written.
fn without_missing_programs(mut script: Script, windows_install: &str, install: &Path) -> Script {
    script.steps.retain_mut(|step| {
        if !matches!(step, Step::Run { .. }) {
            return true;
        }
        let label = step.label();
        let Step::Run { commands, .. } = step else {
            return true;
        };
        commands.retain(|(program, _)| {
            let present =
                installed_file(program, windows_install, install).is_none_or(|exists| exists);
            if !present {
                mygs_library::log::line(
                    "steam",
                    &format!("install script step {label} skipped: program missing"),
                );
            }
            present
        });
        !commands.is_empty()
    });
    script
}

/// Whether a program under the installation exists, matching names without case as Windows
/// does. `None` for a program outside the installation, which is never skipped.
fn installed_file(program: &str, windows_install: &str, install: &Path) -> Option<bool> {
    let head = program.get(..windows_install.len())?;
    let rest = program[windows_install.len()..].strip_prefix('\\')?;
    if !head.eq_ignore_ascii_case(windows_install) {
        return None;
    }
    let mut at = install.to_path_buf();
    for part in rest.split(['\\', '/']).filter(|part| !part.is_empty()) {
        let exact = at.join(part);
        at = if exact.exists() {
            exact
        } else {
            let found = std::fs::read_dir(&at).ok()?.flatten().find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(part)
            });
            match found {
                Some(entry) => entry.path(),
                None => return Some(false),
            }
        };
    }
    Some(at.is_file())
}

/// Applies the game's install scripts to its prefix unless this prefix already has these
/// scripts. A failure stops at the first failed step, records nothing and is
/// `install-script-failed`; its cause goes to the host log.
pub async fn prepare(root: &Path, app: &str, setup: &Setup, launch: Tool<'_>) -> Result<()> {
    crate::valid_app(app)?;
    let Some(prefix) = launch
        .env
        .get("STEAM_COMPAT_DATA_PATH")
        .or_else(|| launch.env.get("WINEPREFIX"))
        .map(PathBuf::from)
    else {
        return Ok(());
    };
    let game = setup.game.to_string_lossy();
    let Some(at) = launch.args.iter().position(|arg| *arg == game) else {
        // A Windows game started without a compatibility tool has no prefix to prepare.
        return Ok(());
    };
    let mut hash = Sha256::new();
    // Values chosen by language change with it.
    hash.update(setup.language.as_bytes());
    hash.update([0]);
    let mut scripts = vec![];
    let groups = std::iter::once((None, &setup.install, &setup.scripts)).chain(
        setup
            .shared
            .iter()
            .map(|group| (Some(group), &group.install, &group.scripts)),
    );
    for (shared_group, install, paths) in groups {
        for path in paths {
            ensure!(
                path.starts_with(install),
                "Install script outside its installation"
            );
            match mygs_library::read_limited(path) {
                Some(bytes) => {
                    if let Some(group) = shared_group {
                        hash.update(group.app.as_bytes());
                        hash.update([0]);
                        hash.update(install.as_os_str().as_encoded_bytes());
                        hash.update([0]);
                        if !group.depot_manifests.is_empty() {
                            hash.update(serde_json::to_vec(&group.depot_manifests)?);
                            hash.update([0]);
                        }
                    }
                    hash.update(path.to_string_lossy().as_bytes());
                    hash.update([0]);
                    hash.update(&bytes);
                    scripts.push((install, bytes));
                }
                None => mygs_library::log::line("steam", "install script missing, skipped"),
            }
        }
    }
    if scripts.is_empty() {
        return Ok(());
    }
    let hash = format!("{:x}", hash.finalize());
    let path = record_path(root, app);
    let done = state_files::read_json::<Record>(&path, 4096, true)
        .ok()
        .flatten()
        .is_some_and(|record| {
            record.version == RECORD_VERSION
                && record.prefix == prefix
                && record.prefix_id == prefix_id(&prefix)
                && record.scripts == hash
        });
    if done {
        return Ok(());
    }
    let deadline = launch.deadline.min(Instant::now() + LIMIT);
    let mut parsed = vec![];
    for (install, bytes) in scripts {
        let windows_path = format!("Z:{}", install.to_string_lossy().replace('/', "\\"));
        let tokens = Tokens {
            install: &windows_path,
            language: &setup.language,
        };
        let script = parse(&bytes, &tokens).map_err(|error| {
            mygs_library::log::line("steam", &format!("install script unreadable: {error:#}"));
            crate::contract::install_step_failed("Install script")
        })?;
        for section in &script.ignored {
            mygs_library::log::line(
                "steam",
                &format!("install script section {section} ignored"),
            );
        }
        let script = without_missing_programs(script, &windows_path, install);
        parsed.push((install, script));
    }
    if !launch.installers
        && let Some(pending) = parsed
            .iter()
            .flat_map(|(_, script)| &script.steps)
            .find(|step| {
                matches!(step, Step::Run { name, has_run_key, .. }
                if !has_run_key.as_deref().is_some_and(|key| has_run(&prefix, key, name)))
            })
    {
        mygs_library::log::line(
            "steam",
            &format!(
                "install script step {} needs a longer preparation than this receiver allows",
                pending.label()
            ),
        );
        return Err(crate::contract::install_step_failed(&pending.label()));
    }
    mygs_library::log::launch_stage("setting_up_steam");
    for (install, script) in parsed {
        let run = |program: String, args: Vec<String>| {
            let mut full = launch.args[..at].to_vec();
            full.push(program);
            full.extend(args);
            run_within(launch.executable, full, launch.env, install, deadline)
        };
        for step in &script.steps {
            let label = step.label();
            let result = async {
                match step {
                    Step::Registry { key, values } if values.is_empty() => {
                        run(REG.into(), reg_add(key, None)).await
                    }
                    Step::Registry { key, values } => {
                        // One `reg import` for the key: each reg.exe start costs Wine seconds,
                        // and a value per start ran an EA game's first setup out of time.
                        let file = reg_file(key, values)?;
                        let (_, view) = reg_key(key);
                        let path =
                            format!("Z:{}", file.path().to_string_lossy().replace('/', "\\"));
                        run(REG.into(), vec!["import".into(), path, view.into()]).await
                    }
                    Step::Run {
                        name,
                        has_run_key,
                        commands,
                    } => {
                        if has_run_key
                            .as_deref()
                            .is_some_and(|key| has_run(&prefix, key, name))
                        {
                            return Ok(());
                        }
                        for (program, args) in commands {
                            run(program.clone(), args.clone()).await?;
                        }
                        if let Some(key) = has_run_key {
                            let done = RegValue {
                                name: name.clone(),
                                kind: "REG_DWORD",
                                data: "1".into(),
                            };
                            run(REG.into(), reg_add(key, Some(&done))).await?;
                        }
                        Ok(())
                    }
                }
            }
            .await;
            if let Err(error) = result {
                mygs_library::log::line(
                    "steam",
                    &format!("install script step {label} failed: {error:#}"),
                );
                return Err(crate::contract::install_step_failed(&label));
            }
            mygs_library::log::line("steam", &format!("install script step {label} done"));
        }
    }
    let directory = path
        .parent()
        .context("Install script record has no folder")?;
    mygs_runners::create_directory_no_symlinks(directory)?
        .set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    state_files::write_json(
        &path,
        &Record {
            version: RECORD_VERSION,
            prefix_id: prefix_id(&prefix),
            prefix,
            scripts: hash,
        },
    )
}

/// The key as reg.exe names it and its registry view. Steam's own roots name a view; reg.exe
/// takes it as /reg:32 or /reg:64. Steam's evaluator is 32-bit: a plain root is the 32-bit view.
fn reg_key(key: &str) -> (String, &'static str) {
    match key.split_once('\\') {
        Some((root, path)) if root.eq_ignore_ascii_case("HKEY_LOCAL_MACHINE_WOW64_64") => {
            (format!("HKEY_LOCAL_MACHINE\\{path}"), "/reg:64")
        }
        Some((root, path)) if root.eq_ignore_ascii_case("HKEY_LOCAL_MACHINE_WOW64_32") => {
            (format!("HKEY_LOCAL_MACHINE\\{path}"), "/reg:32")
        }
        _ => (key.to_owned(), "/reg:32"),
    }
}

/// A `.reg` file (UTF-16 with a BOM, as regedit writes it) setting `values` under `key`.
fn reg_file(key: &str, values: &[RegValue]) -> Result<tempfile::NamedTempFile> {
    use std::io::Write;
    let quote = |text: &str| text.replace('\\', "\\\\").replace('"', "\\\"");
    // A .reg file names the root in full.
    let key = reg_key(key).0;
    let key = match key.split_once('\\') {
        Some((root, path)) if root.eq_ignore_ascii_case("HKLM") => {
            format!("HKEY_LOCAL_MACHINE\\{path}")
        }
        Some((root, path)) if root.eq_ignore_ascii_case("HKCU") => {
            format!("HKEY_CURRENT_USER\\{path}")
        }
        _ => key,
    };
    let mut text = format!("Windows Registry Editor Version 5.00\r\n\r\n[{key}]\r\n");
    for value in values {
        ensure!(
            !value.name.contains(['\r', '\n']) && !value.data.contains(['\r', '\n']),
            "a registry value spans lines"
        );
        let name = if value.name.is_empty() {
            "@".to_owned()
        } else {
            format!("\"{}\"", quote(&value.name))
        };
        let data = if value.kind == "REG_DWORD" {
            format!("dword:{:08x}", value.data.parse::<u32>()?)
        } else {
            format!("\"{}\"", quote(&value.data))
        };
        text.push_str(&format!("{name}={data}\r\n"));
    }
    let mut file = tempfile::Builder::new()
        .prefix("mygs-steam-")
        .suffix(".reg")
        .tempfile()?;
    let mut bytes = vec![0xff, 0xfe];
    bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    file.write_all(&bytes)?;
    file.flush()?;
    Ok(file)
}

fn reg_add(key: &str, value: Option<&RegValue>) -> Vec<String> {
    let (key, view) = reg_key(key);
    let mut args = vec!["add".to_owned(), key];
    if let Some(value) = value {
        if value.name.is_empty() {
            args.push("/ve".into());
        } else {
            args.extend(["/v".into(), value.name.clone()]);
        }
        args.extend([
            "/t".into(),
            value.kind.into(),
            "/d".into(),
            value.data.clone(),
        ]);
    }
    args.extend(["/f".into(), view.into()]);
    args
}

struct Group(Option<i32>);

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(group) = self.0 {
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
    }
}

/// Runs one step process in its own process group; the group is ended at the deadline.
async fn run_within(
    executable: &Path,
    args: Vec<String>,
    env: &BTreeMap<String, String>,
    cwd: &Path,
    deadline: Instant,
) -> Result<()> {
    let mut child = tokio::process::Command::new(executable)
        .args(args)
        .envs(env)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .context("the step could not start")?;
    // Ends the step's whole group (Wine and the installer with it) however this returns,
    // also when the launch drops the preparation.
    let _group = Group(child.id().map(|pid| pid as i32));
    let started = Instant::now();
    let limit = deadline.saturating_duration_since(started);
    let status = match tokio::time::timeout(limit, child.wait()).await {
        Ok(status) => status?,
        Err(_) => bail!(
            "the step was stopped after {} seconds",
            started.elapsed().as_secs()
        ),
    };
    let code = status.code().unwrap_or(-1);
    ensure!(
        ACCEPTED.contains(&code),
        "the step ended with status {code}"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKENS: Tokens = Tokens {
        install: "Z:\\games\\Fixture",
        language: "french",
    };

    #[test]
    fn reads_this_games_registry_only_script() {
        let script = parse(
            include_bytes!("../tests/fixtures/install_scripts/rayman-legends-retold.vdf"),
            &TOKENS,
        )
        .unwrap();
        assert_eq!(
            script.steps,
            [Step::Registry {
                key: "HKEY_CURRENT_USER\\SOFTWARE\\Ubisoft\\Launcher\\Installs\\99999".into(),
                values: vec![],
            }]
        );
        assert!(script.ignored.is_empty());
        assert_eq!(
            reg_add("HKCU\\Key", None),
            ["add", "HKCU\\Key", "/f", "/reg:32"]
        );
        // Steam's view roots, as Unravel Two's script uses them, become reg.exe views.
        assert_eq!(
            reg_add("HKEY_LOCAL_MACHINE_WOW64_64\\SOFTWARE\\Coldwood", None),
            [
                "add",
                "HKEY_LOCAL_MACHINE\\SOFTWARE\\Coldwood",
                "/f",
                "/reg:64"
            ]
        );
        assert_eq!(
            reg_add("HKEY_LOCAL_MACHINE_WOW64_32\\SOFTWARE\\Coldwood", None),
            [
                "add",
                "HKEY_LOCAL_MACHINE\\SOFTWARE\\Coldwood",
                "/f",
                "/reg:32"
            ]
        );
    }

    #[test]
    fn a_registry_step_is_one_reg_file_in_its_view() {
        let values = [
            RegValue {
                name: "Install Dir".into(),
                kind: "REG_SZ",
                data: "Z:\\g\\Un\"ravel".into(),
            },
            RegValue {
                name: String::new(),
                kind: "REG_SZ",
                data: String::new(),
            },
            RegValue {
                name: "DisplayName".into(),
                kind: "REG_SZ",
                data: "UNRAVEL\u{2122} two".into(),
            },
            RegValue {
                name: "Count".into(),
                kind: "REG_DWORD",
                data: "10".into(),
            },
        ];
        let file = reg_file("HKEY_LOCAL_MACHINE_WOW64_64\\SOFTWARE\\Coldwood", &values).unwrap();
        let bytes = std::fs::read(file.path()).unwrap();
        assert_eq!(bytes[..2], [0xff, 0xfe]);
        let units: Vec<u16> = bytes[2..]
            .chunks(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        assert_eq!(
            String::from_utf16(&units).unwrap(),
            "Windows Registry Editor Version 5.00\r\n\r\n[HKEY_LOCAL_MACHINE\\SOFTWARE\\Coldwood]\r\n\
             \"Install Dir\"=\"Z:\\\\g\\\\Un\\\"ravel\"\r\n@=\"\"\r\n\
             \"DisplayName\"=\"UNRAVEL\u{2122} two\"\r\n\"Count\"=dword:0000000a\r\n"
        );
        let short = reg_file("HKCU\\Software\\X", &[]).unwrap();
        let bytes = std::fs::read(short.path()).unwrap();
        let units: Vec<u16> = bytes[2..]
            .chunks(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        assert!(
            String::from_utf16(&units)
                .unwrap()
                .contains("[HKEY_CURRENT_USER\\Software\\X]")
        );
        let bad = RegValue {
            name: "A".into(),
            kind: "REG_SZ",
            data: "1\n2".into(),
        };
        assert!(reg_file("HKCU\\X", &[bad]).is_err());
    }

    #[test]
    fn reads_run_process_tokens_languages_and_ignores_unknown_sections() {
        let script = parse(
            br#""InstallScript"
            {
                "Registry"
                {
                    "HKEY_LOCAL_MACHINE\\Software\\Fixture"
                    {
                        "string"
                        {
                            "InstallPath" "%INSTALLDIR%\\bin"
                            "Language" { "english" "en" "french" "fr" }
                            "french" { "Voice" "%LANGUAGE%" }
                            "" "%ROOTDRIVE%\\data %UNKNOWN% 100%"
                        }
                        "dword" { "Installed" "1" "Mask" "0x10" }
                        "binary" { "Blob" "00" }
                    }
                }
                "Run Process"
                {
                    "DirectX"
                    {
                        "HasRunKey" "HKEY_LOCAL_MACHINE\\Software\\Valve\\Steam\\Apps\\CommonRedist\\DirectX"
                        "process 1" "%INSTALLDIR%\\_CommonRedist\\DXSETUP.exe"
                        "command 1" "/silent /norestart"
                        "process 2" "%INSTALLDIR%\\_CommonRedist\\second.exe"
                        "NoCleanUp" "1"
                    }
                }
                "Firewall" { "Fixture" "%INSTALLDIR%\\game.exe" }
                "Run Process On Uninstall" { "Clean" { "process 1" "x.exe" } }
            }"#,
            &TOKENS,
        )
        .unwrap();
        let value = |name: &str, kind, data: &str| RegValue {
            name: name.into(),
            kind,
            data: data.into(),
        };
        assert_eq!(
            script.steps,
            [
                Step::Registry {
                    key: "HKEY_LOCAL_MACHINE\\Software\\Fixture".into(),
                    values: vec![
                        value("Installed", "REG_DWORD", "1"),
                        value("Mask", "REG_DWORD", "16"),
                        value("", "REG_SZ", "C:\\data %UNKNOWN% 100%"),
                        value("InstallPath", "REG_SZ", "Z:\\games\\Fixture\\bin"),
                        value("Language", "REG_SZ", "fr"),
                        value("Voice", "REG_SZ", "french"),
                    ],
                },
                Step::Run {
                    name: "DirectX".into(),
                    has_run_key: Some(
                        "HKEY_LOCAL_MACHINE\\Software\\Valve\\Steam\\Apps\\CommonRedist\\DirectX"
                            .into()
                    ),
                    commands: vec![
                        (
                            "Z:\\games\\Fixture\\_CommonRedist\\DXSETUP.exe".into(),
                            vec!["/silent".into(), "/norestart".into()]
                        ),
                        (
                            "Z:\\games\\Fixture\\_CommonRedist\\second.exe".into(),
                            vec![]
                        ),
                    ],
                },
            ]
        );
        assert_eq!(
            script.ignored,
            ["Firewall", "Registry binary", "Run Process On Uninstall"]
        );
        assert!(parse(b"\"Other\" {}", &TOKENS).is_err());
        // A bad number skips its value only.
        assert_eq!(
            parse(
                br#""InstallScript" { "Registry" { "HKCU\\K" { "dword" { "N" "x" } } } }"#,
                &TOKENS
            )
            .unwrap()
            .ignored,
            ["Registry dword N"]
        );
    }

    #[test]
    fn commands_split_like_windows_and_values_fall_back_to_english_and_bad_numbers_skip() {
        assert_eq!(
            windows_arguments(r#"/a "b c" d\e "f\"g" h\\"i j" "" k""l"#),
            ["/a", "b c", "d\\e", "f\"g", "h\\i j", "", "kl"]
        );
        let tokens = Tokens {
            install: "Z:\\games\\My Game",
            language: "german",
        };
        let text = r#""InstallScript"
            {
                "Registry"
                {
                    "HKCU\\Fixture"
                    {
                        "string"
                        {
                            "english" { "Language" "en" }
                            "french" { "Language" "fr" }
                        }
                        "dword" { "Hex" "0X10" "Negative" "-1" "Bad" "ten" }
                    }
                }
                "Run Process"
                {
                    "Setup"
                    {
                        "process 1" "%INSTALLDIR%\\setup.exe"
                        "command 1" "/log \"%INSTALLDIR%\\setup log.txt\" /q"
                    }
                    "Bad<BEL>Name" { }
                }
                "Odd<SOH>Section" { }
            }"#
        .replace("<BEL>", "\u{7}")
        .replace("<SOH>", "\u{1}");
        let script = parse(text.as_bytes(), &tokens).unwrap();
        let value = |name: &str, kind, data: &str| RegValue {
            name: name.into(),
            kind,
            data: data.into(),
        };
        assert_eq!(
            script.steps,
            [
                Step::Registry {
                    key: "HKCU\\Fixture".into(),
                    values: vec![
                        value("Hex", "REG_DWORD", "16"),
                        value("Negative", "REG_DWORD", "4294967295"),
                        value("Language", "REG_SZ", "en"),
                    ],
                },
                Step::Run {
                    name: "Setup".into(),
                    has_run_key: None,
                    commands: vec![(
                        "Z:\\games\\My Game\\setup.exe".into(),
                        vec![
                            "/log".into(),
                            "Z:\\games\\My Game\\setup log.txt".into(),
                            "/q".into()
                        ]
                    )],
                },
            ]
        );
        assert_eq!(
            script.ignored,
            [
                "Odd\u{1}Section"
                    .chars()
                    .filter(|c| !c.is_control())
                    .collect::<String>(),
                "Registry dword Bad".into(),
                "Run Process BadName".into()
            ]
        );
    }

    #[tokio::test]
    async fn a_dropped_step_ends_its_whole_group_and_a_late_one_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let args = vec![
            "-c".to_owned(),
            format!("sleep 30 & echo $! > {}; wait", pid_file.display()),
        ];
        let env = BTreeMap::new();
        let far = Instant::now() + Duration::from_secs(60);
        let step = run_within(Path::new("/bin/sh"), args.clone(), &env, dir.path(), far);
        // The preparation is dropped (its deadline or the peer went away).
        let _ = tokio::time::timeout(Duration::from_millis(500), step).await;
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let gone = (0..50).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .map_or(true, |stat| stat.contains(") Z "))
        });
        assert!(gone, "the installer's helper outlived the step");
        let error = run_within(
            Path::new("/bin/sh"),
            args,
            &env,
            dir.path(),
            Instant::now() + Duration::from_millis(200),
        )
        .await
        .unwrap_err()
        .to_string();
        assert_eq!(error, "the step was stopped after 0 seconds");
    }

    #[tokio::test]
    async fn installers_wait_for_a_long_enough_window_and_the_language_is_part_of_the_record() {
        let dir = tempfile::tempdir().unwrap();
        let (install, prefix, state) = (
            dir.path().join("game"),
            dir.path().join("prefix"),
            dir.path().join("state"),
        );
        for path in [&install, &prefix, &state] {
            std::fs::create_dir_all(path).unwrap();
        }
        let script = install.join("installscript.vdf");
        std::fs::write(
            &script,
            br#""InstallScript" { "Registry" { "HKCU\\K" { } } "Run Process" { "Redist" { "process 1" "%INSTALLDIR%\\r.exe" } } }"#,
        )
        .unwrap();
        let calls = dir.path().join("calls");
        let tool = dir.path().join("proton");
        std::fs::write(&tool, format!("echo \"$@\" >> {}\n", calls.display())).unwrap();
        let game = install.join("game.exe");
        let args = vec![
            tool.to_string_lossy().into_owned(),
            "run".into(),
            game.to_string_lossy().into_owned(),
        ];
        let env = BTreeMap::from([(
            "STEAM_COMPAT_DATA_PATH".to_owned(),
            prefix.to_string_lossy().into_owned(),
        )]);
        std::fs::write(install.join("r.exe"), b"").unwrap();
        let mut setup = Setup {
            scripts: vec![script],
            shared: vec![],
            language: "english".into(),
            install,
            game,
        };
        let run = |setup: Setup, installers: bool| {
            let (state, args, env) = (state.clone(), args.clone(), env.clone());
            async move {
                prepare(
                    &state,
                    "620",
                    &setup,
                    Tool {
                        executable: Path::new("/bin/sh"),
                        args: &args,
                        env: &env,
                        deadline: Instant::now() + Duration::from_secs(60),
                        installers,
                    },
                )
                .await
            }
        };
        let error = run(setup.clone(), false).await.unwrap_err();
        let typed = error
            .downcast_ref::<mygs_store_contract::StoreError>()
            .unwrap();
        assert_eq!(
            typed.code,
            mygs_store_contract::codes::INSTALL_SCRIPT_FAILED
        );
        assert!(typed.message.contains("\"Redist\""), "{}", typed.message);
        assert!(!calls.exists(), "nothing ran before the refusal");
        run(setup.clone(), true).await.unwrap();
        let count = || std::fs::read_to_string(&calls).unwrap().lines().count();
        assert_eq!(count(), 2);
        run(setup.clone(), true).await.unwrap();
        assert_eq!(count(), 2);
        setup.language = "french".into();
        run(setup, true).await.unwrap();
        assert_eq!(count(), 4, "a new language runs the script again");
    }

    #[tokio::test]
    async fn a_program_the_depot_does_not_ship_is_skipped_and_others_still_run() {
        let dir = tempfile::tempdir().unwrap();
        let (install, prefix, state) = (
            dir.path().join("game"),
            dir.path().join("prefix"),
            dir.path().join("state"),
        );
        for path in [&install, &prefix, &state, &install.join("Redist")] {
            std::fs::create_dir_all(path).unwrap();
        }
        // Names differ in case from the script, as Windows allows.
        std::fs::write(install.join("Redist").join("VC.EXE"), b"").unwrap();
        let script = install.join("installscript.vdf");
        std::fs::write(
            &script,
            br#""InstallScript" { "Run Process" {
                "Uplay" { "HasRunKey" "HKEY_CURRENT_USER\\Software\\Ubisoft\\Launcher" "process 1" "%INSTALLDIR%\\UbisoftConnectInstaller.exe" "command 1" "/S" }
                "VC" { "process 1" "%INSTALLDIR%\\redist\\vc.exe" "process 2" "%INSTALLDIR%\\gone.exe" }
                "System" { "process 1" "C:\\Windows\\system32\\cmd.exe" } } }"#,
        )
        .unwrap();
        let calls = dir.path().join("calls");
        let tool = dir.path().join("proton");
        std::fs::write(&tool, format!("echo \"$@\" >> {}\n", calls.display())).unwrap();
        let game = install.join("game.exe");
        let args = vec![
            tool.to_string_lossy().into_owned(),
            "run".into(),
            game.to_string_lossy().into_owned(),
        ];
        let env = BTreeMap::from([(
            "STEAM_COMPAT_DATA_PATH".to_owned(),
            prefix.to_string_lossy().into_owned(),
        )]);
        let setup = Setup {
            scripts: vec![script],
            shared: vec![],
            language: "english".into(),
            install,
            game,
        };
        prepare(
            &state,
            "620",
            &setup,
            Tool {
                executable: Path::new("/bin/sh"),
                args: &args,
                env: &env,
                deadline: Instant::now() + Duration::from_secs(60),
                installers: true,
            },
        )
        .await
        .unwrap();
        let calls = std::fs::read_to_string(&calls).unwrap();
        assert!(!calls.contains("UbisoftConnectInstaller"), "{calls}");
        assert!(!calls.contains("gone.exe"), "{calls}");
        assert!(
            !calls.contains("Launcher"),
            "no HasRunKey for a step that did not run: {calls}"
        );
        assert!(calls.contains("vc.exe"), "{calls}");
        assert!(
            calls.contains("cmd.exe"),
            "a program outside the installation still runs: {calls}"
        );
        assert_eq!(calls.lines().count(), 2, "{calls}");
    }

    struct SharedFixture {
        root: tempfile::TempDir,
        setup: Setup,
    }

    impl SharedFixture {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let install = root.path().join("game");
            let shared = root.path().join("shared");
            for dir in [&install, &shared, &root.path().join("prefix")] {
                std::fs::create_dir(dir).unwrap();
            }
            std::fs::write(
                root.path().join("tool"),
                // A registry step is one `reg import` of a UTF-16 .reg file: record its
                // `root` value, unescaped, as the step's data.
                "while [ \"$1\" != import ]; do [ \"$#\" -gt 0 ] || exit 1; shift; done\n\
                 file=$(printf '%s' \"$2\" | sed 's/^Z://; s#\\\\#/#g')\n\
                 data=$(iconv -f UTF-16 -t UTF-8 \"$file\" | tr -d '\\r' | sed -n 's/^\"root\"=\"\\(.*\\)\"$/\\1/p' | sed 's/\\\\\\\\/\\\\/g')\n\
                 printf '%s|%s\\n' \"$PWD\" \"$data\" >> \"$CALLS\"\n",
            )
            .unwrap();
            Self {
                setup: Setup {
                    scripts: vec![],
                    shared: vec![SharedScripts {
                        app: "42".into(),
                        depot_manifests: BTreeMap::new(),
                        scripts: vec![],
                        install: shared,
                    }],
                    language: "english".into(),
                    game: install.join("game.exe"),
                    install,
                },
                root,
            }
        }

        fn write_script(install: &Path, suffix: &str) -> PathBuf {
            let path = install.join("installscript.vdf");
            std::fs::write(
                &path,
                format!(r#""InstallScript" {{ "Registry" {{ "HKCU\\K" {{ "string" {{ "root" "%INSTALLDIR%{suffix}" }} }} }} }}"#),
            )
            .unwrap();
            path
        }

        async fn run(&self) {
            let args = [
                self.root.path().join("tool").display().to_string(),
                self.setup.game.display().to_string(),
            ];
            let env = BTreeMap::from([
                (
                    "WINEPREFIX".into(),
                    self.root.path().join("prefix").display().to_string(),
                ),
                (
                    "CALLS".into(),
                    self.root.path().join("calls").display().to_string(),
                ),
            ]);
            prepare(
                self.root.path(),
                "620",
                &self.setup,
                Tool {
                    executable: Path::new("/bin/sh"),
                    args: &args,
                    env: &env,
                    deadline: Instant::now() + Duration::from_secs(10),
                    installers: true,
                },
            )
            .await
            .unwrap();
        }

        fn calls(&self) -> String {
            std::fs::read_to_string(self.root.path().join("calls")).unwrap_or_default()
        }
    }

    #[tokio::test]
    async fn shared_scripts_run_after_the_games_with_their_own_install_dir() {
        let mut fixture = SharedFixture::new();
        fixture.setup.scripts = vec![SharedFixture::write_script(&fixture.setup.install, "")];
        let shared = &mut fixture.setup.shared[0];
        shared.scripts = vec![SharedFixture::write_script(&shared.install, "")];
        fixture.run().await;
        let expected = [&fixture.setup.install, &fixture.setup.shared[0].install]
            .map(|dir| {
                format!(
                    "{}|Z:{}\n",
                    dir.display(),
                    dir.display().to_string().replace('/', "\\")
                )
            })
            .concat();
        assert_eq!(fixture.calls(), expected);
    }

    #[tokio::test]
    async fn scripts_are_pending_until_a_run_is_recorded() {
        let mut fixture = SharedFixture::new();
        let shared = &mut fixture.setup.shared[0];
        shared.scripts = vec![SharedFixture::write_script(&shared.install, "")];
        assert!(pending(fixture.root.path(), "620"));
        fixture.run().await;
        assert!(!pending(fixture.root.path(), "620"));
        forget(fixture.root.path(), "620");
        assert!(pending(fixture.root.path(), "620"));
        assert!(!pending(fixture.root.path(), "../620"));
    }

    #[tokio::test]
    async fn a_changed_shared_script_reruns() {
        let mut fixture = SharedFixture::new();
        let shared = &mut fixture.setup.shared[0];
        shared.scripts = vec![SharedFixture::write_script(&shared.install, "-first")];
        fixture.run().await;
        fixture.run().await;
        assert_eq!(fixture.calls().lines().count(), 1);
        SharedFixture::write_script(&fixture.setup.shared[0].install, "-second");
        fixture.run().await;
        assert_eq!(fixture.calls().lines().count(), 2);
        assert!(fixture.calls().ends_with("-second\n"));
        forget(fixture.root.path(), "620");
        fixture.run().await;
        assert_eq!(fixture.calls().lines().count(), 3);
    }

    #[tokio::test]
    async fn a_shared_depot_manifest_change_reruns_the_same_script() {
        let mut fixture = SharedFixture::new();
        let shared = &mut fixture.setup.shared[0];
        shared.scripts = vec![SharedFixture::write_script(&shared.install, "")];
        let with_manifest = |group: &SharedScripts, manifest: &str| {
            let mut wire = serde_json::to_value(group).unwrap();
            wire["depot_manifests"] = serde_json::json!({"401": manifest});
            serde_json::from_value(wire).unwrap()
        };
        *shared = with_manifest(shared, "100");
        fixture.run().await;
        fixture.run().await;
        assert_eq!(fixture.calls().lines().count(), 1);

        let shared = &mut fixture.setup.shared[0];
        *shared = with_manifest(shared, "101");
        fixture.run().await;
        assert_eq!(fixture.calls().lines().count(), 2);
    }

    #[tokio::test]
    async fn a_shared_app_with_no_script_installs_nothing() {
        let fixture = SharedFixture::new();
        fixture.run().await;
        assert!(!fixture.root.path().join("calls").exists());
        assert!(!record_path(fixture.root.path(), "620").exists());
    }

    #[test]
    fn has_run_reads_the_32_bit_view_of_the_prefix_registry() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("pfx")).unwrap();
        std::fs::write(
            dir.path().join("pfx/system.reg"),
            "WINE REGISTRY Version 2\n\n[Software\\\\Wow6432Node\\\\Valve\\\\Steam\\\\Apps\\\\CommonRedist\\\\DirectX] 1700000000\n#time=1\n\"DirectX\"=dword:00000001\n\n[Software\\\\Other] 1\n\"Second\"=dword:00000001\n",
        )
        .unwrap();
        let key = "HKEY_LOCAL_MACHINE\\Software\\Valve\\Steam\\Apps\\CommonRedist\\DirectX";
        assert!(has_run(dir.path(), key, "directx"));
        assert!(!has_run(dir.path(), key, "Second"));
        assert!(!has_run(
            dir.path(),
            "HKEY_CURRENT_USER\\Software\\Other",
            "Second"
        ));
        // Steam's view roots: the 64-bit view has no Wow6432Node.
        assert!(has_run(
            dir.path(),
            "HKEY_LOCAL_MACHINE_WOW64_64\\Software\\Other",
            "second"
        ));
        assert!(has_run(
            dir.path(),
            "HKEY_LOCAL_MACHINE_WOW64_32\\Software\\Valve\\Steam\\Apps\\CommonRedist\\DirectX",
            "DirectX"
        ));
    }
}
