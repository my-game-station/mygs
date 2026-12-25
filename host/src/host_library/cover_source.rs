//! A cover by name from Steam's public store data, for games without a portrait cover of
//! their own.
//!
//! A background worker searches Steam's public store for each such game's name, takes the
//! cover of the result whose normalised name is exactly the game's, and caches it under
//! `~/.config/mygs/art/`. The `cover` route only reads that cache. Only the game's name (its
//! demo or test-server tail removed) and the found Steam app id leave the host.
use super::files::{
    Fetched, STEAM_ART_LIMIT, any_image, fetch_status, logo_image, portrait, read_beneath,
    read_beneath_head, trusted_art_url, write_private,
};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

/// Tails that name an edition of the game, not another game: removed from both names.
const TAILS: [&str; 6] = [
    ": demo",
    " demo",
    ": test server",
    " test server",
    " playtest",
    " beta",
];

/// How long "no cover found" is believed before the search is tried again.
const MISS_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);

/// Spacing of outbound requests: at most 2 per second in total.
const REQUEST_SPACING: Duration = Duration::from_millis(500);

/// `name` without `™ ® ©`, trimmed, and without its edition tail, in its own case.
pub(super) fn without_tail(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| !matches!(c, '™' | '®' | '©'))
        .collect();
    let mut kept = cleaned.trim();
    for tail in TAILS {
        let Some(start) = kept.len().checked_sub(tail.len()) else {
            continue;
        };
        // The tail starts with a space or colon, so it is a whole final word; it is cut
        // only when a name (a letter or digit) remains ("Demo" stays, "Beta Max" and "Demolition" never match).
        if kept.is_char_boundary(start)
            && kept[start..].eq_ignore_ascii_case(tail)
            && kept[..start].chars().any(char::is_alphanumeric)
        {
            kept = kept[..start].trim_end();
            break;
        }
    }
    kept.to_owned()
}

/// The name two games must share to be the same game: lower case, `™ ® ©` and the edition
/// tail removed, punctuation as spaces, spaces collapsed.
pub fn name_key(name: &str) -> String {
    key_words(&without_tail(name))
}

/// `name` lower case, punctuation as spaces, spaces collapsed (no tail removed).
pub(super) fn key_words(name: &str) -> String {
    let spaced: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    spaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether a name key is worth a search: three characters or more.
pub fn searchable(key: &str) -> bool {
    key.chars().count() >= 3
}

/// The Steam app id of the first search item of type `app` whose name has the key
/// `wanted_key`; an item named without an edition tail wins over one with it (a game over
/// its demo).
pub fn pick(results: &Value, wanted_key: &str) -> Option<u32> {
    if wanted_key.is_empty() {
        return None;
    }
    let matches: Vec<(bool, u32)> = results["items"]
        .as_array()?
        .iter()
        .filter(|item| item["type"] == "app")
        .filter_map(|item| {
            let name = item["name"].as_str()?;
            let id = u32::try_from(item["id"].as_u64()?).ok()?;
            (id > 0 && name_key(name) == wanted_key)
                .then(|| (without_tail(name) == name.trim(), id))
        })
        .collect();
    matches
        .iter()
        .find(|(plain, _)| *plain)
        .or(matches.first())
        .map(|(_, id)| *id)
}

/// The apps a Steam store search found, in its order: `(app id, name)` of every item of
/// type `app` (Identify lists them for the owner to choose from).
pub(crate) fn candidates(results: &Value) -> Vec<(u32, String)> {
    results["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["type"] == "app")
        .filter_map(|item| {
            let id = u32::try_from(item["id"].as_u64()?)
                .ok()
                .filter(|id| *id > 0)?;
            Some((id, item["name"].as_str()?.to_owned()))
        })
        .collect()
}

/// What the cache knows of one name key.
#[derive(Debug, PartialEq, Eq)]
pub enum Lookup {
    Hit(Vec<u8>),
    /// Known to have no cover, checked less than 24 hours ago.
    Miss,
    /// Never checked, or the miss is older than 24 hours.
    Unknown,
}

/// The extension of downloaded source images, apart from the covers found by name.
const SOURCE_EXTENSION: &str = "source";

/// The cover-by-name cache: `sha256("cover:" + key)` + `.image` or `.none`; source images
/// as `sha256("source:" + url)` + `.source`.
pub struct CoverCache {
    dir: PathBuf,
}

impl CoverCache {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn file(key: &str, ext: &str) -> String {
        format!(
            "{}.{ext}",
            mygs_library::sha256_hex(&format!("cover:{key}"))
        )
    }

    /// Reads the disk only; never the network.
    pub fn get(&self, key: &str) -> Lookup {
        if key.is_empty() {
            return Lookup::Unknown;
        }
        if let Some(data) = read_beneath(&self.dir, &Self::file(key, "image"), STEAM_ART_LIMIT)
            .filter(|data| any_image(data))
        {
            return Lookup::Hit(data);
        }
        if self.fresh_miss(key) {
            Lookup::Miss
        } else {
            Lookup::Unknown
        }
    }

    /// Whether `get` would answer `Hit` or `Miss`, reading only an image's signature.
    pub fn known(&self, key: &str) -> bool {
        !key.is_empty()
            && (read_beneath_head(&self.dir, &Self::file(key, "image"), STEAM_ART_LIMIT, 16)
                .is_some_and(|data| any_image(&data))
                || self.fresh_miss(key))
    }

    fn fresh_miss(&self, key: &str) -> bool {
        std::fs::symlink_metadata(self.dir.join(Self::file(key, "none")))
            .ok()
            .filter(|meta| meta.is_file())
            .and_then(|meta| meta.modified().ok())
            // A time in the future is not believed.
            .and_then(|checked| SystemTime::now().duration_since(checked).ok())
            .is_some_and(|age| age < MISS_LIFETIME)
    }

    /// The file of a source image (SteamGridDB, IGDB) downloaded from `url`.
    fn source_file(url: &str) -> String {
        format!("{}.{SOURCE_EXTENSION}", Self::art_id(url))
    }

    /// The art store id of the image downloaded from `url`: what the art route serves it
    /// under.
    pub fn art_id(url: &str) -> String {
        mygs_library::sha256_hex(&format!("source:{url}"))
    }

    fn art_file(id: &str) -> Option<String> {
        super::files::hex64(id).then(|| format!("{id}.{SOURCE_EXTENSION}"))
    }

    /// The stored image with the art store id `id`. Disk only.
    pub fn art(&self, id: &str) -> Option<Vec<u8>> {
        read_beneath(&self.dir, &Self::art_file(id)?, STEAM_ART_LIMIT).filter(|d| any_image(d))
    }

    /// Whether `art` would find an image (its signature only).
    pub fn has_art(&self, id: &str) -> bool {
        Self::art_file(id)
            .and_then(|file| read_beneath_head(&self.dir, &file, STEAM_ART_LIMIT, 16))
            .is_some_and(|data| any_image(&data))
    }

    /// Whether the stored image `id` is a logo (a PNG or WebP, its signature only).
    pub fn has_logo(&self, id: &str) -> bool {
        Self::art_file(id)
            .and_then(|file| read_beneath_head(&self.dir, &file, STEAM_ART_LIMIT, 16))
            .is_some_and(|data| logo_image(&data))
    }

    /// Keep `image` downloaded from `url` when it is a PNG, JPEG or WebP (only PNG or WebP
    /// for a `logo`): its art store id.
    pub fn keep_source_as(&self, url: &str, image: &[u8], logo: bool) -> Option<String> {
        if logo && !logo_image(image) {
            return None;
        }
        self.keep_source(url, image)
    }

    /// Keep `image` downloaded from `url` when it is a PNG, JPEG or WebP: its art store id.
    pub fn keep_source(&self, url: &str, image: &[u8]) -> Option<String> {
        if !any_image(image) {
            return None;
        }
        self.store_source(url, image)?;
        Some(Self::art_id(url))
    }

    /// Copy an image file the owner picked into the store: its art store id. The path must
    /// be absolute, without `..`, a regular file of at most 16 MiB that is a PNG, JPEG or
    /// WebP by its first bytes.
    ///
    /// A refusal is `(code, sentence)`: `storage` for a file that is missing, unreadable or
    /// too large, or a store that cannot be written; `unsupported` for a path or a file of
    /// the wrong kind.
    pub fn import(&self, path: &std::path::Path) -> Result<String, (&'static str, &'static str)> {
        self.import_as(path, false)
    }

    /// `import` of a logo: a PNG or WebP only.
    pub fn import_logo(
        &self,
        path: &std::path::Path,
    ) -> Result<String, (&'static str, &'static str)> {
        self.import_as(path, true)
    }

    fn import_as(
        &self,
        path: &std::path::Path,
        logo: bool,
    ) -> Result<String, (&'static str, &'static str)> {
        use mygs_library::inspect::Refusal;
        use sha2::{Digest, Sha256};
        let image =
            mygs_library::inspect::read_file(path, STEAM_ART_LIMIT).map_err(|error| match error
                .downcast_ref::<Refusal>(
            ) {
                Some(Refusal::Path | Refusal::NotAFile) => {
                    ("unsupported", "Choose an image file by its full path.")
                }
                Some(Refusal::TooLarge) => ("storage", "Choose an image of at most 16 MiB."),
                _ => ("storage", "The image file is missing or cannot be read."),
            })?;
        if logo && !logo_image(&image) {
            return Err(("unsupported", "Choose a PNG or WebP image."));
        }
        if !any_image(&image) {
            return Err(("unsupported", "Choose a PNG, JPEG or WebP image."));
        }
        let digest: String = Sha256::digest(&image)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let id = mygs_library::sha256_hex(&format!("owner:{digest}"));
        write_private(&self.dir, &format!("{id}.{SOURCE_EXTENSION}"), &image)
            .ok_or(("storage", "The image could not be saved."))?;
        Ok(id)
    }

    /// Delete the downloaded source images whose URL is not in `keep` and whose art store
    /// id is not in `keep_ids` (the images the owner chose).
    pub fn prune_sources(
        &self,
        keep: &std::collections::BTreeSet<String>,
        keep_ids: &std::collections::BTreeSet<String>,
    ) {
        let kept: std::collections::HashSet<String> = keep
            .iter()
            .map(|url| Self::source_file(url))
            .chain(keep_ids.iter().filter_map(|id| Self::art_file(id)))
            .collect();
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let source = name
                .strip_suffix(&format!(".{SOURCE_EXTENSION}"))
                .is_some_and(|hash| {
                    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                });
            if source && !kept.contains(&name) && entry.file_type().is_ok_and(|kind| kind.is_file())
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    /// A source image downloaded from `url`. Disk only.
    pub fn source(&self, url: &str) -> Option<Vec<u8>> {
        read_beneath(&self.dir, &Self::source_file(url), STEAM_ART_LIMIT).filter(|d| any_image(d))
    }

    /// Whether a source image from `url` is on disk (its signature only).
    pub fn has_source(&self, url: &str) -> bool {
        read_beneath_head(&self.dir, &Self::source_file(url), STEAM_ART_LIMIT, 16)
            .is_some_and(|data| any_image(&data))
    }

    /// Keep a source image downloaded from `url`.
    pub fn store_source(&self, url: &str, image: &[u8]) -> Option<()> {
        write_private(&self.dir, &Self::source_file(url), image)
    }

    /// Keep the cover found for `key`, or (`None`) that there is none, as of now.
    pub fn store(&self, key: &str, image: Option<&[u8]>) {
        if key.is_empty() {
            return;
        }
        let (keep, drop) = match image {
            Some(_) => ("image", "none"),
            None => ("none", "image"),
        };
        // The `.none` marker holds one byte: `read_beneath` refuses empty files elsewhere.
        if write_private(&self.dir, &Self::file(key, keep), image.unwrap_or(b"-")).is_some() {
            let _ = std::fs::remove_file(self.dir.join(Self::file(key, drop)));
        }
    }
}

/// Wait until the next outbound request is allowed (shared by every caller in the process).
pub(super) fn throttle() {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(previous) = *last {
        let wait = REQUEST_SPACING.saturating_sub(previous.elapsed());
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
    }
    *last = Some(Instant::now());
}

/// Percent-encode everything but the URL's unreserved characters.
pub(crate) fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

pub(crate) fn search_url(name: &str) -> String {
    format!(
        "https://store.steampowered.com/api/storesearch/?term={}&l=english&cc=us",
        encode(&without_tail(name))
    )
}

/// A Steam app's logo (its name drawn on a transparent background).
pub(crate) fn logo_url(app: u32) -> String {
    format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{app}/logo.png")
}

/// A Steam app's library hero (banner).
pub(crate) fn hero_url(app: u32) -> String {
    format!("https://shared.steamstatic.com/store_item_assets/steam/apps/{app}/library_hero.jpg")
}

pub(crate) fn cover_urls(app: u32) -> [String; 2] {
    [
        format!(
            "https://shared.steamstatic.com/store_item_assets/steam/apps/{app}/library_600x900.jpg"
        ),
        format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{app}/library_600x900.jpg"),
    ]
}

/// What the cover fetches for a found game come to.
#[derive(Debug, PartialEq, Eq)]
enum Decision {
    /// Keep this portrait cover.
    Keep(Vec<u8>),
    /// Definitely none: every URL answered 404, or the cover is not portrait.
    None,
    /// Not known: a network error, a timeout or another status. Store nothing.
    Leave,
}

/// Decide from the fetches tried, in order (the last is the first image, if any).
fn decide(tried: &[Fetched]) -> Decision {
    let image = tried.iter().find_map(|fetched| match fetched {
        Fetched::Body(data) if any_image(data) => Some(data),
        _ => None,
    });
    match image {
        Some(data) if portrait(data) => Decision::Keep(data.clone()),
        Some(_) => Decision::None,
        None if !tried.is_empty() && tried.iter().all(|f| *f == Fetched::Status(404)) => {
            Decision::None
        }
        None => Decision::Leave,
    }
}

/// How one `fetch_cover` ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// A cover was stored.
    Found,
    /// "None" was stored (for 24 hours).
    None,
    /// No request was made: the name is too short to search.
    Skipped,
    /// A network error or timeout; nothing stored.
    Failed,
    /// Another status or an unreadable reply; nothing stored.
    Leave,
    /// HTTP 429 or 5xx: the service wants fewer requests. Nothing stored.
    Halt,
    /// The pass was asked to stop between two requests.
    Stopped,
}

/// What a game's own remote cover (an owned Steam app's capsule, an Epic image) came to,
/// for the worker's pass.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum OwnCover {
    /// Downloaded.
    Got,
    /// Not there or not usable (404, 410, another answer, a URL off the allow-list, a body
    /// that is not an image or is over the size cap): go on to the name search.
    Definite,
    /// A network error, a timeout or a 403 (a blocked address): counts toward the pass's
    /// back-off, and the game is tried again next pass.
    Transient,
    /// 429 or 5xx: the pass ends.
    Halt,
}

pub(super) fn own_cover(fetched: &Fetched) -> OwnCover {
    match fetched {
        Fetched::Body(_) => OwnCover::Got,
        Fetched::Failed | Fetched::Status(403) => OwnCover::Transient,
        status if halts(status) => OwnCover::Halt,
        Fetched::Status(_) | Fetched::Unusable => OwnCover::Definite,
    }
}

/// A status that asks the pass to end: rate limited or a server error.
pub(super) fn halts(fetched: &Fetched) -> bool {
    matches!(fetched, Fetched::Status(429 | 500..=599))
}

/// Search Steam's public store for `name` and keep the exact match's portrait cover.
/// Blocking; each request is throttled and `stop` is checked before it. A completed
/// search with no exact match (or whose match is `own_app`, the game itself), covers that
/// answer 404 at every URL, a cover that is not portrait, or a name too long to send are
/// stored as none (for 24 hours). A network error, a timeout, another status or an
/// unreadable reply stores nothing, so the name is tried again later.
pub fn fetch_cover(
    cache: &CoverCache,
    name: &str,
    own_app: Option<u32>,
    stop: &AtomicBool,
) -> Outcome {
    let key = name_key(name);
    if !searchable(&key) {
        return Outcome::Skipped;
    }
    let url = search_url(name);
    if !trusted_art_url(&url) {
        cache.store(&key, None);
        return Outcome::None;
    }
    if stop.load(Ordering::Relaxed) {
        return Outcome::Stopped;
    }
    throttle();
    let reply = match fetch_status(&url) {
        Fetched::Body(reply) => reply,
        Fetched::Failed => return Outcome::Failed,
        status if halts(&status) => return Outcome::Halt,
        Fetched::Status(_) | Fetched::Unusable => return Outcome::Leave,
    };
    let Some(results) = serde_json::from_slice::<Value>(&reply)
        .ok()
        .filter(|results| results["items"].is_array())
    else {
        return Outcome::Leave;
    };
    // A Steam game whose record names no capsule must not take its own stand-in.
    let Some(app) = pick(&results, &key).filter(|app| Some(*app) != own_app) else {
        cache.store(&key, None);
        return Outcome::None;
    };
    let mut tried = Vec::new();
    for url in cover_urls(app) {
        if stop.load(Ordering::Relaxed) {
            return Outcome::Stopped;
        }
        throttle();
        let fetched = fetch_status(&url);
        if halts(&fetched) {
            return Outcome::Halt;
        }
        let image = matches!(&fetched, Fetched::Body(data) if any_image(data));
        tried.push(fetched);
        if image {
            break;
        }
    }
    match decide(&tried) {
        Decision::Keep(data) => {
            cache.store(&key, Some(&data));
            Outcome::Found
        }
        Decision::None => {
            cache.store(&key, None);
            Outcome::None
        }
        Decision::Leave if tried.contains(&Fetched::Failed) => Outcome::Failed,
        Decision::Leave => Outcome::Leave,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A real `storesearch` reply for "portal 2" (2026-11-15), trimmed to the fields read
    /// plus one price block, with the plan's soundtrack-as-`sub` and "Portal" items added.
    const PORTAL_2_REPLY: &str = r#"{"total":10,"items":[
        {"type":"sub","name":"Portal 2 Soundtrack","id":7},
        {"type":"app","name":"Portal","id":400},
        {"type":"sub","name":"Portal 2","id":7932},
        {"type":"app","name":"Portal 2","id":620,"price":{"currency":"USD","initial":999,"final":999},"tiny_image":"https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/620/bd23943dcd0280aa2cdc066e2f86d2185cfd4cce/capsule_231x87.jpg?t=1790187113","metascore":"95","platforms":{"windows":true,"mac":false,"linux":true},"streamingvideo":false,"controller_support":"full"},
        {"type":"app","name":"Portal 2 Soundtrack","id":323180},
        {"type":"app","name":"Portal 2: Community Edition","id":440000},
        {"type":"app","name":"Portal 2 - The Final Hours","id":104600},
        {"type":"app","name":"Portal 2: Confinement","id":2716490},
        {"type":"app","name":"Roads Of Rome: Portals 2 Collector’s Edition","id":2194590},
        {"type":"app","name":"Grand Emprise 2: Portals Apart","id":2722610},
        {"type":"app","name":"Evil Genius 2: Portal Pack","id":1531605},
        {"type":"app","name":"Grand Emprise 2: Portals Apart Demo","id":3516070}
    ]}"#;

    #[test]
    fn name_key_table() {
        for (name, key) in [
            ("Half-Life 2: Demo", "half life 2"),
            ("H1Z1: Test Server", "h1z1"),
            ("ASTRO BOT", "astro bot"),
            ("Portal 2", "portal 2"),
            ("Portal", "portal"),
        ] {
            assert_eq!(name_key(name), key, "{name}");
        }
        assert_eq!(name_key("DOOM™  Eternal® Playtest"), "doom eternal");
        assert_eq!(name_key("Demo"), "demo", "a whole name is not a tail");
        assert_eq!(name_key("Beta Max"), "beta max");
        assert_eq!(name_key("Demolition"), "demolition");
        assert_eq!(name_key("Demolition Beta"), "demolition");
        assert_eq!(name_key("The Playtester"), "the playtester");
        assert_eq!(name_key(": Demo"), "demo", "nothing would remain");
        assert!(searchable("ys2") && !searchable("ys") && !searchable(""));
        assert!(searchable("東方紅") && !searchable("東方"));
        assert_eq!(name_key("!!!"), "");
    }

    #[test]
    fn pick_requires_exact_name_and_app_type() {
        let reply: Value = serde_json::from_str(PORTAL_2_REPLY).unwrap();
        assert_eq!(pick(&reply, "portal 2"), Some(620));
        assert_eq!(pick(&reply, "portal"), Some(400));
        assert_eq!(pick(&reply, "portal 3"), None);
        assert_eq!(pick(&reply, "portal 2 soundtrack"), Some(323180));
        assert_eq!(pick(&reply, ""), None);
        // A name that only begins another game's name is not that game.
        assert_eq!(pick(&reply, "portal 2 the final"), None);
        let sequels_only = serde_json::json!({"items": [
            {"type": "app", "name": "Portal 2 Soundtrack", "id": 323180},
            {"type": "app", "name": "Portal 2", "id": 620},
        ]});
        assert_eq!(pick(&sequels_only, "portal"), None);
        assert_eq!(pick(&sequels_only, "portal 2"), Some(620));
        // The game wins over its demo, in either order.
        let demo_first = serde_json::json!({"items": [
            {"type": "app", "name": "Grand Emprise 2: Portals Apart Demo", "id": 3516070},
            {"type": "app", "name": "Grand Emprise 2: Portals Apart", "id": 2722610},
        ]});
        assert_eq!(
            pick(&demo_first, "grand emprise 2 portals apart"),
            Some(2722610)
        );
        // No reply shape, a bad id: nothing.
        assert_eq!(pick(&serde_json::json!({}), "portal 2"), None);
        let bad = serde_json::json!({"items": [{"type": "app", "name": "Portal 2", "id": "620"}]});
        assert_eq!(pick(&bad, "portal 2"), None);
    }

    #[test]
    fn search_sends_only_the_name_without_its_tail() {
        assert_eq!(
            search_url("Half-Life 2: Demo"),
            "https://store.steampowered.com/api/storesearch/?term=Half-Life%202&l=english&cc=us"
        );
        assert_eq!(
            search_url("Tom & Jerry?#x"),
            "https://store.steampowered.com/api/storesearch/?term=Tom%20%26%20Jerry%3F%23x&l=english&cc=us"
        );
        assert!(super::super::files::trusted_art_url(&search_url(
            "Portal 2"
        )));
        for url in cover_urls(620) {
            assert!(super::super::files::trusted_art_url(&url), "{url}");
        }
    }

    fn tall() -> Vec<u8> {
        let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        data.extend(300u32.to_be_bytes());
        data.extend(450u32.to_be_bytes());
        data.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
        data
    }

    #[test]
    fn the_art_store_keeps_images_by_id_and_imports_only_images() {
        let temp = tempfile::tempdir().unwrap();
        let cache = CoverCache::new(temp.path().join("art"));
        let url = "https://images.igdb.com/igdb/image/upload/t_cover_big/x.jpg";
        assert_eq!(cache.keep_source(url, b"not an image"), None);
        let id = cache.keep_source(url, &tall()).unwrap();
        assert_eq!(id, CoverCache::art_id(url));
        assert!(cache.has_art(&id));
        assert_eq!(cache.art(&id), Some(tall()));
        // Only a 64-hex id names a file: no path walks out of the store.
        assert!(!cache.has_art("../x") && cache.art("../../etc/passwd").is_none());
        // The owner's file: copied with the store's modes; a text file or a link is refused.
        let own = temp.path().join("mine.png");
        std::fs::write(&own, tall()).unwrap();
        let own_id = cache.import(&own).unwrap();
        assert_eq!(cache.art(&own_id), Some(tall()));
        let mode = std::fs::metadata(temp.path().join("art").join(format!("{own_id}.source")))
            .unwrap()
            .permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
        let text = temp.path().join("mine.txt");
        std::fs::write(&text, b"hello").unwrap();
        assert!(cache.import(&text).is_err());
        assert!(cache.import(std::path::Path::new("rel.png")).is_err());
        assert!(cache.import(&temp.path().join("missing.png")).is_err());
        // The pass keeps what the owner chose and drops the rest.
        cache.prune_sources(&Default::default(), &[own_id.clone()].into());
        assert!(cache.has_art(&own_id) && !cache.has_art(&id));
    }

    #[test]
    fn only_definite_answers_are_remembered() {
        use Fetched::{Body, Failed, Status};
        let wide = {
            let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
            data.extend(460u32.to_be_bytes());
            data.extend(215u32.to_be_bytes());
            data.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
            data
        };
        assert_eq!(decide(&[Body(tall())]), Decision::Keep(tall()));
        assert_eq!(decide(&[Status(404), Body(tall())]), Decision::Keep(tall()));
        assert_eq!(decide(&[Failed, Body(tall())]), Decision::Keep(tall()));
        assert_eq!(decide(&[Body(wide.clone())]), Decision::None);
        assert_eq!(decide(&[Status(404), Body(wide)]), Decision::None);
        assert_eq!(decide(&[Status(404), Status(404)]), Decision::None);
        assert_eq!(decide(&[Status(404), Failed]), Decision::Leave);
        assert_eq!(decide(&[Failed, Status(404)]), Decision::Leave);
        assert_eq!(decide(&[Status(404), Status(503)]), Decision::Leave);
        assert_eq!(decide(&[Status(301), Status(404)]), Decision::Leave);
        assert_eq!(
            decide(&[Body(b"<html>".to_vec()), Status(404)]),
            Decision::Leave
        );
        assert_eq!(decide(&[]), Decision::Leave);
    }

    #[test]
    fn fetch_cover_without_a_request() {
        use super::super::files::NO_FETCH;
        let temp = tempfile::tempdir().unwrap();
        let cache = CoverCache::new(temp.path().join("art"));
        NO_FETCH.set(true);
        let go = AtomicBool::new(false);
        // Too short to search.
        assert_eq!(fetch_cover(&cache, "Ys", None, &go), Outcome::Skipped);
        assert!(!cache.known("ys"));
        // Too long for the URL cap: remembered as none.
        let long = "Long ".repeat(1000);
        assert_eq!(fetch_cover(&cache, &long, None, &go), Outcome::None);
        assert!(cache.known(&name_key(&long)));
        // Asked to stop before the first request.
        assert_eq!(
            fetch_cover(&cache, "Portal 2", None, &AtomicBool::new(true)),
            Outcome::Stopped
        );
        assert!(!cache.known("portal 2"));
        NO_FETCH.set(false);
        assert!(halts(&Fetched::Status(429)) && halts(&Fetched::Status(503)));
        assert!(!halts(&Fetched::Status(404)) && !halts(&Fetched::Failed));
    }

    #[test]
    fn cache_known_reads_only_what_it_needs() {
        let temp = tempfile::tempdir().unwrap();
        let cache = CoverCache::new(temp.path().join("art"));
        assert!(!cache.known("portal 2"));
        cache.store("portal 2", Some(&tall()));
        cache.store("h1z1", None);
        assert!(cache.known("portal 2") && cache.known("h1z1") && !cache.known(""));
    }

    #[test]
    fn cache_hits_and_misses() {
        let temp = tempfile::tempdir().unwrap();
        let cache = CoverCache::new(temp.path().join("art"));
        assert_eq!(cache.get("portal 2"), Lookup::Unknown);
        cache.store("portal 2", None);
        assert_eq!(cache.get("portal 2"), Lookup::Miss);
        cache.store("portal 2", Some(&tall()));
        assert_eq!(cache.get("portal 2"), Lookup::Hit(tall()));
        assert!(
            !temp
                .path()
                .join("art")
                .join(CoverCache::file("portal 2", "none"))
                .exists()
        );
        assert_eq!(cache.get("portal"), Lookup::Unknown);
    }

    #[test]
    fn cache_miss_expires_after_a_day() {
        let temp = tempfile::tempdir().unwrap();
        let cache = CoverCache::new(temp.path().join("art"));
        cache.store("h1z1", None);
        let marker = temp
            .path()
            .join("art")
            .join(CoverCache::file("h1z1", "none"));
        let file = std::fs::File::options().write(true).open(&marker).unwrap();
        file.set_modified(SystemTime::now() - MISS_LIFETIME + Duration::from_secs(60))
            .unwrap();
        assert_eq!(cache.get("h1z1"), Lookup::Miss);
        file.set_modified(SystemTime::now() - MISS_LIFETIME - Duration::from_secs(1))
            .unwrap();
        assert_eq!(cache.get("h1z1"), Lookup::Unknown);
        // A check dated in the future is not believed either.
        file.set_modified(SystemTime::now() + Duration::from_secs(3600))
            .unwrap();
        assert_eq!(cache.get("h1z1"), Lookup::Unknown);
    }

    #[test]
    fn cache_files_are_private() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("art");
        let cache = CoverCache::new(dir.clone());
        cache.store("portal 2", Some(&tall()));
        cache.store("h1z1", None);
        let mode = |path: &std::path::Path| path.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        for (key, ext) in [("portal 2", "image"), ("h1z1", "none")] {
            let name = CoverCache::file(key, ext);
            assert_eq!(
                name,
                format!(
                    "{}.{ext}",
                    mygs_library::sha256_hex(&format!("cover:{key}"))
                )
            );
            assert_eq!(mode(&dir.join(name)), 0o600, "{key}");
        }
    }

    #[test]
    fn cache_refuses_a_linked_directory_and_bad_images() {
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, temp.path().join("art")).unwrap();
        let cache = CoverCache::new(temp.path().join("art"));
        cache.store("portal 2", Some(&tall()));
        assert_eq!(std::fs::read_dir(&real).unwrap().count(), 0);
        let cache = CoverCache::new(real.clone());
        std::fs::write(
            real.join(CoverCache::file("portal", "image")),
            b"not an image",
        )
        .unwrap();
        assert_eq!(cache.get("portal"), Lookup::Unknown);
    }
}
