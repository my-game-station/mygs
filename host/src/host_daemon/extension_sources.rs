//! Extension sources: the signed indexes the owner adds, their merged store listing and its
//! images (`extensions.sources.*`, `extensions.store.*`). Control only: no paired device
//! reaches any of it. Installing goes through `extensions.inspect` and `extensions.install`.
use super::{Shared, blocking};
use crate::operations::jobs;
use anyhow::{Context, Result};
use mygs_extension::catalog::{self, Listed};
use mygs_extension::install::Fetch;
use mygs_extension::sources::{
    self, BUILT_IN_ID, BuiltIn, Entry, FormatUnsupported, INDEX_LIMIT, Index, KeyChanged,
    SIGNATURE_LIMIT, SignatureInvalid, UrlMismatch, fingerprint,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const WARNING: &str = "Not certified by MyGS. It could be risky.";
const STATE_FILE: &str = "extension-sources.json";
const STATE_LIMIT: u64 = 32 * 1024 * 1024;
const IMAGE_LIMIT: u64 = 2 * 1024 * 1024;
const REDIRECTS: usize = 3;
const STALE_SECS: u64 = 6 * 60 * 60;
const RETRY_SECS: u64 = 10 * 60;
/// A saved picture is fetched again after this: one can change at the same address.
const PICTURE_SECS: u64 = 24 * 60 * 60;
/// A repository is asked again after this: GitHub answers 60 requests an hour.
const ABOUT_SECS: u64 = 60 * 60;
const GITHUB_API: &str = "https://api.github.com";
const GITHUB_RAW: &str = "https://raw.githubusercontent.com";
/// How long a bad signature or an old serial may last before the source counts as broken:
/// the index and its signature are cached apart, so one can be newer than the other.
const GRACE_SECS: u64 = 60 * 60;
/// Any such run of failures counts as broken in the end, or a blocked network would keep a
/// withdrawn entry listed for good.
const FAILING_SECS: u64 = 7 * 24 * 60 * 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceRecord {
    pub id: String,
    pub url: String,
    pub key: String,
    pub certified: bool,
    pub accepted: bool,
    pub name: String,
    pub publisher: String,
    pub entries: Vec<Entry>,
    pub refreshed_unix: u64,
    pub broken: Option<String>,
    pub serial: u64,
    pub index_sha256: String,
    /// A failure that may pass by itself, and when it was first seen.
    #[serde(default)]
    pub failing: Option<Failing>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Failing {
    pub code: String,
    /// When this code was first seen; a different code starts it again.
    pub since_unix: u64,
    /// The first of any such failure since the last good check.
    #[serde(default)]
    pub first_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourcesState {
    pub version: u32,
    pub sources: Vec<SourceRecord>,
    /// Lowercase `host/owner/repo` to the id of the source whose details are shown.
    pub choices: BTreeMap<String, String>,
    /// Extension id to the id of the source it was installed from; kept after the source goes.
    pub installed_from: BTreeMap<String, String>,
}

impl Default for SourcesState {
    fn default() -> Self {
        Self {
            version: 1,
            sources: vec![],
            choices: Default::default(),
            installed_from: Default::default(),
        }
    }
}

pub struct ImageReply {
    pub status: u16,
    pub location: Option<String>,
    pub bytes: Vec<u8>,
}

/// One HTTPS hop of an image fetch, to an address the host checked.
pub trait ImageFetch {
    fn resolve(&self, host: &str) -> Result<Vec<IpAddr>>;
    fn get(&self, url: &str, address: IpAddr, limit: u64) -> Result<ImageReply>;
}

/// `ToSocketAddrs` and curl pinned to the checked address, never following redirects itself.
/// Production uses 443 and the system trust store; tests serve a local port and a test CA.
pub struct CurlImages {
    port: u16,
    ca_file: Option<PathBuf>,
}

impl Default for CurlImages {
    fn default() -> Self {
        Self {
            port: 443,
            ca_file: None,
        }
    }
}

impl ImageFetch for CurlImages {
    fn resolve(&self, host: &str) -> Result<Vec<IpAddr>> {
        use std::net::ToSocketAddrs;
        Ok((host, self.port)
            .to_socket_addrs()?
            .map(|a| a.ip())
            .collect())
    }
    fn get(&self, url: &str, address: IpAddr, limit: u64) -> Result<ImageReply> {
        use std::io::Read;
        let (host, rest) = https_host(url).context("not an https address")?;
        let url = match self.port {
            443 => url.to_string(),
            port => format!("https://{host}:{port}{rest}"),
        };
        let target = match address {
            IpAddr::V4(a) => a.to_string(),
            IpAddr::V6(a) => format!("[{a}]"),
        };
        let port = self.port;
        let headers = tempfile::NamedTempFile::new()?;
        let mut curl = std::process::Command::new("curl");
        curl.arg("-q")
            .args(["--silent", "--show-error", "--globoff", "--proto", "=https"])
            .args(["--noproxy", "*", "--max-time", "30"])
            .args(["--max-filesize", &limit.to_string()])
            .args(["--resolve", &format!("{host}:{port}:{target}")])
            .args(["--connect-to", &format!("::{target}:{port}")]);
        if let Some(ca) = &self.ca_file {
            curl.arg("--cacert").arg(ca);
        }
        let mut child = curl
            .arg("--dump-header")
            .arg(headers.path())
            .arg("--")
            .arg(&url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .context("curl is required")?;
        let stderr = child.stderr.take().context("no stderr")?;
        let drain = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.take(64 * 1024).read_to_string(&mut text);
            text
        });
        let mut bytes = vec![];
        let read = child
            .stdout
            .take()
            .context("no stdout")?
            .take(limit + 1)
            .read_to_end(&mut bytes);
        // `--max-filesize` does not stop a body sent without Content-Length.
        if read.is_err() || bytes.len() as u64 > limit {
            let _ = child.kill();
            let _ = child.wait();
            let _ = drain.join();
            anyhow::bail!("reply larger than {limit} bytes or unreadable");
        }
        let status = child.wait()?;
        let stderr = drain.join().unwrap_or_default();
        anyhow::ensure!(
            status.success(),
            "curl failed ({status}): {}",
            stderr.trim()
        );
        let mut head = String::new();
        std::fs::File::open(headers.path())?
            .take(64 * 1024)
            .read_to_string(&mut head)?;
        let mut lines = head.lines();
        let status = lines
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse().ok())
            .context("no status")?;
        let location = lines.find_map(|l| {
            let (name, value) = l.split_once(':')?;
            name.eq_ignore_ascii_case("location")
                .then(|| value.trim().to_string())
        });
        Ok(ImageReply {
            status,
            location,
            bytes,
        })
    }
}

/// An installed extension as the store sees it: `url` is the repository its install recorded.
pub struct Installed {
    pub id: String,
    pub name: String,
    pub url: Option<String>,
}

/// The entry each installed extension was installed from, by extension id, as the state file in
/// `data` has them. An unreadable file gives none.
pub(crate) fn installed_entries(data: &Path) -> BTreeMap<String, Entry> {
    let state = jobs::read_bounded(&data.join(STATE_FILE), STATE_LIMIT).and_then(|value| {
        Ok(value
            .map(serde_json::from_value::<SourcesState>)
            .transpose()?)
    });
    let state = match state {
        Ok(state) => state.unwrap_or_default(),
        Err(e) => {
            log(&format!("state: entries not read ({e:#})"));
            return BTreeMap::new();
        }
    };
    let entry = |id: &String, source: &String| {
        let source = state.sources.iter().find(|s| &s.id == source)?;
        source.entries.iter().find(|e| &e.id == id).cloned()
    };
    state
        .installed_from
        .iter()
        .filter_map(|(id, source)| Some((id.clone(), entry(id, source)?)))
        .collect()
}

/// The host's sources: its state file, image cache and fetchers.
pub struct Sources {
    state: PathBuf,
    images: PathBuf,
    fetch: Arc<dyn Fetch + Send + Sync>,
    image_fetch: Arc<dyn ImageFetch + Send + Sync>,
    keys: Vec<String>,
    built_in: Option<BuiltIn>,
    /// Held across fetches (add and refresh), so a slow source never blocks an install.
    refresh_lock: Mutex<()>,
    /// Held for each read-modify-write of the state file.
    edit_lock: Mutex<()>,
    refreshing: AtomicBool,
    /// When the state last failed to save: its check times are then not on disk.
    save_failed: AtomicU64,
    /// What repositories said about themselves, and when.
    told: Mutex<BTreeMap<String, (std::time::Instant, Value)>>,
    /// Addresses of shown pictures whose saved copy is old, for `refresh_images`.
    old_images: Mutex<Vec<String>>,
}

type Refusal = &'static str;

pub(super) fn refused(code: &str) -> Value {
    json!({"ok": false, "code": code, "error": code})
}

fn log(message: &str) {
    mygs_library::log::line("extension-sources", message);
}

fn refusal(url: &str, code: Refusal, cause: &anyhow::Error) -> Refusal {
    log(&format!("{url}: {code} ({cause:#})"));
    code
}

fn code(e: &anyhow::Error) -> Refusal {
    if e.is::<KeyChanged>() {
        "key-changed"
    } else if e.is::<SignatureInvalid>() {
        "source-signature-invalid"
    } else if e.is::<FormatUnsupported>() {
        "source-format-unsupported"
    } else if e.is::<UrlMismatch>() {
        "source-url-mismatch"
    } else {
        "source-index-invalid"
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The canonical (lowercase) host of an `https://` address and the rest of it. The host is a
/// DNS name or a canonical dotted-quad IPv4: no port, user, IPv6, trailing dot or other IPv4
/// spelling (`127.1`, `0x7f.0.0.1`, `2130706433`, `010.0.0.1`).
fn https_host(url: &str) -> Option<(String, &str)> {
    let rest = url.strip_prefix("https://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = sources::canonical_host(&rest[..end])?;
    Some((host, &rest[end..]))
}

fn image_type(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if b.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// A changed key stops an added source for good. The built-in key is pinned by the build and
/// that source cannot be added again, so it is checked again.
fn sticky(s: &SourceRecord) -> bool {
    s.id != BUILT_IN_ID && s.broken.as_deref() == Some("key-changed")
}

/// Whether a source is to be checked again.
fn due(s: &SourceRecord, now: u64) -> bool {
    let healthy = s.broken.is_none() && s.failing.is_none();
    let wait = if healthy { STALE_SECS } else { RETRY_SECS };
    // A check time in the future means the clock was set back.
    !sticky(s) && (s.refreshed_unix > now || s.refreshed_unix <= now.saturating_sub(wait))
}

/// Records the result of a check: `None` is a good one.
fn settle(record: &mut SourceRecord, failure: Option<Refusal>, now: u64) {
    let Some(code) = failure else {
        record.broken = None;
        record.failing = None;
        return;
    };
    if !matches!(
        code,
        "source-unreachable" | "source-signature-invalid" | "source-rollback"
    ) {
        record.broken = Some(code.into());
        record.failing = None;
        return;
    }
    let (since, first) = record.failing.as_ref().map_or((now, now), |f| {
        let since = if f.code == code { f.since_unix } else { now };
        (since, f.first_unix)
    });
    record.failing = Some(Failing {
        code: code.into(),
        since_unix: since,
        first_unix: first,
    });
    let cache_grace_over = code != "source-unreachable" && now.saturating_sub(since) >= GRACE_SECS;
    if cache_grace_over || now.saturating_sub(first) >= FAILING_SECS {
        record.broken = Some(code.into());
    }
}

fn source_json(s: &SourceRecord) -> Value {
    let built_in = s.id == BUILT_IN_ID;
    json!({
        "id": s.id, "url": s.url, "name": s.name, "publisher": s.publisher,
        "fingerprint": fingerprint(&s.key), "certified": s.certified,
        // Clients read `accepted: false` as "show the uncertified warning".
        "accepted": built_in || s.accepted, "built_in": built_in, "enabled": s.accepted,
        "broken": s.broken, "failing": s.failing.as_ref().map(|f| &f.code),
        "refreshed_unix": s.refreshed_unix, "count": s.entries.len(),
    })
}

fn text<'a>(request: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    super::extensions::text(request, key)
}

impl Sources {
    /// `data` is the host data folder (`mygs_library::layout::data`).
    pub fn new(
        data: &Path,
        fetch: Arc<dyn Fetch + Send + Sync>,
        image_fetch: Arc<dyn ImageFetch + Send + Sync>,
        keys: Vec<String>,
        built_in: Option<BuiltIn>,
    ) -> Self {
        Self {
            state: data.join(STATE_FILE),
            images: data.join("extension-source-images"),
            fetch,
            image_fetch,
            keys,
            built_in,
            refresh_lock: Mutex::new(()),
            edit_lock: Mutex::new(()),
            refreshing: AtomicBool::new(false),
            save_failed: AtomicU64::new(0),
            told: Mutex::default(),
            old_images: Mutex::default(),
        }
    }

    pub(super) fn load(&self) -> Result<SourcesState> {
        let mut state = match jobs::read_bounded(&self.state, STATE_LIMIT)? {
            Some(value) => serde_json::from_value(value)?,
            None => SourcesState::default(),
        };
        anyhow::ensure!(state.version == 1, "unsupported sources state");
        self.reconcile(&mut state);
        Ok(state)
    }

    /// Makes the state agree with what this build pins, in memory: any later save keeps it.
    fn reconcile(&self, state: &mut SourcesState) {
        let now = now();
        for f in state.sources.iter_mut().filter_map(|s| s.failing.as_mut()) {
            // From a clock that was ahead, or neither limit would be reached.
            f.since_unix = f.since_unix.min(now);
            f.first_unix = f.first_unix.min(now);
        }
        let Some(pin) = &self.built_in else {
            state.sources.retain(|s| s.id != BUILT_IN_ID);
            return;
        };
        // A copy the owner added by hand becomes the built-in source.
        let copies: Vec<String> = state
            .sources
            .iter()
            .filter(|s| s.id != BUILT_IN_ID && s.url == pin.url)
            .map(|s| s.id.clone())
            .collect();
        state.sources.retain(|s| !copies.contains(&s.id));
        let named = state.choices.values_mut();
        for id in named.chain(state.installed_from.values_mut()) {
            if copies.contains(id) {
                *id = BUILT_IN_ID.to_string();
            }
        }
        if !state.sources.iter().any(|s| s.id == BUILT_IN_ID) {
            let record = SourceRecord {
                id: BUILT_IN_ID.into(),
                url: pin.url.clone(),
                key: pin.key.clone(),
                certified: true,
                accepted: true,
                name: "MyGS Add-ons".into(),
                publisher: "MyGS".into(),
                entries: vec![],
                refreshed_unix: 0,
                broken: None,
                serial: 0,
                index_sha256: String::new(),
                failing: None,
            };
            state.sources.insert(0, record);
        }
        for s in state.sources.iter_mut().filter(|s| s.id == BUILT_IN_ID) {
            s.certified = true;
            let new_key = s.key != pin.key;
            if !new_key && s.url == pin.url {
                continue;
            }
            // The serial and entries belong to the key that signed them.
            if new_key {
                s.key.clone_from(&pin.key);
                s.entries.clear();
                s.serial = 0;
                s.index_sha256.clear();
            }
            s.url.clone_from(&pin.url);
            s.broken = None;
            s.failing = None;
            s.refreshed_unix = 0;
        }
    }

    pub(super) fn save(&self, state: &SourcesState) -> Result<()> {
        jobs::persist(&self.state, state)
    }

    fn read(&self) -> Result<SourcesState, Refusal> {
        self.load()
            .map_err(|e| refusal("state", "source-state-invalid", &e))
    }

    fn write(&self, state: &SourcesState) -> Result<(), Refusal> {
        self.save(state).map_err(|e| {
            self.save_failed.store(now(), Ordering::SeqCst);
            refusal("state", "source-state-invalid", &e)
        })
    }

    /// Without saved check times every listing would fetch again, so wait.
    fn save_failed_lately(&self, now: u64) -> bool {
        let at = self.save_failed.load(Ordering::SeqCst);
        at <= now && now.saturating_sub(RETRY_SECS) < at
    }

    /// The control ops; `installed` is this machine's installed extensions.
    pub fn op(&self, kind: &str, request: &Map<String, Value>, installed: &[Installed]) -> Value {
        let result = match kind {
            "extensions.sources.list" => self.list(),
            "extensions.sources.add" => self.add(request),
            "extensions.sources.accept" => self.accept(request),
            "extensions.sources.enable" => self.enable(request),
            "extensions.sources.remove" => self.remove(request, installed),
            "extensions.sources.refresh" => self.refresh(text(request, "source")),
            "extensions.store.list" => self.store_list(installed),
            "extensions.store.choose" => self.choose(request),
            "extensions.store.image" => self.image(request),
            "extensions.store.about" => self.about(request),
            _ => Err("unknown-request"),
        };
        result.unwrap_or_else(refused)
    }

    fn list(&self) -> Result<Value, Refusal> {
        let state = self.read()?;
        let list: Vec<Value> = state.sources.iter().map(source_json).collect();
        Ok(json!({"ok": true, "sources": list}))
    }

    fn fetch_index(&self, url: &str, pinned: Option<&str>) -> Result<(Index, String), Refusal> {
        let fetched = self.fetch.bytes(url, INDEX_LIMIT).and_then(|bytes| {
            let signature = self.fetch.bytes(&format!("{url}.sig"), SIGNATURE_LIMIT)?;
            Ok((bytes, signature))
        });
        let (bytes, signature) = fetched.map_err(|e| refusal(url, "source-unreachable", &e))?;
        let keys: Vec<&str> = self.keys.iter().map(String::as_str).collect();
        let index = sources::verify(url, &bytes, &signature, pinned, &keys)
            .map_err(|e| refusal(url, code(&e), &e))?;
        Ok((index, sha256(&bytes)))
    }

    fn add(&self, request: &Map<String, Value>) -> Result<Value, Refusal> {
        let url = text(request, "url")
            .filter(|u| https_host(u).is_some())
            .ok_or("source-url-invalid")?;
        let id = sha256(url.as_bytes())[..12].to_string();
        let _refreshing = jobs::lock(&self.refresh_lock);
        let exists = |s: &SourceRecord| s.id == id || s.url == url;
        if self.read()?.sources.iter().any(exists) {
            return Err("source-exists");
        }
        let (index, sha) = self.fetch_index(url, None)?;
        let _editing = jobs::lock(&self.edit_lock);
        let mut state = self.read()?;
        if state.sources.iter().any(exists) {
            return Err("source-exists");
        }
        let record = SourceRecord {
            id: id.clone(),
            url: url.to_string(),
            key: index.key,
            certified: index.certified,
            accepted: index.certified,
            name: index.name,
            publisher: index.publisher,
            entries: index.entries,
            refreshed_unix: now(),
            broken: None,
            serial: index.serial,
            index_sha256: sha,
            failing: None,
        };
        let mut reply = json!({"ok": true, "source": source_json(&record)});
        if !record.certified {
            reply["warning"] = json!(WARNING);
        }
        state.sources.push(record);
        self.write(&state)?;
        log(&format!("{url}: added"));
        Ok(reply)
    }

    fn edit(
        &self,
        change: impl FnOnce(&mut SourcesState) -> Result<(), Refusal>,
    ) -> Result<Value, Refusal> {
        let _editing = jobs::lock(&self.edit_lock);
        let mut state = self.read()?;
        change(&mut state)?;
        self.write(&state)?;
        Ok(json!({"ok": true}))
    }

    fn accept(&self, request: &Map<String, Value>) -> Result<Value, Refusal> {
        let id = text(request, "source").ok_or("source-unknown")?;
        self.edit(|state| {
            let record = state.sources.iter_mut().find(|s| s.id == id);
            let record = record.ok_or("source-unknown")?;
            // Already accepted by the build; only `enable` turns it on or off.
            if record.id != BUILT_IN_ID {
                record.accepted = true;
            }
            Ok(())
        })
    }

    /// Turns the built-in source on or off.
    fn enable(&self, request: &Map<String, Value>) -> Result<Value, Refusal> {
        let id = text(request, "source").ok_or("source-unknown")?;
        let Some(enabled) = request.get("enabled").and_then(Value::as_bool) else {
            return Ok(super::extensions::fail("Invalid request."));
        };
        self.edit(|state| {
            let record = state.sources.iter_mut().find(|s| s.id == id);
            let record = record.ok_or("source-unknown")?;
            if record.id != BUILT_IN_ID {
                return Err("source-not-built-in");
            }
            record.accepted = enabled;
            Ok(())
        })
    }

    fn remove(
        &self,
        request: &Map<String, Value>,
        installed: &[Installed],
    ) -> Result<Value, Refusal> {
        let id = text(request, "source").ok_or("source-unknown")?;
        let confirm = request.get("confirm") == Some(&json!(true));
        let _editing = jobs::lock(&self.edit_lock);
        let mut state = self.read()?;
        if !state.sources.iter().any(|s| s.id == id) {
            return Err("source-unknown");
        }
        if id == BUILT_IN_ID {
            return Err("source-built-in");
        }
        let still: Vec<Value> = installed
            .iter()
            .filter(|x| state.installed_from.get(&x.id).is_some_and(|s| s == id))
            .map(|x| json!({"id": x.id, "name": x.name}))
            .collect();
        if !still.is_empty() && !confirm {
            let mut reply = refused("source-has-installed");
            reply["installed"] = json!(still);
            return Ok(reply);
        }
        state.sources.retain(|s| s.id != id);
        state.choices.retain(|_, s| s != id);
        self.write(&state)?;
        Ok(json!({"ok": true}))
    }

    /// Refreshes `only`, else every accepted source, and gives the sources list.
    fn refresh(&self, only: Option<&str>) -> Result<Value, Refusal> {
        let found = self.refresh_where(|s| only.map_or(s.accepted, |o| s.id == o))?;
        if only.is_some() && found == 0 {
            return Err("source-unknown");
        }
        self.list()
    }

    /// The background refresh from `extensions.store.list`: accepted sources that are due.
    fn refresh_stale(&self) {
        let now = now();
        if !self.save_failed_lately(now) {
            let _ = self.refresh_where(|s| s.accepted && due(s, now));
        }
    }

    fn refresh_where(&self, pick: impl Fn(&SourceRecord) -> bool) -> Result<usize, Refusal> {
        let _refreshing = jobs::lock(&self.refresh_lock);
        let targets: Vec<(String, String, String, bool)> = self
            .read()?
            .sources
            .iter()
            .filter(|s| pick(s))
            .map(|s| (s.id.clone(), s.url.clone(), s.key.clone(), sticky(s)))
            .collect();
        for (id, url, key, sticky) in &targets {
            // Trust on first use: only removing and adding the source again clears it.
            if *sticky {
                continue;
            }
            let outcome = self.fetch_index(url, Some(key));
            let _editing = jobs::lock(&self.edit_lock);
            let mut state = self.read()?;
            let Some(record) = state.sources.iter_mut().find(|s| &s.id == id) else {
                continue; // removed meanwhile
            };
            // The time of the last check, good or not, so a failing source is not retried on
            // every store listing.
            record.refreshed_unix = now();
            let failure = match outcome {
                // An empty hash: nothing from this key was seen, so no serial to be older than.
                Ok((index, sha))
                    if !record.index_sha256.is_empty()
                        && (index.serial < record.serial
                            || (index.serial == record.serial && sha != record.index_sha256)) =>
                {
                    log(&format!("{url}: source-rollback"));
                    Some("source-rollback")
                }
                Ok((index, sha)) => {
                    // The build's certifying keys may have changed, not only the index.
                    if record.id != BUILT_IN_ID {
                        record.certified = index.certified;
                        record.accepted |= index.certified;
                    }
                    if sha != record.index_sha256 {
                        record.name = index.name;
                        record.publisher = index.publisher;
                        record.entries = index.entries;
                        record.serial = index.serial;
                        record.index_sha256 = sha;
                    }
                    log(&format!("{url}: refreshed"));
                    None
                }
                Err(code) => Some(code),
            };
            settle(record, failure, record.refreshed_unix);
            self.write(&state)?;
        }
        Ok(targets.len())
    }

    fn items(state: &SourcesState) -> Vec<catalog::Item> {
        let listed = state
            .sources
            .iter()
            .filter(|s| s.accepted && s.broken.is_none())
            .flat_map(|s| {
                s.entries.iter().map(|entry| Listed {
                    source: &s.id,
                    entry,
                })
            });
        catalog::merge(listed, &state.choices)
    }

    fn store_list(&self, installed: &[Installed]) -> Result<Value, Refusal> {
        let state = self.read()?;
        let name = |id: &str| {
            state
                .sources
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.name.clone())
        };
        let items: Vec<Value> = Self::items(&state)
            .iter()
            .map(|i| {
                let installed = installed.iter().any(|x| {
                    x.url
                        .as_deref()
                        .is_some_and(|u| normal_repository(u) == i.repository)
                });
                let sources: Vec<Value> = i
                    .sources
                    .iter()
                    .map(|s| json!({"id": s, "name": name(s)}))
                    .collect();
                let e = &i.entry;
                json!({
                    "repository": i.repository, "id": e.id, "name": e.name,
                    "publisher": e.publisher, "type": e.kind, "description": e.description,
                    "tags": e.tags, "game": e.game, "origin": e.origin,
                    "source": i.chosen, "source_name": name(&i.chosen),
                    "sources": sources, "installed": installed, "updated": e.updated,
                    "icon": e.icon.is_some(), "logo": e.logo.is_some(),
                    "cover": e.shown.cover.is_some(), "hero": e.shown.hero.is_some(),
                    "genre": e.shown.genre, "features": e.shown.features,
                    "stars": e.shown.stars, "size": e.shown.size, "added": e.shown.added,
                    "year": e.shown.year, "developer": e.shown.developer,
                })
            })
            .collect();
        // So a client can ask again while the first check of a source is still running.
        let now = now();
        let refreshing = !self.save_failed_lately(now)
            && state.sources.iter().any(|s| s.accepted && due(s, now));
        Ok(json!({"ok": true, "items": items, "refreshing": refreshing}))
    }

    fn choose(&self, request: &Map<String, Value>) -> Result<Value, Refusal> {
        let repository = text(request, "repository")
            .ok_or("source-unknown")?
            .to_lowercase();
        let source = text(request, "source").ok_or("source-unknown")?;
        self.edit(|state| {
            let record = state.sources.iter().find(|s| s.id == source);
            let record = record.ok_or("source-unknown")?;
            if !record.accepted || record.broken.is_some() {
                return Err("store-source-unavailable");
            }
            let lists = record.entries.iter().any(|e| e.identity() == repository);
            if !lists {
                return Err("source-unknown");
            }
            state.choices.insert(repository, source.to_string());
            Ok(())
        })
    }

    /// The listed item of `repository`: its entry and chosen source.
    fn item(&self, request: &Map<String, Value>) -> Result<catalog::Item, Refusal> {
        let repository = text(request, "repository")
            .ok_or("source-unknown")?
            .to_lowercase();
        Self::items(&self.read()?)
            .into_iter()
            .find(|i| i.repository == repository)
            .ok_or("source-unknown")
    }

    /// The item `extensions.store.inspect` hands to the installer.
    pub(super) fn inspect_target(
        &self,
        request: &Map<String, Value>,
    ) -> Result<catalog::Item, Refusal> {
        self.item(request)
    }

    /// The entry check of an `extensions.install` with `store` (`{source, repository}`), after
    /// `prepare` gave the manifest `id` of `url`. Gives the source id to record.
    pub(super) fn check_install(
        &self,
        store: &Value,
        url: &str,
        id: &str,
    ) -> Result<String, Refusal> {
        let field = |key: &str| store.get(key).and_then(Value::as_str);
        let (Some(source), Some(repository)) = (field("source"), field("repository")) else {
            return Err("store-source-unavailable");
        };
        let repository = repository.to_lowercase();
        let state = self.read()?;
        let entry = state
            .sources
            .iter()
            .find(|s| s.id == source && s.accepted && s.broken.is_none())
            .and_then(|s| s.entries.iter().find(|e| e.identity() == repository))
            .ok_or("store-source-unavailable")?;
        if normal_repository(url) != repository {
            return Err("store-source-unavailable");
        }
        if entry.id != id {
            return Err("store-id-mismatch");
        }
        Ok(source.to_string())
    }

    /// Records the source `id` was installed from; `None` (a pasted URL) forgets it. The
    /// install already succeeded, so a failed write is only logged.
    pub(super) fn record_install(&self, id: &str, source: Option<&str>) {
        let _editing = jobs::lock(&self.edit_lock);
        let result = self.load().and_then(|mut state| {
            let before = state.installed_from.get(id).cloned();
            if before.as_deref() == source {
                return Ok(());
            }
            match source {
                Some(s) => state.installed_from.insert(id.to_string(), s.to_string()),
                None => state.installed_from.remove(id),
            };
            self.save(&state)
        });
        if let Err(e) = result {
            log(&format!("{id}: source not recorded ({e:#})"));
        }
    }

    /// Gives each `extensions.list` item installed from a source its `store_source`. Items
    /// without one have no key, so the list stays equal to the paired devices' route.
    pub(super) fn add_store_sources(&self, list: &mut Value) {
        let state = self.load().unwrap_or_else(|e| {
            log(&format!("state: store sources not shown ({e:#})"));
            SourcesState::default()
        });
        for item in list["extensions"].as_array_mut().into_iter().flatten() {
            let from = item["id"]
                .as_str()
                .and_then(|id| state.installed_from.get(id));
            if let Some(id) = from {
                item["store_source"] = match state.sources.iter().find(|s| &s.id == id) {
                    Some(s) => json!({"id": id, "name": s.name}),
                    None => json!({"id": id, "gone": true}),
                };
            }
        }
    }

    /// What the entry's repository says about itself. What does not answer is left out, so the
    /// page still has the listing's own facts.
    fn about(&self, request: &Map<String, Value>) -> Result<Value, Refusal> {
        let item = self.item(request)?;
        let mut told = self.told.lock().unwrap_or_else(|e| e.into_inner());
        told.retain(|_, (at, _)| at.elapsed().as_secs() < ABOUT_SECS);
        if let Some((_, about)) = told.get(&item.repository) {
            return Ok(about.clone());
        }
        drop(told);
        let repo = mygs_extension::install::parse_repo_url(&item.entry.repository)
            .map_err(|e| refusal(&item.repository, "source-unknown", &e))?;
        let about = mygs_extension::about::read(&Checked(self), GITHUB_API, GITHUB_RAW, &repo);
        let known = about != mygs_extension::about::About::default();
        let mut reply = json!(about);
        reply["ok"] = json!(true);
        if known {
            let mut told = self.told.lock().unwrap_or_else(|e| e.into_inner());
            told.insert(item.repository, (std::time::Instant::now(), reply.clone()));
        }
        Ok(reply)
    }

    fn image(&self, request: &Map<String, Value>) -> Result<Value, Refusal> {
        let entry = self.item(request)?.entry;
        let url = match text(request, "which") {
            Some("icon") => entry.icon,
            Some("logo") => entry.logo,
            Some("cover") => entry.shown.cover,
            Some("hero") => entry.shown.hero,
            _ => None,
        }
        .ok_or("image-unavailable")?;
        let cached = self.images.join(sha256(url.as_bytes()));
        let bytes = match read_cached(&cached) {
            Some((bytes, saved)) => {
                if picture_due(saved) {
                    super::lock(&self.old_images).push(url);
                }
                bytes
            }
            None => self.fetch_image(&url)?,
        };
        let kind = image_type(&bytes).ok_or("image-unavailable")?;
        Ok(json!({"ok": true, "type": kind, "base64": crate::host_library::base64(&bytes)}))
    }

    /// Fetches the old pictures just shown again. The saved one was shown at once and stays
    /// when its address does not answer.
    fn refresh_images(&self) {
        let old = std::mem::take(&mut *super::lock(&self.old_images));
        for url in old {
            let cached = self.images.join(sha256(url.as_bytes()));
            // Shown twice, it was fetched for the first.
            if !read_cached(&cached).is_some_and(|(_, saved)| picture_due(saved)) {
                continue;
            }
            // Due again soon, unless the fetch saves a new file.
            let retry = std::time::SystemTime::now()
                - std::time::Duration::from_secs(PICTURE_SECS - RETRY_SECS);
            if let Err(e) = std::fs::File::open(&cached).and_then(|f| f.set_modified(retry)) {
                log(&format!("image: check time not saved ({e})"));
            }
            let _ = self.fetch_image(&url);
        }
    }

    fn fetch_image(&self, url: &str) -> Result<Vec<u8>, Refusal> {
        let host = https_host(url).map_or_else(|| "invalid".into(), |(h, _)| h);
        let fetched = self.fetch_checked(url, IMAGE_LIMIT).and_then(|bytes| {
            anyhow::ensure!(image_type(&bytes).is_some(), "not a PNG, JPEG or WebP");
            Ok(bytes)
        });
        let bytes = fetched.map_err(|e| {
            log(&format!("image from {host}: image-unavailable ({e:#})"));
            "image-unavailable"
        })?;
        if let Err(e) = jobs::persist_bytes(&self.images.join(sha256(url.as_bytes())), &bytes) {
            log(&format!("image from {host}: not cached ({e:#})"));
        }
        Ok(bytes)
    }

    /// Follows at most 3 redirects itself, checking every hop's addresses before connecting: a
    /// source names these addresses, and none may lead into the owner's own network.
    fn fetch_checked(&self, first: &str, limit: u64) -> Result<Vec<u8>> {
        let mut url = first.to_string();
        for _ in 0..=REDIRECTS {
            let (host, rest) = https_host(&url).context("not a plain https address")?;
            let url_now = format!("https://{host}{rest}");
            let addresses = self.image_fetch.resolve(&host).context("resolve failed")?;
            anyhow::ensure!(
                !addresses.is_empty() && addresses.iter().all(|a| sources::public_address(*a)),
                "{host} has no address or one that is not public"
            );
            let reply = self.image_fetch.get(&url_now, addresses[0], limit)?;
            match reply.status {
                200 => {
                    anyhow::ensure!(reply.bytes.len() as u64 <= limit, "reply too large");
                    return Ok(reply.bytes);
                }
                // shortcut: only absolute https redirects; a relative Location is refused.
                301 | 302 | 303 | 307 | 308 => {
                    url = reply.location.context("redirect without Location")?;
                    anyhow::ensure!(
                        https_host(&url).is_some(),
                        "redirect to a relative or invalid Location"
                    );
                }
                status => anyhow::bail!("status {status}"),
            }
        }
        anyhow::bail!("more than {REDIRECTS} redirects")
    }
}

/// The checked fetch, for what a repository says about itself.
struct Checked<'a>(&'a Sources);

impl Fetch for Checked<'_> {
    fn bytes(&self, url: &str, limit: u64) -> Result<Vec<u8>> {
        self.0.fetch_checked(url, limit)
    }
    fn file(&self, _: &str, _: &Path, _: u64) -> Result<()> {
        anyhow::bail!("nothing is saved from it")
    }
}

/// A recorded repository URL as the lowercase `host/owner/repo` identity it names.
pub(crate) fn normal_repository(url: &str) -> String {
    let url = url.trim_end_matches('/');
    let url = url.strip_suffix(".git").unwrap_or(url);
    sources::repository_identity(url).map_or_else(
        || url.to_lowercase(),
        |(host, owner, repo)| format!("{host}/{owner}/{repo}"),
    )
}

fn picture_due(saved: std::time::SystemTime) -> bool {
    // A time in the future means the clock was set back.
    saved
        .elapsed()
        .map_or(true, |age| age.as_secs() >= PICTURE_SECS)
}

/// A saved picture and when it was saved.
fn read_cached(path: &Path) -> Option<(Vec<u8>, std::time::SystemTime)> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    let saved = file.metadata().ok()?.modified().ok()?;
    let mut bytes = vec![];
    file.take(IMAGE_LIMIT + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= IMAGE_LIMIT && image_type(&bytes).is_some()).then_some((bytes, saved))
}

async fn installed(shared: &Arc<Shared>) -> Vec<Installed> {
    shared.library.ensure_loaded().await;
    let list = shared.library.0.lock().await.extension_list();
    let text = |e: &Value, key: &str| e[key].as_str().map(str::to_owned);
    list["extensions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| Installed {
            id: text(e, "id").unwrap_or_default(),
            name: text(e, "name").unwrap_or_default(),
            url: text(e, "source_url"),
        })
        .collect()
}

pub(super) async fn handle(
    shared: &Arc<Shared>,
    kind: &str,
    request: &Map<String, Value>,
) -> Value {
    let sources = shared.sources.clone();
    if kind == "extensions.store.inspect" {
        let found = {
            let (sources, request) = (sources.clone(), request.clone());
            blocking(move || sources.inspect_target(&request)).await
        };
        let item = match found {
            Ok(item) => item,
            Err(code) => return refused(code),
        };
        let url = item.entry.repository;
        let mut inspect = Map::new();
        inspect.insert("url".into(), json!(url));
        if let Some(tests) = request.get("test_releases") {
            inspect.insert("test_releases".into(), tests.clone());
        }
        let mut reply = super::extensions::inspect(shared, &inspect).await;
        if reply["ok"] == true {
            reply["url"] = json!(url);
            reply["store"] = json!({"source": item.chosen, "repository": item.repository});
        }
        return reply;
    }
    let installed = match kind {
        "extensions.sources.remove" | "extensions.store.list" => installed(shared).await,
        _ => vec![],
    };
    if kind == "extensions.store.list"
        && sources
            .refreshing
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    {
        let background = sources.clone();
        tokio::task::spawn_blocking(move || {
            background.refresh_stale();
            background.refreshing.store(false, Ordering::SeqCst);
        });
    }
    let (kind, request) = (kind.to_owned(), request.clone());
    let background = sources.clone();
    let reply = blocking(move || sources.op(&kind, &request, &installed)).await;
    if !super::lock(&background.old_images).is_empty() {
        tokio::task::spawn_blocking(move || background.refresh_images());
    }
    reply
}

#[cfg(test)]
#[path = "extension_sources_tests.rs"]
mod tests;
