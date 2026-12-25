//! Parsing `recomplauncher.json` (format 1).
use anyhow::{Context, Result, bail};
use mygs_extension::protocol3::MAX_INPUTS;
use mygs_page::validate::valid_id;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_BYTES: usize = 256 * 1024;
const MAX_SETTINGS: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Recomp {
    pub name: Option<String>,
    pub inputs: Vec<Input>,
    pub start: Option<Start>,
    pub prepare: Option<Prepare>,
    pub config: Vec<Config>,
    pub settings: Vec<Setting>,
    pub saves: Vec<Place>,
    pub folders: BTreeMap<String, Vec<Place>>,
    pub actions: Vec<Action>,
    pub exit_codes: BTreeMap<i32, String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    pub id: String,
    pub label: String,
    pub help: Option<String>,
    pub role: Option<String>,
    pub optional: bool,
    pub formats: Vec<InputFormat>,
    pub check: Option<InputCheck>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputFormat {
    pub kind: String,
    pub extensions: Vec<String>,
    pub requires: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InputCheck {
    pub file: Option<String>,
    pub nup_build_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub path: String,
    pub if_exists: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Start {
    pub program: Vec<String>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Prepare {
    pub program: Vec<String>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub label: Option<String>,
    pub done: Vec<String>,
    pub options: Vec<PrepareOption>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepareOption {
    pub id: String,
    pub label: String,
    pub note: Option<String>,
    pub args: Vec<String>,
    pub os: Vec<String>,
    pub gpu: Option<String>,
    pub default: Option<bool>,
    pub required: bool,
    pub license: Option<License>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct License {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigFormat {
    Ini,
    Toml,
    Json,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub id: String,
    pub format: ConfigFormat,
    pub file: Vec<Place>,
    pub ensure: BTreeMap<String, String>,
    pub always: BTreeMap<String, String>,
    pub new: BTreeMap<String, String>,
    pub game_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting {
    pub id: String,
    pub label: String,
    pub help: Option<String>,
    pub group: Option<String>,
    pub advanced: bool,
    pub choices: Vec<SetChoice>,
    pub defaults: BTreeMap<String, String>,
    pub in_file: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetChoice {
    pub label: String,
    pub set: BTreeMap<String, String>,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    pub id: String,
    pub label: String,
    pub help: Option<String>,
    pub open: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawInput {
    id: String,
    label: String,
    #[serde(default)]
    help: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    optional: bool,
    #[serde(default)]
    formats: Vec<RawFormat>,
    #[serde(default)]
    check: Option<RawCheck>,
}

#[derive(Debug, Deserialize)]
struct RawFormat {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    extensions: Vec<String>,
    #[serde(default)]
    requires: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RawCheck {
    #[serde(default)]
    file: Option<String>,
    #[serde(default)]
    nup_build_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawGame {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    check: Option<RawCheck>,
    #[serde(default)]
    update: Option<RawLegacyUpdate>,
}

#[derive(Debug, Deserialize)]
struct RawLegacyUpdate {
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    accepts: Option<String>,
    #[serde(default)]
    optional: bool,
}

#[derive(Debug, Deserialize)]
struct RawStart {
    program: Vec<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct RawPrepare {
    program: Vec<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    done: Vec<String>,
    #[serde(default)]
    options: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct RawOption {
    id: String,
    label: String,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    os: Vec<String>,
    #[serde(default)]
    gpu: Option<String>,
    #[serde(default)]
    default: Option<bool>,
    #[serde(default)]
    required: bool,
    #[serde(default)]
    license: Option<RawLicense>,
}

#[derive(Debug, Deserialize)]
struct RawLicense {
    name: String,
    url: String,
}

fn default_main() -> String {
    "main".to_string()
}

#[derive(Debug, Deserialize)]
struct RawConfig {
    #[serde(default = "default_main")]
    id: String,
    format: String,
    file: Value,
    #[serde(default)]
    ensure: BTreeMap<String, String>,
    #[serde(default)]
    always: BTreeMap<String, String>,
    #[serde(default)]
    new: BTreeMap<String, String>,
    #[serde(default)]
    game_path: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawSetting {
    id: String,
    label: String,
    #[serde(default)]
    help: Option<String>,
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    advanced: bool,
    #[serde(default)]
    choices: Vec<RawChoice>,
    #[serde(default)]
    defaults: BTreeMap<String, String>,
    #[serde(rename = "in", default = "default_main")]
    in_file: String,
}

#[derive(Debug, Deserialize)]
struct RawChoice {
    label: String,
    #[serde(default)]
    set: BTreeMap<String, String>,
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RawAction {
    id: String,
    label: String,
    #[serde(default)]
    help: Option<String>,
    #[serde(default)]
    open: Option<String>,
}

fn warn(warnings: &mut Vec<String>, message: String) {
    mygs_library::log::line("recomp", &format!("recomplauncher.json: {message}"));
    warnings.push(message);
}

fn parse_place(value: &Value) -> Option<Place> {
    match value {
        Value::String(path) if !path.trim().is_empty() => Some(Place {
            path: path.clone(),
            if_exists: None,
        }),
        Value::Object(map) => {
            let path = map.get("path")?.as_str()?.to_string();
            if path.trim().is_empty() {
                return None;
            }
            let if_exists = match map.get("if") {
                None | Some(Value::Null) => None,
                Some(Value::String(condition)) => Some(condition.clone()),
                Some(_) => return None,
            };
            Some(Place { path, if_exists })
        }
        _ => None,
    }
}

fn parse_places(value: &Value, warnings: &mut Vec<String>, what: &str) -> Option<Vec<Place>> {
    match value {
        Value::Array(items) => {
            let mut places = Vec::new();
            for item in items {
                match parse_place(item) {
                    Some(place) => places.push(place),
                    None => warn(warnings, format!("dropped {what} entry: not a place")),
                }
            }
            (!places.is_empty()).then_some(places)
        }
        Value::String(_) | Value::Object(_) => parse_place(value).map(|place| vec![place]),
        _ => None,
    }
}

fn valid_build_id(build: &str) -> bool {
    (8..=64).contains(&build.len()) && build.bytes().all(|b| b.is_ascii_hexdigit())
}

fn raw_check(check: RawCheck) -> InputCheck {
    InputCheck {
        file: check.file.filter(|f| !f.trim().is_empty()),
        nup_build_id: check.nup_build_id,
    }
}

fn file_format(extensions: Vec<String>) -> InputFormat {
    InputFormat {
        kind: "file".into(),
        extensions,
        requires: Vec::new(),
    }
}

fn folder_format() -> InputFormat {
    InputFormat {
        kind: "folder".into(),
        extensions: Vec::new(),
        requires: Vec::new(),
    }
}

fn legacy_game_formats(kind: Option<&str>) -> Vec<InputFormat> {
    match kind.unwrap_or("iso") {
        "folder" => vec![folder_format()],
        "iso_or_folder" => vec![file_format(Vec::new()), folder_format()],
        _ => vec![file_format(Vec::new())],
    }
}

fn legacy_update_formats(accepts: Option<&str>) -> Vec<InputFormat> {
    match accepts.unwrap_or("file") {
        "folder" => vec![folder_format()],
        "file or folder" => vec![file_format(Vec::new()), folder_format()],
        _ => vec![file_format(Vec::new())],
    }
}

fn legacy_inputs(value: Option<&Value>, warnings: &mut Vec<String>) -> Vec<Input> {
    let Some(value) = value else {
        return Vec::new();
    };
    if value.is_null() {
        return Vec::new();
    }
    let raw: RawGame = match serde_json::from_value(value.clone()) {
        Ok(raw) => raw,
        Err(e) => {
            warn(warnings, format!("dropped game: {e}"));
            return Vec::new();
        }
    };
    let RawGame {
        kind,
        label,
        check,
        update,
    } = raw;
    let check = check.map(raw_check);
    if let Some(build) = check
        .as_ref()
        .and_then(|check| check.nup_build_id.as_deref())
        && !valid_build_id(build)
    {
        warn(warnings, "dropped game: bad build id".into());
        return Vec::new();
    }
    let label = label.unwrap_or_default().trim().to_string();
    let label = if label.is_empty() {
        "Your game copy".to_string()
    } else {
        label
    };
    let mut out = vec![Input {
        id: "game".into(),
        label,
        help: None,
        role: Some("game".into()),
        optional: false,
        formats: legacy_game_formats(kind.as_deref()),
        check,
    }];
    if let Some(update) = update {
        let label = update.label.unwrap_or_default().trim().to_string();
        let label = if label.is_empty() {
            "Your update".to_string()
        } else {
            label
        };
        out.push(Input {
            id: "update".into(),
            label,
            help: None,
            role: Some("update".into()),
            optional: update.optional,
            formats: legacy_update_formats(update.accepts.as_deref()),
            check: None,
        });
    }
    out
}

fn join_or(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [a, b] => format!("{a} or {b}"),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
}

fn required_help(formats: &[(String, Vec<String>)]) -> String {
    let mut extensions: Vec<String> = Vec::new();
    let mut any_file = false;
    let mut folder = false;
    for (kind, format_extensions) in formats {
        if kind == "folder" {
            folder = true;
        } else if kind == "file" {
            let parsed: Vec<String> = format_extensions
                .iter()
                .map(|extension| {
                    extension
                        .trim()
                        .trim_start_matches('.')
                        .to_ascii_lowercase()
                })
                .filter(|extension| !extension.is_empty())
                .collect();
            if parsed.is_empty() {
                any_file = true;
            } else {
                for extension in parsed {
                    if !extensions.contains(&extension) {
                        extensions.push(extension);
                    }
                }
            }
        }
    }
    let mut parts = Vec::new();
    if !extensions.is_empty() {
        let list = join_or(
            &extensions
                .iter()
                .map(|extension| format!(".{extension}"))
                .collect::<Vec<_>>(),
        );
        parts.push(format!("{list} files"));
    }
    if any_file {
        parts.push("any file".into());
    }
    if folder {
        parts.push("a folder".into());
    }
    if parts.is_empty() {
        return "Needed for one of the input formats.".into();
    }
    format!("Needed for {}.", join_or(&parts))
}

fn apply_requires(inputs: &mut [Input]) {
    let mut needed: BTreeMap<String, Vec<(String, Vec<String>)>> = BTreeMap::new();
    for input in inputs.iter() {
        for format in &input.formats {
            for id in &format.requires {
                if id.trim().is_empty() || id == &input.id {
                    continue;
                }
                needed
                    .entry(id.clone())
                    .or_default()
                    .push((format.kind.clone(), format.extensions.clone()));
            }
        }
    }
    for input in inputs.iter_mut() {
        let Some(formats) = needed.get(&input.id) else {
            continue;
        };
        input.optional = true;
        let sentence = required_help(formats);
        input.help = Some(match input.help.take() {
            Some(existing) if !existing.trim().is_empty() => format!("{existing} {sentence}"),
            _ => sentence,
        });
    }
}

fn parse_inputs(
    value: Option<&Value>,
    legacy: Option<&Value>,
    warnings: &mut Vec<String>,
) -> Vec<Input> {
    let mut declared = Vec::new();
    if let Some(Value::Array(items)) = value {
        declared.reserve(items.len());
        let mut seen = BTreeSet::new();
        for item in items {
            let raw: RawInput = match serde_json::from_value(item.clone()) {
                Ok(raw) => raw,
                Err(e) => {
                    warn(warnings, format!("dropped input: {e}"));
                    continue;
                }
            };
            if declared.len() >= MAX_INPUTS {
                warn(
                    warnings,
                    format!("dropped input {:?}: too many inputs", raw.id),
                );
                continue;
            }
            if raw.id.trim().is_empty() || !valid_input_id(&raw.id) || raw.label.trim().is_empty() {
                warn(
                    warnings,
                    format!("dropped input {:?}: invalid id or label", raw.id),
                );
                continue;
            }
            if !seen.insert(raw.id.clone()) {
                warn(
                    warnings,
                    format!("dropped input {:?}: duplicate id", raw.id),
                );
                continue;
            }
            if raw
                .formats
                .iter()
                .any(|f| f.kind != "file" && f.kind != "folder")
            {
                warn(warnings, format!("dropped input {:?}: bad format", raw.id));
                continue;
            }
            if let Some(build) = raw
                .check
                .as_ref()
                .and_then(|check| check.nup_build_id.as_deref())
                && !valid_build_id(build)
            {
                warn(
                    warnings,
                    format!("dropped input {:?}: bad build id", raw.id),
                );
                continue;
            }
            let check = raw.check.map(raw_check);
            declared.push(Input {
                id: raw.id,
                label: raw.label,
                help: raw.help.filter(|h| !h.trim().is_empty()),
                role: raw.role.filter(|r| !r.trim().is_empty()),
                optional: raw.optional,
                formats: raw
                    .formats
                    .into_iter()
                    .map(|f| InputFormat {
                        kind: f.kind,
                        extensions: f.extensions,
                        requires: f.requires,
                    })
                    .collect(),
                check,
            });
        }
    }
    let legacy = legacy_inputs(legacy, warnings);
    let mut out = Vec::with_capacity(legacy.len() + declared.len());
    for input in legacy {
        if declared.iter().any(|declared| declared.id == input.id) {
            continue;
        }
        out.push(input);
    }
    out.extend(declared);
    while out.len() > MAX_INPUTS {
        if let Some(dropped) = out.pop() {
            warn(
                warnings,
                format!("dropped input {:?}: too many inputs", dropped.id),
            );
        }
    }
    apply_requires(&mut out);
    out
}

fn valid_input_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    (1..=32).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

fn parse_prepare_option(item: &Value) -> Result<PrepareOption, String> {
    let raw: RawOption = serde_json::from_value(item.clone()).map_err(|e| e.to_string())?;
    if raw.id.is_empty()
        || raw.id.len() > 64
        || !raw
            .id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err("bad option id".into());
    }
    if raw.label.trim().is_empty() {
        return Err("empty option label".into());
    }
    if raw
        .os
        .iter()
        .any(|os| !matches!(os.as_str(), "windows" | "linux" | "macos"))
    {
        return Err("unknown option system".into());
    }
    if raw
        .gpu
        .as_deref()
        .is_some_and(|gpu| !matches!(gpu, "nvidia" | "amd"))
    {
        return Err("unknown option GPU".into());
    }
    let license = match raw.license {
        Some(license) => {
            if license.name.trim().is_empty() || !license.url.starts_with("https://") {
                return Err("license needs a name and an https link".into());
            }
            Some(License {
                name: license.name,
                url: license.url,
            })
        }
        None => None,
    };
    Ok(PrepareOption {
        id: raw.id,
        label: raw.label,
        note: raw.note.filter(|n| !n.trim().is_empty()),
        args: raw.args,
        os: raw.os,
        gpu: raw.gpu,
        default: raw.default,
        required: raw.required,
        license,
    })
}

fn parse_prepare(value: Option<&Value>, warnings: &mut Vec<String>) -> Option<Prepare> {
    let value = value?;
    let raw: RawPrepare = match serde_json::from_value::<RawPrepare>(value.clone()) {
        Ok(raw) if !raw.program.is_empty() => raw,
        Ok(_) => {
            warn(warnings, "dropped prepare: no program".into());
            return None;
        }
        Err(e) => {
            warn(warnings, format!("dropped prepare: {e}"));
            return None;
        }
    };
    let mut options = Vec::with_capacity(raw.options.len());
    let mut seen = BTreeSet::new();
    for item in &raw.options {
        match parse_prepare_option(item) {
            Ok(option) if seen.insert(option.id.clone()) => options.push(option),
            Ok(option) => warn(
                warnings,
                format!("dropped prepare option {:?}: duplicate id", option.id),
            ),
            Err(e) => warn(warnings, format!("dropped prepare option: {e}")),
        }
    }
    Some(Prepare {
        program: raw.program,
        args: raw.args,
        env: raw.env,
        label: raw.label.filter(|l| !l.trim().is_empty()),
        done: raw.done,
        options,
    })
}

fn parse_configs(value: Option<&Value>, warnings: &mut Vec<String>) -> Vec<Config> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let raw: RawConfig = match serde_json::from_value(item.clone()) {
            Ok(raw) => raw,
            Err(e) => {
                warn(warnings, format!("dropped config: {e}"));
                continue;
            }
        };
        if raw.id.trim().is_empty() {
            warn(warnings, "dropped config: empty id".into());
            continue;
        }
        let format = match raw.format.as_str() {
            "ini" => ConfigFormat::Ini,
            "toml" => ConfigFormat::Toml,
            "json" => ConfigFormat::Json,
            other => {
                warn(
                    warnings,
                    format!("dropped config {:?}: unknown format {other}", raw.id),
                );
                continue;
            }
        };
        let Some(file) = parse_places(&raw.file, warnings, "config file") else {
            warn(warnings, format!("dropped config {:?}: no file", raw.id));
            continue;
        };
        if matches!(format, ConfigFormat::Toml | ConfigFormat::Json) {
            warn(
                warnings,
                format!(
                    "config {:?} uses {} and is not applied yet",
                    raw.id, raw.format
                ),
            );
        }
        out.push(Config {
            id: raw.id,
            format,
            file,
            ensure: raw.ensure,
            always: raw.always,
            new: raw.new,
            game_path: raw.game_path.filter(|k| !k.trim().is_empty()),
        });
    }
    out
}

fn parse_settings(value: Option<&Value>, warnings: &mut Vec<String>) -> Vec<Setting> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for item in items {
        let raw: RawSetting = match serde_json::from_value(item.clone()) {
            Ok(raw) => raw,
            Err(e) => {
                warn(warnings, format!("dropped setting: {e}"));
                continue;
            }
        };
        if out.len() >= MAX_SETTINGS {
            warn(
                warnings,
                format!("dropped setting {:?}: too many settings", raw.id),
            );
            continue;
        }
        if !valid_id(&raw.id) || raw.label.trim().is_empty() {
            warn(
                warnings,
                format!("dropped setting {:?}: invalid id or label", raw.id),
            );
            continue;
        }
        if !seen.insert(raw.id.clone()) {
            warn(
                warnings,
                format!("dropped setting {:?}: duplicate id", raw.id),
            );
            continue;
        }
        if raw.choices.is_empty() {
            warn(
                warnings,
                format!("dropped setting {:?}: no choices", raw.id),
            );
            continue;
        }
        if raw.choices.iter().any(|c| c.label.trim().is_empty()) {
            warn(
                warnings,
                format!("dropped setting {:?}: empty choice label", raw.id),
            );
            continue;
        }
        out.push(Setting {
            id: raw.id,
            label: raw.label,
            help: raw.help.filter(|h| !h.trim().is_empty()),
            group: raw.group.filter(|g| !g.trim().is_empty()),
            advanced: raw.advanced,
            choices: raw
                .choices
                .into_iter()
                .map(|c| SetChoice {
                    label: c.label,
                    set: c.set,
                    args: c.args,
                })
                .collect(),
            defaults: raw.defaults,
            in_file: if raw.in_file.trim().is_empty() {
                "main".into()
            } else {
                raw.in_file
            },
        });
    }
    out
}

pub fn parse(bytes: &[u8]) -> Result<Recomp> {
    if bytes.len() > MAX_BYTES {
        bail!("recomplauncher.json is larger than 256 KiB");
    }
    let value: Value =
        serde_json::from_slice(bytes).context("recomplauncher.json is not valid JSON")?;
    let object = value
        .as_object()
        .context("recomplauncher.json must be a JSON object")?;
    match object.get("format") {
        Some(Value::Number(number)) if number.as_i64() == Some(1) => {}
        _ => bail!("only recomplauncher.json format 1 is supported"),
    }
    let mut warnings = Vec::new();
    let name = match object.get("name") {
        Some(Value::String(name)) if !name.trim().is_empty() => Some(name.clone()),
        Some(Value::String(_)) => None,
        Some(Value::Null) | None => None,
        Some(_) => {
            warn(&mut warnings, "ignored a non-text name".into());
            None
        }
    };
    let inputs = parse_inputs(object.get("inputs"), object.get("game"), &mut warnings);
    let start = match object.get("start") {
        Some(Value::Null) | None => None,
        Some(value) => match serde_json::from_value::<RawStart>(value.clone()) {
            Ok(raw) if !raw.program.is_empty() => Some(Start {
                program: raw.program,
                args: raw.args,
                env: raw.env,
            }),
            Ok(_) => {
                warn(&mut warnings, "dropped start: no program".into());
                None
            }
            Err(e) => {
                warn(&mut warnings, format!("dropped start: {e}"));
                None
            }
        },
    };
    let prepare = parse_prepare(object.get("prepare"), &mut warnings);
    let config = parse_configs(object.get("config"), &mut warnings);
    let settings = parse_settings(object.get("settings"), &mut warnings);

    let mut saves = Vec::new();
    match object.get("saves") {
        Some(Value::Array(items)) => {
            for item in items {
                match parse_place(item) {
                    Some(place) => saves.push(place),
                    None => warn(&mut warnings, "dropped save entry: not a place".into()),
                }
            }
        }
        Some(Value::Null) | None => {}
        Some(_) => warn(&mut warnings, "dropped saves: not a list".into()),
    }

    let mut folders = BTreeMap::new();
    if let Some(value) = object.get("folders")
        && !value.is_null()
    {
        match value {
            Value::Object(map) => {
                for (name, places) in map {
                    if name.trim().is_empty() {
                        warn(&mut warnings, "dropped folder: empty name".into());
                        continue;
                    }
                    match parse_places(places, &mut warnings, "folder") {
                        Some(places) => {
                            folders.insert(name.clone(), places);
                        }
                        None => warn(&mut warnings, format!("dropped folder {name:?}: no places")),
                    }
                }
            }
            _ => warn(&mut warnings, "dropped folders: not an object".into()),
        }
    }

    let mut actions = Vec::new();
    if let Some(Value::Array(items)) = object.get("actions") {
        let mut seen = BTreeSet::new();
        for item in items {
            match serde_json::from_value::<RawAction>(item.clone()) {
                Ok(raw) if !raw.id.trim().is_empty() && !raw.label.trim().is_empty() => {
                    if !seen.insert(raw.id.clone()) {
                        warn(
                            &mut warnings,
                            format!("dropped action {:?}: duplicate id", raw.id),
                        );
                        continue;
                    }
                    actions.push(Action {
                        id: raw.id,
                        label: raw.label,
                        help: raw.help.filter(|h| !h.trim().is_empty()),
                        open: raw.open.filter(|o| !o.trim().is_empty()),
                    });
                }
                Ok(raw) => warn(
                    &mut warnings,
                    format!("dropped action {:?}: missing id or label", raw.id),
                ),
                Err(e) => warn(&mut warnings, format!("dropped action: {e}")),
            }
        }
    }

    let mut exit_codes = BTreeMap::new();
    if let Some(value) = object.get("exit_codes")
        && !value.is_null()
    {
        match value {
            Value::Object(map) => {
                for (code, message) in map {
                    let parsed = code.parse::<i32>();
                    let text = message.as_str().filter(|m| !m.trim().is_empty());
                    match (parsed, text) {
                        (Ok(code), Some(text)) => {
                            exit_codes.insert(code, text.to_string());
                        }
                        _ => warn(&mut warnings, format!("dropped exit code {code:?}")),
                    }
                }
            }
            _ => warn(&mut warnings, "dropped exit codes: not an object".into()),
        }
    }

    Ok(Recomp {
        name,
        inputs,
        start,
        prepare,
        config,
        settings,
        saves,
        folders,
        actions,
        exit_codes,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &[u8] = include_bytes!("../tests/fixtures/full.json");

    #[test]
    fn the_full_fixture_parses() {
        let r = parse(FULL).unwrap();
        assert_eq!(r.name.as_deref(), Some("Example Recomp"));
        assert_eq!(r.inputs.len(), 2);
        let game = &r.inputs[0];
        assert_eq!(game.id, "game");
        assert_eq!(game.label, "Your game copy (.nup or folder)");
        assert!(game.help.is_some());
        assert_eq!(game.role.as_deref(), Some("game"));
        assert!(!game.optional);
        assert_eq!(game.formats.len(), 2);
        assert_eq!(game.formats[0].kind, "file");
        assert_eq!(game.formats[0].extensions, vec!["nup"]);
        assert_eq!(game.formats[1].kind, "folder");
        assert_eq!(
            game.check.as_ref().and_then(|c| c.nup_build_id.as_deref()),
            Some("a1b2c3d4")
        );
        let extras = &r.inputs[1];
        assert!(extras.optional);
        assert_eq!(extras.role.as_deref(), Some("other"));
        assert_eq!(
            extras.check.as_ref().and_then(|c| c.file.as_deref()),
            Some("data.bin")
        );

        let start = r.start.as_ref().unwrap();
        assert_eq!(start.program, vec!["Example.exe", "Example"]);
        assert_eq!(start.args.len(), 4);
        assert_eq!(start.env.get("EXAMPLE_GAME").map(String::as_str), Some("1"));

        let prepare = r.prepare.as_ref().unwrap();
        assert_eq!(prepare.program, vec!["Example.exe", "Example"]);
        assert_eq!(prepare.label.as_deref(), Some("Build the game files"));
        assert_eq!(prepare.done, vec!["{install}/build/ready.json"]);
        assert_eq!(
            prepare.env.get("EXAMPLE_PREP").map(String::as_str),
            Some("{data}/cache")
        );
        assert_eq!(prepare.options.len(), 5);
        assert_eq!(prepare.options[0].id, "all_shaders");
        assert_eq!(prepare.options[0].default, Some(true));
        assert!(prepare.options[0].os.contains(&"linux".to_string()));
        let dlss = &prepare.options[1];
        assert_eq!(dlss.gpu.as_deref(), Some("nvidia"));
        let lic = dlss.license.as_ref().unwrap();
        assert_eq!(lic.name, "Example graphics SDK licence");
        assert!(lic.url.starts_with("https://"));
        assert!(prepare.options[3].required);
        assert_eq!(prepare.options[4].gpu.as_deref(), Some("amd"));

        assert_eq!(r.config.len(), 2);
        let main = &r.config[0];
        assert_eq!(main.id, "main");
        assert_eq!(main.format, ConfigFormat::Ini);
        assert_eq!(main.file.len(), 2);
        assert_eq!(
            main.file[0].if_exists.as_deref(),
            Some("{install}/portable.txt")
        );
        assert_eq!(main.file[1].path, "{config}/example/settings.ini");
        assert_eq!(main.ensure.get("renderer").map(String::as_str), Some("1"));
        assert_eq!(main.always.get("version").map(String::as_str), Some("1"));
        assert_eq!(main.new.get("width").map(String::as_str), Some("1280"));
        assert_eq!(main.game_path.as_deref(), Some("game_path"));
        assert_eq!(r.config[1].format, ConfigFormat::Toml);
        assert!(r.warnings.iter().any(|w| w.contains("toml")));

        assert_eq!(r.settings.len(), 5);
        let resolution = &r.settings[0];
        assert_eq!(resolution.id, "resolution");
        assert_eq!(resolution.label, "Resolution");
        assert!(resolution.help.is_some());
        assert_eq!(resolution.group.as_deref(), Some("Graphics"));
        assert!(!resolution.advanced);
        assert_eq!(resolution.in_file, "main");
        assert_eq!(resolution.choices.len(), 2);
        assert_eq!(resolution.choices[1].label, "1440p");
        assert_eq!(
            resolution.choices[1]
                .set
                .get("resolution_scale")
                .map(String::as_str),
            Some("2")
        );
        assert_eq!(
            resolution.defaults.get("width").map(String::as_str),
            Some("1280")
        );
        assert!(r.settings[1].advanced);
        assert_eq!(r.settings[2].in_file, "main");
        let frame_limit = &r.settings[4];
        assert_eq!(frame_limit.in_file, "args");
        assert_eq!(frame_limit.choices[1].args, vec!["--fps", "120"]);

        assert_eq!(r.saves.len(), 6);
        assert_eq!(r.saves[0].path, "{install}/saves");
        assert_eq!(r.saves[4].path, "{data}/profiles/*.sav");

        assert_eq!(r.folders["logs"].len(), 2);
        assert_eq!(
            r.folders["logs"][0].if_exists.as_deref(),
            Some("{install}/portable.txt")
        );
        assert_eq!(r.folders["logs"][1].path, "{data}/logs");

        assert_eq!(r.actions.len(), 2);
        assert_eq!(r.actions[0].id, "open_logs");
        assert_eq!(r.actions[0].open.as_deref(), Some("logs"));
        assert!(r.actions[0].help.is_some());

        assert_eq!(
            r.exit_codes.get(&120).map(String::as_str),
            Some("The game copy is missing.")
        );
        assert_eq!(r.exit_codes.get(&0).map(String::as_str), Some("ok"));
        assert_eq!(r.warnings.len(), 1, "warnings: {:?}", r.warnings);
        assert!(r.warnings[0].contains("toml"), "warnings: {:?}", r.warnings);
    }

    #[test]
    fn unknown_fields_and_bad_entries_are_dropped() {
        let mut value: serde_json::Value = serde_json::from_slice(FULL).unwrap();
        let obj = value.as_object_mut().unwrap();
        obj.insert("another_unknown".into(), serde_json::json!({"x": 1}));
        obj["inputs"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id": "",
                "label": "No id"
            }));
        obj["inputs"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id": "bad_check",
                "label": "Bad check",
                "check": { "nup_build_id": "xyz" }
            }));
        obj["settings"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id": "no_choices",
                "label": "No choices"
            }));
        obj["prepare"]["options"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id": "bad_license",
                "label": "Bad licence",
                "args": ["--bad"],
                "license": { "name": "Bad", "url": "http://insecure.example/" }
            }));
        obj["config"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id": "bad_format",
                "format": "yaml",
                "file": [{ "path": "{data}/x.yaml" }]
            }));
        obj["config"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id": "bad_config",
                "format": "ini"
            }));
        obj["exit_codes"]
            .as_object_mut()
            .unwrap()
            .insert("nope".into(), serde_json::json!("text"));
        obj["actions"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id": "",
                "label": "Missing id"
            }));
        let bytes = serde_json::to_vec(&value).unwrap();
        let r = parse(&bytes).unwrap();
        assert_eq!(r.inputs.len(), 2, "bad inputs dropped");
        assert_eq!(r.settings.len(), 5, "setting without choices dropped");
        assert_eq!(
            r.prepare.as_ref().unwrap().options.len(),
            5,
            "bad option dropped"
        );
        assert_eq!(r.config.len(), 2, "bad configs dropped");
        assert_eq!(r.actions.len(), 2, "bad action dropped");
        assert_eq!(r.exit_codes.len(), 4);
        assert!(r.exit_codes.contains_key(&0));
        assert!(
            r.warnings.iter().filter(|w| w.contains("dropped")).count() >= 7,
            "warnings: {:?}",
            r.warnings
        );
    }

    #[test]
    fn other_formats_and_oversize_files_are_refused() {
        assert!(parse(br#"{"format": 2}"#).is_err());
        assert!(parse(b"not json").is_err());
        let big = format!("{{\"format\":1,\"pad\":\"{}\"}}", "x".repeat(MAX_BYTES));
        assert!(parse(big.as_bytes()).is_err());
    }

    #[test]
    fn input_and_setting_caps_and_ids_are_enforced() {
        let mut inputs = Vec::new();
        for n in 0..33 {
            inputs.push(serde_json::json!({"id": format!("input-{n}"), "label": "Input"}));
        }
        let mut settings = Vec::new();
        for n in 0..513 {
            settings.push(serde_json::json!({
                "id": format!("setting-{n}"),
                "label": "Setting",
                "choices": [{"label": "A", "set": {"x": "1"}}]
            }));
        }
        let value = serde_json::json!({
            "format": 1,
            "inputs": inputs,
            "settings": settings
        });
        let r = parse(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert_eq!(r.inputs.len(), 32);
        assert_eq!(r.settings.len(), 512);
        assert!(
            r.warnings
                .iter()
                .filter(|w| w.contains("dropped input"))
                .count()
                == 1
        );
        assert!(
            r.warnings
                .iter()
                .filter(|w| w.contains("dropped setting"))
                .count()
                == 1
        );
    }
}
