//! Adapter protocols 2 and 3: message types and checks on everything an adapter returns. The
//! types only protocol 3 adds are in [`crate::protocol3`].
use crate::manifest::{Manifest, Role};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

/// The highest protocol this host speaks; it is what `hello` advertises.
pub const PROTOCOL: u32 = 3;
/// Every protocol an installed extension may speak.
pub const SUPPORTED: [u32; 2] = [2, 3];

pub fn supported(protocol: u32) -> bool {
    SUPPORTED.contains(&protocol)
}

/// A known extension type (the wire key stays `roles`); `None` for a word this host does not know.
pub fn parse_role(s: &str) -> Option<Role> {
    match s {
        "emulator" => Some(Role::Emulator),
        "launcher" => Some(Role::Launcher),
        "store" => Some(Role::Store),
        _ => None,
    }
}
pub const FEATURES: [&str; 10] = [
    "library",
    "page",
    "values",
    "actions",
    "metrics",
    JOBS,
    LIVE,
    ASKS,
    STORE_READINESS,
    STORE_ROUTE_FACTS,
];
/// The adapter plans jobs (`job.plan`).
pub const JOBS: &str = "jobs";
/// The adapter has questions for the player (`ask.describe`, `ask.answer`).
pub const ASKS: &str = "asks";
/// The adapter takes live settings on the session socket.
pub const LIVE: &str = "live";
/// A store adapter answers `store.readiness`.
pub const STORE_READINESS: &str = "store.readiness";
/// A store adapter answers `store.route_facts`.
pub const STORE_ROUTE_FACTS: &str = "store.route_facts";
pub const CONTROLLER_KINDS: [&str; 3] = ["dualsense", "generic", "switch_pro"];
const MAX_ASSET: u64 = 2 * 1024 * 1024;
/// Most game ids one `library.changed` event may name.
const EVENT_GAMES: usize = 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    pub version: String,
    pub roles: Vec<String>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub controllers: Vec<ControllerWant>,
    #[serde(default)]
    pub metrics: Vec<MetricSpec>,
    /// Protocol 3, required of the store type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store: Option<crate::protocol3::StoreHello>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControllerWant {
    pub kind: String,
    #[serde(default)]
    pub features: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricSpec {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub unit: String,
    #[serde(rename = "type")]
    pub kind: MetricType,
    pub min_interval_ms: u32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MetricType {
    Number,
    Integer,
    Text,
}

pub(crate) fn key_like(k: &str, max: usize, extra: &[u8]) -> bool {
    let b = k.as_bytes();
    !b.is_empty()
        && b.len() <= max
        && b[0].is_ascii_lowercase()
        && b.iter().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_' || extra.contains(c)
        })
}

/// An adapter-supplied word for a one-line warning: Debug-quoted, cut to 64 characters.
pub(crate) fn quoted(s: &str) -> String {
    format!("{:?}", s.chars().take(64).collect::<String>())
}

pub(crate) fn valid_game_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

impl Hello {
    /// Checks the reply against the installed manifest; returns warnings (unknown roles and
    /// features, which are ignored so a newer adapter works on an older MyGS).
    pub fn validate(&self, manifest: &Manifest) -> Result<Vec<String>> {
        ensure!(
            supported(self.protocol) && self.protocol == manifest.protocol,
            "adapter speaks protocol {}; its manifest says {}",
            self.protocol,
            manifest.protocol
        );
        ensure!(
            !self.version.is_empty() && self.version.chars().count() <= 32,
            "invalid adapter version"
        );
        ensure!(
            self.version == manifest.version,
            "adapter version {} does not match the manifest version {}",
            quoted(&self.version),
            manifest.version
        );
        let mut warnings = Vec::new();
        let mut roles: Vec<Role> = Vec::new();
        for r in &self.roles {
            match parse_role(r) {
                Some(role) => roles.push(role),
                None => warnings.push(format!("adapter role {} is unknown", quoted(r))),
            }
        }
        roles.sort();
        roles.dedup();
        ensure!(
            roles == manifest.roles(),
            "adapter roles do not match the manifest"
        );
        if roles.contains(&Role::Store) {
            let store = self
                .store
                .as_ref()
                .context("a store adapter's hello needs its store block")?;
            warnings.extend(store.validate()?);
        }
        for f in self
            .features
            .iter()
            .filter(|f| f.as_str() != "native_frames" && !FEATURES.contains(&f.as_str()))
        {
            warnings.push(format!("adapter feature {} is unknown", quoted(f)));
        }
        for c in &self.controllers {
            ensure!(
                CONTROLLER_KINDS.contains(&c.kind.as_str()),
                "unknown controller kind {:?}",
                c.kind
            );
        }
        ensure!(self.metrics.len() <= 64, "too many metrics");
        let mut seen = BTreeSet::new();
        for m in &self.metrics {
            ensure!(key_like(&m.key, 32, &[]), "invalid metric key {:?}", m.key);
            ensure!(seen.insert(&m.key), "duplicate metric {:?}", m.key);
            ensure!(
                m.min_interval_ms >= 250,
                "metric {} faster than 4 per second",
                m.key
            );
            ensure!(
                !m.label.is_empty() && m.label.chars().count() <= 64,
                "invalid metric label"
            );
        }
        Ok(warnings)
    }

    pub fn has(&self, feature: &str) -> bool {
        self.features.iter().any(|f| f == feature)
    }
}

/// The `params` of the host's `hello`: the protocol and the page vocabulary this host
/// understands, so an adapter can leave out what an older host would drop.
pub fn hello_params() -> Value {
    json!({
        "protocol": PROTOCOL,
        "roles_known": ["emulator", "launcher", "store"],
        "mygs": env!("CARGO_PKG_VERSION"),
        "features": FEATURES,
        "item_kinds": mygs_page::ITEM_KINDS,
        "surfaces": mygs_page::SURFACES,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Identity {
    pub scheme: String,
    pub value: String,
}

/// Most ids one game may carry.
pub const MAX_IDS: usize = 16;

impl Identity {
    /// Syntax only; the scheme vocabulary lives in the store contract.
    pub fn validate(&self) -> Result<()> {
        ensure!(key_like(&self.scheme, 32, b"-"), "invalid identity scheme");
        ensure!(
            !self.value.is_empty()
                && self.value.chars().count() <= 128
                && !self.value.chars().any(char::is_control),
            "invalid identity"
        );
        Ok(())
    }
}

/// `ids` in the order sent, then the old single `identity` when it is not already there.
pub fn merge_ids(identity: Option<&Identity>, ids: &[Identity]) -> Vec<Identity> {
    let mut out: Vec<Identity> = Vec::with_capacity(ids.len() + 1);
    for i in ids.iter().chain(identity) {
        if !out.contains(i) {
            out.push(i.clone());
        }
    }
    out
}

/// At most `MAX_IDS` well-formed ids, no duplicates.
pub fn validate_ids(ids: &[Identity]) -> Result<()> {
    ensure!(ids.len() <= MAX_IDS, "too many ids");
    for (n, i) in ids.iter().enumerate() {
        i.validate()?;
        ensure!(!ids[..n].contains(i), "duplicate id");
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameEntry {
    pub id: String,
    pub title: String,
    pub platform: String,
    #[serde(default)]
    pub identity: Option<Identity>,
    /// Every id this game is known by, most specific first (STANDARD.md, game ids).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<Identity>,
    #[serde(default)]
    pub cover: Option<PathBuf>,
    #[serde(default)]
    pub background: Option<PathBuf>,
    #[serde(default)]
    pub icon: Option<PathBuf>,
    pub installed: bool,
    #[serde(default)]
    pub badges: Vec<String>,
    #[serde(default)]
    pub version: Option<String>,
}

impl GameEntry {
    /// `ids` plus the old single `identity`, without duplicates.
    pub fn all_ids(&self) -> Vec<Identity> {
        merge_ids(self.identity.as_ref(), &self.ids)
    }

    pub fn validate(&self, roots: &Roots) -> Result<()> {
        ensure!(valid_game_id(&self.id), "invalid game id {:?}", self.id);
        ensure!(
            !self.title.trim().is_empty() && self.title.chars().count() <= 200,
            "invalid title"
        );
        ensure!(
            !self.platform.is_empty() && self.platform.chars().count() <= 32,
            "invalid platform"
        );
        if let Some(i) = &self.identity {
            i.validate()?;
        }
        validate_ids(&self.ids)?;
        for art in [&self.cover, &self.background, &self.icon]
            .into_iter()
            .flatten()
        {
            let p = roots.inside(art, true)?;
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            ensure!(ext == "png" || ext == "webp", "artwork must be PNG or WebP");
            let meta = std::fs::metadata(&p)?;
            ensure!(meta.is_file(), "artwork must be a regular file");
            ensure!(meta.len() <= MAX_ASSET, "artwork larger than 2 MiB");
        }
        ensure!(self.badges.len() <= 8, "too many badges");
        if let Some(v) = &self.version {
            ensure!(
                v.chars().count() <= 32 && !v.chars().any(char::is_control),
                "invalid version"
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DescribeParams {
    /// The adapter's game id; absent for the extension's own settings page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<String>,
    /// Protocol 3: the game's current build folder, when MyGS has one (STANDARD.md 11.4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValuesGet {
    /// `game` or `machine` only: the scopes the adapter stores.
    pub scope: mygs_page::Scope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValuesSet {
    pub scope: mygs_page::Scope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<String>,
    /// Item id to value; null removes the stored value at this scope.
    pub values: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Values {
    #[serde(default)]
    pub values: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionRun {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<String>,
    /// A `button` item id of that page; never a `launch` or `job` button.
    pub item: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ActionResult {
    /// One line for the user; the host cuts it to the first line and 200 characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaunchParams {
    pub game: String,
    pub standard: BTreeMap<String, Value>,
    /// The resolved values of the game's page and of the extension page's player items.
    pub values: BTreeMap<String, Value>,
    /// `native` or `gamescope`.
    pub capture: String,
    /// `local` or `stream`. Older callers send streaming requests without this field.
    #[serde(default = "stream_play")]
    pub play: String,
    pub controllers: Vec<String>,
    /// The id of a `launch` button on the game's `menu` surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
}

fn stream_play() -> String {
    "stream".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionStarted {
    pub game: String,
    pub session: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionEnded {
    pub game: String,
    pub session: String,
    /// Absent when the process was killed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

/// What an adapter tells MyGS without being asked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Event {
    #[serde(rename = "library.changed")]
    LibraryChanged {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        games: Option<Vec<String>>,
    },
    #[serde(rename = "page.changed")]
    PageChanged {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        game: Option<String>,
    },
    #[serde(rename = "settings.changed")]
    SettingsChanged {
        /// `game` or `machine`.
        scope: mygs_page::Scope,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        game: Option<String>,
    },
}

impl Event {
    /// The event of one adapter message without `id`; `None` when it is not one of the three.
    pub fn from_message(msg: &Value) -> Option<Event> {
        let method = msg.get("method")?;
        let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
        let event: Event =
            serde_json::from_value(json!({"method": method, "params": params})).ok()?;
        Some(match event {
            Event::SettingsChanged { scope, .. }
                if !matches!(scope, mygs_page::Scope::Game | mygs_page::Scope::Machine) =>
            {
                return None;
            }
            Event::LibraryChanged { games: Some(g) }
                if g.len() > EVENT_GAMES || !g.iter().all(|id| valid_game_id(id)) =>
            {
                Event::LibraryChanged { games: None }
            }
            e => e,
        })
    }
}

/// Most bytes of a section or action icon.
pub const MAX_ICON: u64 = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Icon {
    pub content_type: &'static str,
    pub data: Vec<u8>,
}

const SVG_ELEMENTS: [&str; 19] = [
    "svg",
    "g",
    "path",
    "circle",
    "ellipse",
    "line",
    "polyline",
    "polygon",
    "rect",
    "title",
    "desc",
    "defs",
    "linearGradient",
    "radialGradient",
    "stop",
    "clipPath",
    "mask",
    "symbol",
    "use",
];
const SVG_ATTRS: [&str; 49] = [
    "id",
    "class",
    "d",
    "x",
    "y",
    "x1",
    "y1",
    "x2",
    "y2",
    "cx",
    "cy",
    "r",
    "rx",
    "ry",
    "width",
    "height",
    "points",
    "viewBox",
    "preserveAspectRatio",
    "transform",
    "fill",
    "fill-opacity",
    "fill-rule",
    "stroke",
    "stroke-width",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-opacity",
    "opacity",
    "clip-path",
    "clip-rule",
    "mask",
    "offset",
    "stop-color",
    "stop-opacity",
    "gradientUnits",
    "gradientTransform",
    "spreadMethod",
    "version",
    "aria-hidden",
    "role",
    "focusable",
    "href",
    "xlink:href",
    "xmlns",
    "xmlns:xlink",
];

fn svg_value_ok(name: &str, value: &str) -> bool {
    if value.contains(['&', '\\', '<']) {
        return false;
    }
    let l = value.to_ascii_lowercase();
    if ["image-set(", "expression(", "javascript:"]
        .iter()
        .any(|b| l.contains(b))
    {
        return false;
    }
    if l.match_indices("url(")
        .any(|(i, _)| !l[i + 4..].starts_with('#'))
    {
        return false;
    }
    match name {
        "xmlns" => value == "http://www.w3.org/2000/svg",
        "xmlns:xlink" => value == "http://www.w3.org/1999/xlink",
        "href" | "xlink:href" => value.starts_with('#'),
        _ => true,
    }
}

/// Whether an SVG is plain drawing, by allowlist: an optional leading `<?xml ...?>`, comments
/// without `<` or `--`, text only inside `title`/`desc`, a fixed set of elements and attributes,
/// quoted values only, `href` and `url(` only to `#...`, no `&` or `\\`, fixed namespaces.
fn svg_is_inert(svg: &str) -> bool {
    let mut rest = svg;
    if let Some(r) = rest.strip_prefix("<?xml") {
        if !r.starts_with(char::is_whitespace) {
            return false;
        }
        match r.find("?>") {
            Some(e) if !r[..e].contains('<') => rest = &r[e + 2..],
            _ => return false,
        }
    }
    let mut stack: Vec<&str> = Vec::new();
    let mut root = false;
    while !rest.is_empty() {
        let (text, tail) = rest.split_at(rest.find('<').unwrap_or(rest.len()));
        let in_text = matches!(stack.last(), Some(&("title" | "desc")));
        if !(text.trim().is_empty() || in_text && !text.contains('&')) {
            return false;
        }
        rest = tail;
        if rest.is_empty() {
            break;
        }
        if let Some(r) = rest.strip_prefix("<!--") {
            match r.find("-->") {
                Some(e)
                    if !r[..e].contains(['<'])
                        && !r[..e].contains("--")
                        && !r[..e].ends_with('-') =>
                {
                    rest = &r[e + 3..]
                }
                _ => return false,
            }
            continue;
        }
        if rest.starts_with("<?") || rest.starts_with("<!") {
            return false;
        }
        let r = &rest[1..];
        let closing = r.starts_with('/');
        let r = r.strip_prefix('/').unwrap_or(r);
        let n = r
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(r.len());
        let Some(&name) = SVG_ELEMENTS.iter().find(|e| **e == &r[..n]) else {
            return false;
        };
        let mut r = &r[n..];
        if closing {
            let r = r.trim_start();
            if stack.pop() != Some(name) {
                return false;
            }
            let Some(r) = r.strip_prefix('>') else {
                return false;
            };
            rest = r;
            continue;
        }
        if !root && name != "svg" {
            return false;
        }
        root = true;
        let mut seen: Vec<&str> = Vec::new();
        let self_closed = loop {
            let t = r.trim_start();
            let spaced = t.len() != r.len();
            r = t;
            if let Some(x) = r.strip_prefix('>') {
                r = x;
                break false;
            }
            if let Some(x) = r.strip_prefix("/>") {
                r = x;
                break true;
            }
            if !spaced {
                return false;
            }
            let n = r
                .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':')))
                .unwrap_or(r.len());
            let Some(&attr) = SVG_ATTRS.iter().find(|a| **a == &r[..n]) else {
                return false;
            };
            if seen.contains(&attr) {
                return false;
            }
            seen.push(attr);
            let Some(x) = r[n..].trim_start().strip_prefix('=') else {
                return false;
            };
            let x = x.trim_start();
            let Some(q @ ('"' | '\'')) = x.chars().next() else {
                return false;
            };
            let Some(e) = x[1..].find(q) else {
                return false;
            };
            if !svg_value_ok(attr, &x[1..1 + e]) {
                return false;
            }
            r = &x[e + 2..];
        };
        if !self_closed {
            stack.push(name);
        }
        rest = r;
    }
    stack.is_empty()
}

/// An icon file of an extension: a safe relative path inside `install` with no link on the way,
/// a regular PNG or SVG of at most `MAX_ICON` bytes.
pub fn read_icon(install: &Path, relative: &str) -> Result<Icon> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let rel = crate::manifest::safe_relative(relative)?;
    let ext = rel
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    ensure!(ext == "png" || ext == "svg", "icon must be PNG or SVG");
    let mut at = install.to_path_buf();
    for part in rel.components() {
        at.push(part);
        let meta =
            std::fs::symlink_metadata(&at).with_context(|| format!("missing icon {relative}"))?;
        ensure!(
            !meta.file_type().is_symlink(),
            "icon {relative} goes through a link"
        );
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&at)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "icon {relative} is not a regular file");
    ensure!(
        meta.len() <= MAX_ICON,
        "icon {relative} is larger than 256 KiB"
    );
    let mut data = Vec::new();
    file.take(MAX_ICON + 1).read_to_end(&mut data)?;
    ensure!(
        data.len() as u64 <= MAX_ICON,
        "icon {relative} is larger than 256 KiB"
    );
    let content_type = if ext == "png" {
        ensure!(
            data.starts_with(b"\x89PNG\r\n\x1a\n"),
            "icon {relative} is not a PNG"
        );
        "image/png"
    } else {
        let text = String::from_utf8_lossy(&data);
        ensure!(text.contains("<svg"), "icon {relative} is not an SVG");
        ensure!(svg_is_inert(&text), "icon {relative} has active content");
        "image/svg+xml"
    };
    Ok(Icon { content_type, data })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaunchPlan {
    pub argv: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
    #[serde(default)]
    pub writable: Vec<PathBuf>,
    /// Accepted for compatibility with older adapters.
    #[serde(default)]
    pub native_frames: bool,
    #[serde(default)]
    pub controllers: Vec<String>,
    /// The host validates this optional mapping against its controller profile schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller_profile: Option<serde_json::Value>,
    #[serde(default)]
    pub applied: mygs_page::standard::Applied,
    /// The program renders HDR10 when MyGS sets `MSS_STREAM_HDR=1` (STANDARD 6.1). Absent: SDR.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hdr: bool,
    /// Protocol 3: run the program through a compatibility tool MyGS picks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compat: Option<crate::protocol3::Compat>,
    /// Protocol 3: message per exit code, or `"ok"` for a normal quit.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub exit_codes: BTreeMap<i32, String>,
    /// Protocol 3: save paths backed up after each session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub saves: Vec<PathBuf>,
}

/// Whether `name` fits the last part of a save path, where `*` stands for any text.
pub fn wildcard_matches(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    let (mut pi, mut ni) = (0usize, 0usize);
    let mut star = None;
    let mut mark = 0usize;
    while ni < name.len() {
        if pi < pattern.len() && pattern[pi] == name[ni] {
            pi += 1;
            ni += 1;
        } else if pi < pattern.len() && pattern[pi] == '*' {
            star = Some(pi);
            pi += 1;
            mark = ni;
        } else if let Some(index) = star {
            pi = index + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    while pi < pattern.len() && pattern[pi] == '*' {
        pi += 1;
    }
    pi == pattern.len()
}

const MAX_EXIT_CODES: usize = 32;
const MAX_SAVES: usize = 16;

fn validate_save_path(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute(),
        "save {} must be an absolute path",
        path.display()
    );
    let components: Vec<_> = path.components().collect();
    ensure!(
        components.len() >= 2 && matches!(components.last(), Some(Component::Normal(_))),
        "save {} must name a path inside a root",
        path.display()
    );
    let last = components.len() - 1;
    for (index, part) in components.iter().enumerate() {
        match part {
            Component::RootDir => {}
            Component::Normal(name) => {
                let bytes = name.as_encoded_bytes();
                ensure!(!bytes.contains(&0), "save path has a NUL byte");
                if bytes.contains(&b'*') {
                    ensure!(
                        index == last,
                        "save {} may use * only in its last part",
                        path.display()
                    );
                }
            }
            _ => bail!("save {} must not contain . or .. parts", path.display()),
        }
    }
    Ok(())
}

fn check_save_root(path: &Path, roots: &[PathBuf]) -> Result<()> {
    let wildcard = path
        .file_name()
        .is_some_and(|name| name.as_encoded_bytes().contains(&b'*'));
    let inside = |resolved: &Path| roots.iter().any(|root| resolved.starts_with(root));
    if !wildcard {
        match fs::symlink_metadata(path) {
            Ok(_) => {
                let resolved = path
                    .canonicalize()
                    .with_context(|| format!("save {} cannot be resolved", path.display()))?;
                ensure!(
                    inside(&resolved),
                    "save {} is outside the extension's folders",
                    path.display()
                );
                return Ok(());
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    let target = if wildcard {
        path.parent().context("save path has no parent")?
    } else {
        path
    };
    let existing = target
        .ancestors()
        .find(|ancestor| {
            !ancestor
                .symlink_metadata()
                .is_err_and(|error| error.kind() == ErrorKind::NotFound)
        })
        .context("save path has no existing ancestor")?;
    let base = existing
        .canonicalize()
        .with_context(|| format!("save {} cannot be resolved", path.display()))?;
    ensure!(
        base.is_dir(),
        "save {} parent is not a directory",
        path.display()
    );
    let resolved = base.join(
        target
            .strip_prefix(existing)
            .context("save path resolution")?,
    );
    ensure!(
        inside(&resolved),
        "save {} is outside the extension's folders",
        path.display()
    );
    Ok(())
}

/// A job-built program is missing or no longer matches its certification.
#[derive(Debug)]
pub struct GeneratedChanged;

impl std::fmt::Display for GeneratedChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("generated-changed")
    }
}

impl std::error::Error for GeneratedChanged {}

impl LaunchPlan {
    fn validate_declarations(&self) -> Result<()> {
        use mygs_page::validate::short_line;

        ensure!(
            self.exit_codes.len() <= MAX_EXIT_CODES,
            "too many exit codes"
        );
        for (code, message) in &self.exit_codes {
            ensure!(
                short_line(message, 200),
                "exit message for code {code} is empty, too long or has a control character"
            );
        }
        ensure!(self.saves.len() <= MAX_SAVES, "too many save paths");
        for save in &self.saves {
            validate_save_path(save)?;
        }
        Ok(())
    }

    /// The parts only a protocol 3 adapter may ask for.
    pub fn validate_protocol(&self, protocol: u32) -> Result<()> {
        if let Some(compat) = &self.compat {
            ensure!(protocol >= 3, "a compatibility tool needs protocol 3");
            compat.validate()?;
        }
        if !self.exit_codes.is_empty() || !self.saves.is_empty() {
            ensure!(protocol >= 3, "exit messages and saves need protocol 3");
        }
        self.validate_declarations()
    }

    /// Check the plan and turn it into a session `Game`.
    ///
    /// This consumes the plan and keeps only what `Game` holds. `writable`,
    /// `native_frames`, `controllers` and `applied` are dropped, so a caller that needs
    /// them (capture choice, controller setup, storage permissions) must read them from
    /// the plan before calling. `roots.install` must be the version folder
    /// (`<id>/<version>/`), not the extension folder `<id>/`: the data folder sits inside
    /// the latter, and every `writable` path in it would then count as installed code.
    pub fn into_game(self, id: &str, name: &str, roots: &Roots) -> Result<mss_session::Game> {
        self.validate_declarations()?;
        let install = roots.install.canonicalize()?;
        let exe = roots.launch_program(&self.argv, &install)?;
        let cwd = roots.working_directory(&self.cwd)?;
        let mut writable_roots = Vec::with_capacity(self.writable.len());
        for w in &self.writable {
            let p = roots.inside(w, false)?;
            check_writable_overlap(&p, &install, w)?;
            writable_roots.push(p);
        }
        if !self.saves.is_empty() {
            writable_roots.push(
                roots
                    .data
                    .canonicalize()
                    .with_context(|| format!("data folder {} is missing", roots.data.display()))?,
            );
            for save in &self.saves {
                check_save_root(save, &writable_roots)?;
            }
        }
        for c in &self.controllers {
            ensure!(
                CONTROLLER_KINDS.contains(&c.as_str()),
                "unknown controller kind {c:?}"
            );
        }
        check_process_inputs(&self.argv, &self.env)?;
        let game = mss_session::Game {
            process_visibility: mss_session::ProcessVisibility::Private,
            id: id.into(),
            name: name.into(),
            executable: exe,
            args: self.argv[1..].to_vec(),
            cwd: Some(cwd),
            env: self.env,
        };
        game.validate_session_environment()?;
        Ok(game)
    }
}

fn check_writable_overlap(path: &Path, install: &Path, declared: &Path) -> Result<()> {
    ensure!(
        !path.starts_with(install) && !install.starts_with(path),
        "writable {} overlaps the extension's install folder",
        declared.display()
    );
    Ok(())
}

fn check_process_inputs(argv: &[String], env: &BTreeMap<String, String>) -> Result<()> {
    for key in env.keys() {
        ensure!(
            !["MYGS_", "MSS_"].iter().any(|p| key.starts_with(p)),
            "environment {key} is reserved for MyGS"
        );
    }
    ensure!(argv.iter().all(|arg| !arg.contains('\0')), "NUL in argv");
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobPlanParams {
    /// The id of a `button` with `job: true` on that page (game page with `game`, else the
    /// extension page).
    pub job: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<String>,
    /// `{}` for protocol 2; a [`crate::protocol3::JobParamsV3`] for protocol 3.
    #[serde(default)]
    pub params: serde_json::Map<String, Value>,
    /// True for the run after a cancel (3.4).
    #[serde(default)]
    pub cleanup: bool,
    /// The last progress of the job this one replaces, when the plan said `resumable` (3.4).
    #[serde(default)]
    pub resume: Option<JobResume>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobResume {
    pub step: u32,
    pub done: Option<u64>,
    pub total: Option<u64>,
}

fn default_progress() -> String {
    "frames".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobPlan {
    pub label: String,
    pub steps: Vec<String>,
    pub argv: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
    #[serde(default)]
    pub writable: Vec<PathBuf>,
    pub admission: JobAdmission,
    #[serde(default)]
    pub notify: JobNotify,
    #[serde(default)]
    pub changes_software: bool,
    #[serde(default)]
    pub resumable: bool,
    #[serde(default)]
    pub cleanup: bool,
    /// Bytes the job will write into its location (protocol 3); MyGS refuses the job before it
    /// starts when they do not fit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<u64>,
    /// Run the job's program through a compatibility tool (protocol 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compat: Option<crate::protocol3::Compat>,
    /// `frames` for JSON frames on the progress descriptor (default), or `lines` for
    /// plain lines on the program's stdout (protocol 3).
    #[serde(default = "default_progress")]
    pub progress: String,
    /// Files the job must leave behind for exit 0 to succeed (protocol 3).
    #[serde(default)]
    pub done: Vec<String>,
}

impl JobPlan {
    /// The parts only a protocol 3 adapter may ask for.
    pub fn validate_protocol(&self, protocol: u32) -> Result<()> {
        if let Some(compat) = &self.compat {
            ensure!(protocol >= 3, "a compatibility tool needs protocol 3");
            compat.validate()?;
        }
        ensure!(
            self.progress == "frames" || self.progress == "lines",
            "unknown job progress {}",
            quoted(&self.progress)
        );
        if self.progress != "frames" || !self.done.is_empty() {
            ensure!(
                protocol >= 3,
                "plain-line progress and done files need protocol 3"
            );
        }
        Ok(())
    }

    /// Check a worker plan before any of its writable directories are created.
    pub fn validate(&self, roots: &Roots) -> Result<()> {
        use mygs_page::validate::short_line;

        ensure!(short_line(&self.label, 80), "bad job label");
        ensure!(
            (1..=16).contains(&self.steps.len())
                && self.steps.iter().all(|step| short_line(step, 40)),
            "bad job steps"
        );
        ensure!(
            !(self.admission.pauses_while_playing && self.admission.runs_while_playing),
            "job admission has conflicting play flags"
        );

        let install = roots.install.canonicalize()?;
        roots.installed_program(&self.argv, &install)?;
        roots.working_directory(&self.cwd)?;
        check_process_inputs(&self.argv, &self.env)?;
        for (key, value) in &self.env {
            ensure!(
                !key.is_empty() && !key.contains(['=', '\0']) && !value.contains('\0'),
                "invalid source environment entry"
            );
        }
        for path in &self.writable {
            ensure!(
                path.is_absolute()
                    && path
                        .components()
                        .all(|part| matches!(part, Component::RootDir | Component::Normal(_))),
                "writable {} must be an absolute path",
                path.display()
            );
            // A dangling link or an error other than NotFound must fail resolution.
            let existing = path
                .ancestors()
                .find(|ancestor| {
                    !ancestor
                        .symlink_metadata()
                        .is_err_and(|err| err.kind() == ErrorKind::NotFound)
                })
                .context("writable has no existing ancestor")?;
            let base = roots.inside(existing, false)?;
            ensure!(base.is_dir(), "writable ancestor is not a directory");
            let resolved = base.join(path.strip_prefix(existing)?);
            check_writable_overlap(&resolved, &install, path)?;
        }
        ensure!(
            self.progress == "frames" || self.progress == "lines",
            "unknown job progress {}",
            quoted(&self.progress)
        );
        ensure!(self.done.len() <= 16, "too many done files");
        for done in &self.done {
            let path = Path::new(done);
            ensure!(
                path.is_absolute()
                    && path
                        .components()
                        .all(|part| matches!(part, Component::RootDir | Component::Normal(_))),
                "done file {done} must be an absolute path"
            );
            ensure!(
                self.writable
                    .iter()
                    .any(|folder| path.starts_with(folder) && path != folder),
                "done file {done} must be inside a writable folder"
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobAdmission {
    #[serde(default)]
    pub blocks_launch: bool,
    #[serde(default)]
    pub pauses_while_playing: bool,
    #[serde(default)]
    pub runs_while_playing: bool,
    #[serde(default)]
    pub counts_against_downloads: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobNotify {
    pub completed: bool,
    pub failed: bool,
}

impl Default for JobNotify {
    fn default() -> Self {
        Self {
            completed: true,
            failed: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Roots {
    pub install: PathBuf,
    pub data: PathBuf,
    pub user: Vec<PathBuf>,
    pub generated: BTreeMap<PathBuf, String>,
    /// Build folders MyGS gave this game or job (protocol 3). Like `data/generated`, a program
    /// in one runs only when `generated` certifies it.
    pub builds: Vec<PathBuf>,
    /// Folders a store-type extension's game is installed in, in a game location MyGS chose
    /// (protocol 3). A program in one runs as installed.
    pub games: Vec<PathBuf>,
}

impl Roots {
    fn launch_program(&self, argv: &[String], install: &Path) -> Result<PathBuf> {
        let program = Path::new(argv.first().context("empty argv")?);
        let generated = self.data.join("generated");
        // Check the supplied path first. A link within generated may point back into install,
        // and a missing generated executable must still get the typed refusal.
        if program.starts_with(&generated)
            || has_generated_prefix(program, &generated)
            || self.builds.iter().any(|b| program.starts_with(b))
        {
            return self.generated_program(program);
        }
        let canonical = self.inside(program, true)?;
        if canonical.starts_with(&generated)
            || self
                .data
                .canonicalize()
                .is_ok_and(|data| canonical.starts_with(data.join("generated")))
            || self
                .builds
                .iter()
                .any(|b| b.canonicalize().is_ok_and(|b| canonical.starts_with(b)))
        {
            // An alias into generated is not the canonical path certified by the host.
            bail!(GeneratedChanged);
        }
        if self
            .games
            .iter()
            .any(|g| g.canonicalize().is_ok_and(|g| canonical.starts_with(g)))
        {
            ensure!(canonical.is_file(), "program is not a file");
            return Ok(canonical);
        }
        self.check_installed_program(canonical, install)
    }

    fn generated_program(&self, program: &Path) -> Result<PathBuf> {
        let check = || -> Result<PathBuf> {
            let canonical = program.canonicalize()?;
            ensure!(
                canonical.as_os_str() == program.as_os_str(),
                GeneratedChanged
            );
            let open_program = || {
                let parent = canonical.parent().context("missing program parent")?;
                let directory = open_directory_no_links(parent)?;
                open_child(
                    &directory,
                    canonical.file_name().context("missing program name")?,
                    0,
                )
            };
            let opened = open_program()?;
            let expected = self.generated.get(&canonical).ok_or(GeneratedChanged)?;
            let before = opened.metadata()?;
            ensure!(hash_matches(&opened, expected)?, GeneratedChanged);
            let current = open_program()?.metadata()?;
            ensure!(
                (before.dev(), before.ino()) == (current.dev(), current.ino())
                    && (before.ctime(), before.ctime_nsec())
                        == (current.ctime(), current.ctime_nsec()),
                GeneratedChanged
            );
            Ok(canonical)
        };
        check().map_err(|error| {
            if error.is::<GeneratedChanged>() {
                error
            } else {
                error.context(GeneratedChanged)
            }
        })
    }

    fn installed_program(&self, argv: &[String], install: &Path) -> Result<PathBuf> {
        let program = argv.first().context("empty argv")?;
        let exe = self.inside(Path::new(program), true)?;
        if self
            .games
            .iter()
            .any(|g| g.canonicalize().is_ok_and(|g| exe.starts_with(g)))
        {
            ensure!(exe.is_file(), "program is not a file");
            return Ok(exe);
        }
        self.check_installed_program(exe, install)
    }

    fn check_installed_program(&self, exe: PathBuf, install: &Path) -> Result<PathBuf> {
        ensure!(
            exe.starts_with(install),
            "program must be inside the extension"
        );
        ensure!(exe.is_file(), "program is not a file");
        Ok(exe)
    }

    fn working_directory(&self, path: &Path) -> Result<PathBuf> {
        let cwd = self.inside(path, true)?;
        ensure!(cwd.is_dir(), "working directory is not a directory");
        Ok(cwd)
    }

    /// Canonical `path` if it lies in a root. The install root counts only when allowed.
    pub fn inside(&self, path: &Path, allow_install: bool) -> Result<PathBuf> {
        ensure!(
            path.is_absolute(),
            "adapter path must be absolute: {}",
            path.display()
        );
        let p = path
            .canonicalize()
            .with_context(|| format!("missing {}", path.display()))?;
        let install = allow_install.then_some(&self.install);
        for root in install
            .into_iter()
            .chain([&self.data])
            .chain(&self.user)
            .chain(&self.builds)
            .chain(&self.games)
        {
            if let Ok(r) = root.canonicalize()
                && p.starts_with(&r)
            {
                return Ok(p);
            }
        }
        bail!("{} is outside the extension's folders", path.display())
    }
}

// Check a prefix spelled using parent components before canonicalization can follow a link
// from generated back into install.
fn has_generated_prefix(program: &Path, generated: &Path) -> bool {
    if !program
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return false;
    }
    let mut prefix = PathBuf::new();
    for component in program.components() {
        if component == Component::ParentDir {
            prefix.pop();
        } else {
            prefix.push(component);
        }
        if prefix == generated {
            return true;
        }
    }
    false
}

fn hash_matches(file: &File, expected: &str) -> Result<bool> {
    Ok(generated_executable_digest(file)? == expected)
}

/// Hash a pinned regular executable and refuse concurrent writes or permission changes.
pub fn generated_executable_digest(file: &File) -> Result<String> {
    let before = file.metadata()?;
    ensure!(
        before.is_file() && before.mode() & 0o111 != 0,
        "not a regular executable"
    );
    let mut hash = Sha256::new();
    let bytes = std::io::copy(&mut file.take(before.len().saturating_add(1)), &mut hash)?;
    let after = file.metadata()?;
    ensure!(
        bytes == before.len()
            && before.len() == after.len()
            && before.modified()? == after.modified()?
            && (before.ctime(), before.ctime_nsec()) == (after.ctime(), after.ctime_nsec()),
        "executable changed during verification"
    );
    Ok(format!("{:x}", hash.finalize()))
}

pub(crate) fn anchored(directory: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()))
}

pub(crate) fn open_child(directory: &File, name: &std::ffi::OsStr, flags: i32) -> Result<File> {
    Ok(OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | flags)
        .open(anchored(directory).join(name))?)
}

pub(crate) fn open_directory_no_links(path: &Path) -> Result<File> {
    ensure!(path.is_absolute(), "directory path must be absolute");
    let mut directory = File::open("/")?;
    for component in path.components().skip(1) {
        let Component::Normal(name) = component else {
            bail!("invalid directory component");
        };
        directory = open_child(&directory, name, libc::O_DIRECTORY)?;
    }
    Ok(directory)
}
