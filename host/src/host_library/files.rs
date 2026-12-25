//! Safe file reads and the art cache layouts.
use mygs_extension::protocol::Roots;
use mygs_store_steam::LibraryAssets;
use std::io::Read;
use std::path::{Path, PathBuf};

pub(super) const STEAM_ART_LIMIT: u64 = 16 << 20;
pub(super) const EXTENSION_ART_LIMIT: u64 = 2 << 20;

pub(super) fn hex64(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn image_type(data: &[u8], webp: bool) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if data.starts_with(b"\xff\xd8\xff") && !webp {
        Some("image/jpeg")
    } else if webp && data.len() > 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Width and height from a PNG, JPEG or WebP header, without decoding the image.
pub(crate) fn image_size(data: &[u8]) -> Option<(u32, u32)> {
    let be16 = |at: usize| Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?));
    let le16 = |at: usize| Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?));
    let le24 = |at: usize| {
        let b = data.get(at..at + 3)?;
        Some(u32::from(b[0]) | u32::from(b[1]) << 8 | u32::from(b[2]) << 16)
    };
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        if data.get(12..16)? != b"IHDR" {
            return None;
        }
        let width = u32::from_be_bytes(data.get(16..20)?.try_into().ok()?);
        let height = u32::from_be_bytes(data.get(20..24)?.try_into().ok()?);
        return Some((width, height));
    }
    if data.starts_with(b"\xff\xd8") {
        // Walk the marker segments up to the first frame header (SOF0 to SOF15, which
        // excludes DHT, JPG and DAC).
        let mut at = 2;
        loop {
            if *data.get(at)? != 0xff {
                return None;
            }
            while *data.get(at)? == 0xff {
                at += 1;
            }
            let marker = *data.get(at)?;
            at += 1;
            match marker {
                0x01 | 0xd0..=0xd7 => continue,
                0xd8..=0xda => return None,
                0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => {
                    let height = be16(at + 3)?;
                    let width = be16(at + 5)?;
                    return Some((width.into(), height.into()));
                }
                _ => {
                    let length = usize::from(be16(at)?);
                    if length < 2 {
                        return None;
                    }
                    at += length;
                }
            }
        }
    }
    if data.len() > 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return match data.get(12..16)? {
            b"VP8 " => {
                if data.get(23..26)? != [0x9d, 0x01, 0x2a] {
                    return None;
                }
                Some((u32::from(le16(26)? & 0x3fff), u32::from(le16(28)? & 0x3fff)))
            }
            b"VP8L" => {
                if *data.get(20)? != 0x2f {
                    return None;
                }
                let bits = u32::from_le_bytes(data.get(21..25)?.try_into().ok()?);
                Some((1 + (bits & 0x3fff), 1 + ((bits >> 14) & 0x3fff)))
            }
            b"VP8X" => Some((1 + le24(24)?, 1 + le24(27)?)),
            _ => None,
        };
    }
    None
}

/// A portrait cover: at least 1.2 times as tall as wide (Steam's covers are 2:3), read from
/// the PNG, JPEG or WebP header only. A square icon or a wide banner is not a cover.
pub(super) fn portrait(data: &[u8]) -> bool {
    image_size(data)
        .is_some_and(|(width, height)| width > 0 && u64::from(height) * 5 >= u64::from(width) * 6)
}

/// An IGDB cover the tile can crop: at least 1.05 times as tall as wide (3:4 boxes pass,
/// square and wide ones do not).
pub(super) fn tall(data: &[u8]) -> bool {
    image_size(data).is_some_and(|(width, height)| {
        width > 0 && u64::from(height) * 100 >= u64::from(width) * 105
    })
}

/// The local owner identity, `<profile>/local/identity`: a regular file (no link followed)
/// of at most 36 bytes holding a lowercase UUID. `None` when absent; a bad file is reported
/// and also gives `None`, so no local launch can match it.
pub fn local_owner(profile: &Path) -> Option<String> {
    let Some(bytes) = read_beneath(profile, "local/identity", 36) else {
        if profile.join("local/identity").symlink_metadata().is_ok() {
            mygs_library::log::line(
                "host",
                "myhost: local/identity is not a regular file of at most 36 bytes",
            );
        }
        return None;
    };
    let owner = String::from_utf8(bytes)
        .ok()
        .filter(|id| crate::feature::is_uuid(id));
    if owner.is_none() {
        mygs_library::log::line("host", "myhost: local/identity is not a lowercase UUID");
    }
    owner
}

/// How much of an image the disk-only cover checks read: enough for any header
/// `image_size` reads in practice (a JPEG's frame header can follow large EXIF blocks).
pub(super) const HEAD: u64 = 256 << 10;

/// Read `relative` below `root` without following any link below the (canonical) root.
pub(super) fn read_beneath(root: &Path, relative: &str, limit: u64) -> Option<Vec<u8>> {
    read_beneath_head(root, relative, limit, limit)
}

/// `read_beneath`, but only the first `head` bytes of a file of at most `limit` bytes.
pub(super) fn read_beneath_head(
    root: &Path,
    relative: &str,
    limit: u64,
    head: u64,
) -> Option<Vec<u8>> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    let root = CString::new(root.canonicalize().ok()?.as_os_str().as_bytes()).ok()?;
    // Safety: plain open/openat on NUL-terminated paths; every fd is owned right away.
    let fd = unsafe {
        libc::open(
            root.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return None;
    }
    let mut dir = unsafe { OwnedFd::from_raw_fd(fd) };
    let parts: Vec<&str> = relative.split('/').collect();
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() || *part == "." || *part == ".." {
            return None;
        }
        let name = CString::new(*part).ok()?;
        let last = if i + 1 < parts.len() {
            libc::O_DIRECTORY
        } else {
            0
        };
        let flags = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NONBLOCK | libc::O_NOFOLLOW | last;
        let next = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags) };
        if next < 0 {
            return None;
        }
        dir = unsafe { OwnedFd::from_raw_fd(next) };
    }
    let file = std::fs::File::from(dir);
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > limit {
        return None;
    }
    let head = head.min(limit);
    let mut data = Vec::new();
    file.take(head + 1).read_to_end(&mut data).ok()?;
    if head < limit {
        data.truncate(head as usize);
        return Some(data);
    }
    (data.len() as u64 <= limit).then_some(data)
}

fn steam_app(app: &str) -> bool {
    !app.is_empty() && app.len() <= 10 && app.bytes().all(|b| b.is_ascii_digit())
}

/// The first of `files` (relative to `appcache/librarycache/`) found under any root as a
/// PNG or JPEG.
fn steam_cache_file(roots: &[PathBuf], files: &[String]) -> Option<Vec<u8>> {
    files.iter().find_map(|file| {
        roots.iter().find_map(|root| {
            // ponytail: checks the PNG/JPEG signature only; the daemon also decodes the
            // image and caps its dimensions. Decode here if corrupt cache files show up.
            read_beneath(
                root,
                &format!("appcache/librarycache/{file}"),
                STEAM_ART_LIMIT,
            )
            .filter(|d| image_type(d, false).is_some())
        })
    })
}

/// Steam client cache cover. With the app record's `assets`, only the capsule it names is
/// read: without one, the cache's `library_600x900.jpg` is the client's stand-in (the wide
/// header stretched over a blur), not a cover. Without `assets` (no record was read), the
/// fixed `<app>/library_600x900.jpg` or `<app>_library_600x900.jpg`, as before.
pub(super) fn steam_cover(
    roots: &[PathBuf],
    app: &str,
    assets: Option<&LibraryAssets>,
) -> Option<Vec<u8>> {
    steam_cache_file(roots, &steam_cover_files(app, assets)?)
}

/// Whether `steam_cover` would find a file, reading only each file's signature.
pub(super) fn steam_cover_on_disk(
    roots: &[PathBuf],
    app: &str,
    assets: Option<&LibraryAssets>,
) -> bool {
    steam_cover_files(app, assets).is_some_and(|files| {
        files.iter().any(|file| {
            roots.iter().any(|root| {
                read_beneath_head(
                    root,
                    &format!("appcache/librarycache/{file}"),
                    STEAM_ART_LIMIT,
                    16,
                )
                .is_some_and(|d| image_type(&d, false).is_some())
            })
        })
    })
}

/// The cache files `steam_cover` reads, in order; `None` when there is no cover to read.
fn steam_cover_files(app: &str, assets: Option<&LibraryAssets>) -> Option<Vec<String>> {
    if !steam_app(app) {
        return None;
    }
    Some(match assets {
        None => vec![
            format!("{app}/library_600x900.jpg"),
            format!("{app}_library_600x900.jpg"),
        ],
        Some(assets) => {
            let capsule = assets.capsule.as_deref()?;
            let mut files = vec![format!("{app}/{capsule}")];
            if capsule == "library_600x900.jpg" {
                files.push(format!("{app}_library_600x900.jpg"));
            }
            files
        }
    })
}

/// The hero files of `app` in the client cache, in order: the one its record names, then
/// the fixed names. Never the cover.
fn steam_hero_files(app: &str, assets: Option<&LibraryAssets>) -> Vec<String> {
    if !steam_app(app) {
        return Vec::new();
    }
    let mut files = Vec::new();
    if let Some(hero) = assets.and_then(|assets| assets.hero.as_deref()) {
        files.push(format!("{app}/{hero}"));
    }
    files.extend([
        format!("{app}/library_hero.jpg"),
        format!("{app}_library_hero.jpg"),
    ]);
    files
}

/// The Steam client cache's hero of `app`, without the cover fallback.
pub(super) fn steam_hero(
    roots: &[PathBuf],
    app: &str,
    assets: Option<&LibraryAssets>,
) -> Option<Vec<u8>> {
    steam_cache_file(roots, &steam_hero_files(app, assets))
}

/// Whether `steam_hero` would find a file, reading only each file's signature.
pub(super) fn steam_hero_on_disk(
    roots: &[PathBuf],
    app: &str,
    assets: Option<&LibraryAssets>,
) -> bool {
    steam_hero_files(app, assets).iter().any(|file| {
        roots.iter().any(|root| {
            read_beneath_head(
                root,
                &format!("appcache/librarycache/{file}"),
                STEAM_ART_LIMIT,
                16,
            )
            .is_some_and(|d| image_type(&d, false).is_some())
        })
    })
}

/// The app's remote hero, only when already downloaded. Disk only.
pub(super) fn steam_remote_hero_cached(
    cache_root: &Path,
    app: &str,
    assets: Option<&LibraryAssets>,
    head: u64,
) -> Option<Vec<u8>> {
    let (_, key) = steam_remote_target(app, assets, true)?;
    epic_cached(cache_root, &key, head)
}

/// The wide store header of `app`: its client cache files (the one the record names, then
/// `header.jpg`), its CDN URL (the named path on the store asset host, else the fixed
/// `header.jpg` on the older host) and the download-cache key. Never the client's
/// `library_600x900.jpg` stand-in.
pub(super) fn steam_header_target(
    app: &str,
    assets: Option<&LibraryAssets>,
) -> Option<(Vec<String>, String, String)> {
    if !steam_app(app) {
        return None;
    }
    let named = assets.and_then(|assets| assets.header.as_deref());
    let mut files: Vec<String> = named
        .map(|path| format!("{app}/{path}"))
        .into_iter()
        .collect();
    files.push(format!("{app}/header.jpg"));
    files.dedup();
    let url = match named {
        Some(path) => {
            format!("https://shared.steamstatic.com/store_item_assets/steam/apps/{app}/{path}")
        }
        None => format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{app}/header.jpg"),
    };
    let file = url.rsplit_once(&format!("/apps/{app}/"))?.1;
    let key = format!("steam-{app}-{file}");
    Some((files, url, key))
}

/// The hero of `app` that its record names: its client cache file, CDN URL and
/// download-cache key. `None` when the record names no hero.
pub(super) fn steam_named_hero_target(
    app: &str,
    assets: &LibraryAssets,
) -> Option<(Vec<String>, String, String)> {
    let hero = assets.hero.as_deref()?;
    let (url, key) = steam_remote_target(app, Some(assets), true)?;
    Some((vec![format!("{app}/{hero}")], url, key))
}

/// The first of `files` in the client cache, else the downloaded copy under `key`. Disk
/// only; `head` limits how much of a downloaded copy is read.
pub(super) fn steam_file_on_disk(
    roots: &[PathBuf],
    files: &[String],
    cache: &Path,
    key: &str,
) -> Option<Vec<u8>> {
    steam_cache_file(roots, files).or_else(|| epic_cached(cache, key, STEAM_ART_LIMIT))
}

/// Whether `steam_file_on_disk` would find an image, reading only signatures.
pub(super) fn has_steam_file_on_disk(
    roots: &[PathBuf],
    files: &[String],
    cache: &Path,
    key: &str,
) -> bool {
    files.iter().any(|file| {
        roots.iter().any(|root| {
            read_beneath_head(
                root,
                &format!("appcache/librarycache/{file}"),
                STEAM_ART_LIMIT,
                16,
            )
            .is_some_and(|d| image_type(&d, false).is_some())
        })
    }) || epic_cached(cache, key, 16).is_some()
}

/// Steam client cache background: the hero the app record names, then `library_hero.jpg`,
/// then the cover (`steam_cover`, so never the stand-in when the record names no capsule).
pub(super) fn steam_background(
    roots: &[PathBuf],
    app: &str,
    assets: Option<&LibraryAssets>,
) -> Option<Vec<u8>> {
    if !steam_app(app) {
        return None;
    }
    let mut files = Vec::new();
    if let Some(hero) = assets.and_then(|assets| assets.hero.as_deref()) {
        files.push(format!("{app}/{hero}"));
    }
    files.extend([
        format!("{app}/library_hero.jpg"),
        format!("{app}_library_hero.jpg"),
    ]);
    steam_cache_file(roots, &files).or_else(|| steam_cover(roots, app, assets))
}

/// Where Steam's public CDN keeps the cover (or, with `background`, the hero) of `app`.
/// The path the app record names, on the store asset host; without a record, the fixed
/// file name on the older host. `None` when the record names no such file.
fn steam_remote_url(app: &str, assets: Option<&LibraryAssets>, background: bool) -> Option<String> {
    if !steam_app(app) {
        return None;
    }
    let fixed = if background {
        "library_hero.jpg"
    } else {
        "library_600x900.jpg"
    };
    let Some(assets) = assets else {
        return Some(format!(
            "https://cdn.cloudflare.steamstatic.com/steam/apps/{app}/{fixed}"
        ));
    };
    let named = if background {
        assets.hero.as_deref()
    } else {
        assets.capsule.as_deref()
    };
    match named {
        Some(path) => Some(format!(
            "https://shared.steamstatic.com/store_item_assets/steam/apps/{app}/{path}"
        )),
        // ponytail: a missing hero keeps today's guess on the older host (a 404 costs one
        // request); a missing capsule never does, since that is the stand-in case.
        None if background => Some(format!(
            "https://cdn.cloudflare.steamstatic.com/steam/apps/{app}/{fixed}"
        )),
        None => None,
    }
}

/// Public Steam cover fallback, with no browser/session credentials, cached under
/// `cache_root/art`.
pub(super) fn steam_remote_cover(
    cache_root: &Path,
    app: &str,
    assets: Option<&LibraryAssets>,
) -> Option<Vec<u8>> {
    steam_remote(cache_root, app, assets, false)
}

/// Public Steam background fallback, like `steam_remote_cover`.
pub(super) fn steam_remote_background(
    cache_root: &Path,
    app: &str,
    assets: Option<&LibraryAssets>,
) -> Option<Vec<u8>> {
    steam_remote(cache_root, app, assets, true)
}

fn steam_remote(
    cache_root: &Path,
    app: &str,
    assets: Option<&LibraryAssets>,
    background: bool,
) -> Option<Vec<u8>> {
    let (url, key) = steam_remote_target(app, assets, background)?;
    epic_art(cache_root, &key, Some(&url), false)
}

/// The CDN URL of the app's remote cover or hero and its download-cache key. The key
/// carries the file's path, so a changed cover is fetched again; the fixed names keep the
/// keys earlier versions used.
fn steam_remote_target(
    app: &str,
    assets: Option<&LibraryAssets>,
    background: bool,
) -> Option<(String, String)> {
    let url = steam_remote_url(app, assets, background)?;
    let file = url.rsplit_once(&format!("/apps/{app}/"))?.1;
    let key = format!("steam-{app}-{file}");
    Some((url, key))
}

/// The app's remote cover, only when already downloaded. Disk only.
pub(super) fn steam_remote_cover_cached(
    cache_root: &Path,
    app: &str,
    assets: Option<&LibraryAssets>,
    head: u64,
) -> Option<Vec<u8>> {
    let (_, key) = steam_remote_target(app, assets, false)?;
    epic_cached(cache_root, &key, head)
}

/// Whether the app has a remote cover URL at all (no record, or a named capsule).
pub(super) fn steam_remote_cover_fetch_planned(app: &str, assets: Option<&LibraryAssets>) -> bool {
    steam_remote_url(app, assets, false).is_some()
}

/// Download the app's remote cover into the download cache; `None` when it has none to
/// download. For the background worker only.
pub(super) fn steam_remote_cover_fetch(
    cache_root: &Path,
    app: &str,
    assets: Option<&LibraryAssets>,
) -> Option<Fetched> {
    let (url, key) = steam_remote_target(app, assets, false)?;
    Some(epic_fetch(cache_root, &key, &url, false))
}

/// Epic artwork is fetched by the host from trusted HTTPS CDN hosts, then served
/// through the existing bounded image route. Browser credentials are never used.
pub(super) fn epic_art(root: &Path, app: &str, url: Option<&str>, public: bool) -> Option<Vec<u8>> {
    if let Some(data) = epic_cached(root, app, STEAM_ART_LIMIT) {
        return Some(data);
    }
    match epic_fetch(root, app, url?, public) {
        Fetched::Body(bytes) => Some(bytes),
        Fetched::Status(_) | Fetched::Failed | Fetched::Unusable => None,
    }
}

fn epic_cache_name(app: &str) -> String {
    format!(
        "{}.image",
        mygs_library::sha256_hex(&format!("epicgames:{app}"))
    )
}

/// The downloaded image of `app` (its first `head` bytes), if any. Disk only.
pub(super) fn epic_cached(root: &Path, app: &str, head: u64) -> Option<Vec<u8>> {
    let relative = format!("art/{}", epic_cache_name(app));
    read_beneath_head(root, &relative, STEAM_ART_LIMIT, head).filter(|data| any_image(data))
}

/// Download `url` as the image of `app` and keep it in the cache under `root/art`. A 2xx
/// reply that is not an image is `Unusable`; a cache write that fails is `Failed` (tried
/// again). `public`: a store's artwork, from any public host (`public_art_url`).
pub(super) fn epic_fetch(root: &Path, app: &str, url: &str, public: bool) -> Fetched {
    let fetched = if public {
        fetch_art(url, public_art_url)
    } else {
        fetch_status(url)
    };
    match fetched {
        Fetched::Body(bytes) if any_image(&bytes) => {
            if write_private(&root.join("art"), &epic_cache_name(app), &bytes).is_none() {
                return Fetched::Failed;
            }
            Fetched::Body(bytes)
        }
        Fetched::Body(_) => Fetched::Unusable,
        other => other,
    }
}

/// A PNG, JPEG or WebP image.
/// A logo: a PNG or WebP image (a JPEG has no transparency).
pub(crate) fn logo_image(data: &[u8]) -> bool {
    image_type(data, true).is_some()
}

pub(super) fn any_image(data: &[u8]) -> bool {
    image_type(data, true).is_some() || image_type(data, false).is_some()
}

#[cfg(test)]
thread_local! {
    /// Set by tests of disk-only paths: any fetch on this thread panics.
    pub(super) static NO_FETCH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// What one fetch came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Fetched {
    /// A 2xx reply's body.
    Body(Vec<u8>),
    /// The server answered with this other HTTP status (a redirect, 404, 5xx).
    Status(u16),
    /// No answer: a network error or a timeout (worth trying again).
    Failed,
    /// Never usable: the URL is not on the allow-list, the request cannot be written
    /// safely, the reply is over the size cap, or (from `epic_fetch`) the body is not an
    /// image.
    Unusable,
}

/// One HTTPS request for `fetch`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Request<'a> {
    /// "GET" or "POST".
    pub method: &'a str,
    pub url: &'a str,
    /// The only hosts this request may go to (exact names): a source's key reaches that
    /// source alone, whatever the URL says.
    pub allowed: &'a [&'a str],
    pub headers: &'a [(&'a str, &'a str)],
    /// Only with POST.
    pub body: Option<&'a str>,
    /// The largest reply accepted, in bytes.
    pub limit: u64,
}

/// An HTTPS GET of `url`, which must be on the art allow-list, with at most
/// `STEAM_ART_LIMIT` bytes in the reply.
pub(super) fn fetch_status(url: &str) -> Fetched {
    fetch_art(url, trusted_art_url)
}

/// An HTTPS GET of a picture on any public host (`public_art_url`).
pub(super) fn fetch_public_art(url: &str) -> Fetched {
    fetch_art(url, public_art_url)
}

/// An HTTPS GET of `url` when `trusted` takes it, with at most `STEAM_ART_LIMIT` bytes.
fn fetch_art(url: &str, trusted: fn(&str) -> bool) -> Fetched {
    let Some(domain) = https_domain(url).filter(|_| trusted(url)) else {
        return Fetched::Unusable;
    };
    fetch(&Request {
        method: "GET",
        url,
        allowed: &[domain],
        headers: &[],
        body: None,
        limit: STEAM_ART_LIMIT,
    })
}

/// Redirects followed between Wikimedia's file hosts, at most.
const REDIRECTS: usize = 3;
/// Commons answers a file by redirects to its media hosts: only these are followed.
const MEDIA_HOSTS: [&str; 3] = [
    "commons.wikimedia.org",
    "upload.wikimedia.org",
    "thumb.wikimedia.org",
];
/// The Wikidata query service: a slow query may take up to its own 60 s limit.
pub(crate) const WIKIDATA_QUERY_HOST: &str = "query.wikidata.org";
/// Wikipedia's API: a game's story in the Store.
pub(crate) const WIKIPEDIA_HOST: &str = "en.wikipedia.org";
/// What Wikimedia's hosts are told about the client (their policy asks for one).
const WIKIMEDIA_AGENT: &str = concat!(
    "MyGS-game-launcher/",
    env!("CARGO_PKG_VERSION"),
    " (logo lookup)"
);

/// One HTTPS request to a host on the art or API allow-list (or a bare GET of a public
/// store art URL) and in `request.allowed`: curl with `-q` (no
/// `~/.curlrc`), no cookies, 3 s to connect, 8 s in all (60 s for the Wikidata query
/// service), at most `request.limit` bytes. Redirects are followed only from one Wikimedia
/// file host to another (`MEDIA_HOSTS`), at most `REDIRECTS`, each checked here.
/// Everything about the request (URL, headers, body) goes to curl on stdin
/// (`--config -`), so keys never show in the process list. The HTTP status comes back on
/// curl's stderr.
pub(crate) fn fetch(request: &Request) -> Fetched {
    let (mut fetched, mut location) = fetch_once(request);
    let mut url = request.url.to_owned();
    for _ in 0..REDIRECTS {
        let Some(next) = location
            .take()
            .filter(|next| matches!(fetched, Fetched::Status(300..=399)) && follows(&url, next))
        else {
            break;
        };
        let domain = https_domain(&next).unwrap_or_default();
        (fetched, location) = fetch_once(&Request {
            url: &next,
            allowed: &[domain],
            ..*request
        });
        url = next;
    }
    fetched
}

/// Whether a redirect from `from` to `to` is followed: both on Wikimedia's file hosts.
fn follows(from: &str, to: &str) -> bool {
    [from, to]
        .iter()
        .all(|url| https_domain(url).is_some_and(|domain| MEDIA_HOSTS.contains(&domain)))
}

fn is_wikimedia(url: &str) -> bool {
    https_domain(url).is_some_and(|domain| {
        [WIKIDATA_QUERY_HOST, WIKIPEDIA_HOST].contains(&domain) || MEDIA_HOSTS.contains(&domain)
    })
}

/// The longest a request to `url` may take, in seconds.
fn max_time(url: &str) -> u64 {
    if https_domain(url) == Some(WIKIDATA_QUERY_HOST) {
        60
    } else {
        8
    }
}

/// One request, no redirect followed: what it came to and the redirect's target, if any.
fn fetch_once(request: &Request) -> (Fetched, Option<String>) {
    use std::io::Write;
    use std::process::Stdio;
    // A store's artwork may come from any public host, but only as a bare GET: no
    // header or body (a key) ever goes to a host outside the fixed allow-lists.
    let bare_public = request.method == "GET"
        && request.headers.is_empty()
        && request.body.is_none()
        && public_art_url(request.url);
    if (!trusted_art_url(request.url) && !trusted_api_url(request.url) && !bare_public)
        || !https_domain(request.url).is_some_and(|domain| request.allowed.contains(&domain))
    {
        return (Fetched::Unusable, None);
    }
    let Some(mut config) = curl_config(request) else {
        return (Fetched::Unusable, None);
    };
    #[cfg(test)]
    assert!(
        !NO_FETCH.get(),
        "a network fetch on a path that must read the disk only: {}",
        request.url
    );
    // Any public host's name may still resolve to this machine or the LAN: curl connects
    // only to a public address resolved here.
    if !trusted_art_url(request.url)
        && !trusted_api_url(request.url)
        && let Some(domain) = https_domain(request.url)
    {
        match pin_public(domain) {
            Ok(line) => config.push_str(&line),
            Err(fetched) => return (fetched, None),
        }
    }
    let Ok(mut child) = curl_command(request.limit, max_time(request.url))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return (Fetched::Failed, None);
    };
    // curl reads the whole configuration before it connects; closing stdin ends it.
    let written = child
        .stdin
        .take()
        .map(|mut stdin| stdin.write_all(config.as_bytes()));
    if !matches!(written, Some(Ok(()))) {
        let _ = child.kill();
        let _ = child.wait();
        return (Fetched::Failed, None);
    }
    let limit = request.limit;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .map(|out| out.take(limit + 1).read_to_end(&mut bytes));
    if bytes.len() as u64 > limit {
        let _ = child.kill();
        let _ = child.wait();
        return (Fetched::Unusable, None);
    }
    if !matches!(read, Some(Ok(_))) {
        let _ = child.kill();
        let _ = child.wait();
        return (Fetched::Failed, None);
    }
    let mut status = String::new();
    if let Some(err) = child.stderr.take() {
        let _ = err.take(4096).read_to_string(&mut status);
    }
    let exit = child.wait().ok().and_then(|exit| exit.code());
    // curl exits 63 when the reply is over `--max-filesize`.
    if exit == Some(63) {
        return (Fetched::Unusable, None);
    }
    // The status, then the redirect's target (empty when there is none).
    let (code, location) = status.split_once(' ').unwrap_or((&status, ""));
    let location = Some(location.trim().to_owned()).filter(|l| !l.is_empty());
    (fetched(exit == Some(0), code, bytes), location)
}

/// `curl -q --config -` and then the safety options again (later options win, so nothing
/// in the configuration can loosen them). Nothing secret or request-specific beyond the size
/// cap is on the command line. `-q` (ignore `~/.curlrc`) must come first.
fn curl_command(limit: u64, max_time: u64) -> std::process::Command {
    let mut command = std::process::Command::new("curl");
    command.args(["-q", "--config", "-"]);
    command.args(SAFETY_ARGS);
    command.args(["--max-time", &max_time.to_string()]);
    command.args(["--max-filesize", &limit.to_string()]);
    command
}

/// The options repeated on the command line after the configuration.
const SAFETY_ARGS: [&str; 6] = [
    "--proto",
    "=https",
    "--max-redirs",
    "0",
    "--connect-timeout",
    "3",
];

/// curl's configuration for `request`, one option per line, or `None` when it cannot be
/// written safely (an unknown method, a body without POST, a header name that is not a
/// plain token, an empty header value or one with a quote, backslash or control character
/// (curl drops a header whose value is empty), or a body
/// with a control character other than tab, CR or LF). No `location`, so redirects are
/// not followed; `silent` keeps stderr for the status alone.
fn curl_config(request: &Request) -> Option<String> {
    if !matches!(request.method, "GET" | "POST")
        || (request.body.is_some() && request.method != "POST")
    {
        return None;
    }
    // Epic metadata can contain literal spaces in otherwise valid CDN paths.
    let url = request.url.replace(' ', "%20");
    let mut config = format!(
        "silent\ngloboff\nproto = \"=https\"\nconnect-timeout = 3\nmax-time = {}\n\
         max-filesize = {}\nwrite-out = \"%{{stderr}}%{{http_code}} %{{redirect_url}}\"\n\
         url = {}\nrequest = \"{}\"\n",
        max_time(request.url),
        request.limit,
        config_quoted(&url)?,
        request.method,
    );
    if is_wikimedia(request.url) {
        config.push_str(&format!("user-agent = \"{WIKIMEDIA_AGENT}\"\n"));
    }
    for (name, value) in request.headers {
        let token = |byte: u8| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte);
        if name.is_empty()
            || !name.bytes().all(token)
            || value.trim().is_empty()
            || value
                .chars()
                .any(|c| c.is_control() || matches!(c, '"' | '\\'))
        {
            return None;
        }
        config.push_str(&format!("header = \"{name}: {value}\"\n"));
    }
    if let Some(body) = request.body {
        config.push_str(&format!("data-raw = {}\n", config_quoted(body)?));
    }
    Some(config)
}

/// `text` in double quotes with curl's config escapes (`\\`, `\"`, `\t`, `\n`, `\r`), or
/// `None` for any other control character.
fn config_quoted(text: &str) -> Option<String> {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for c in text.chars() {
        match c {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '\t' => quoted.push_str("\\t"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            c if c.is_control() => return None,
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    Some(quoted)
}

/// The outcome of a curl run that exited (`finished` = exit 0) and wrote `status`.
fn fetched(finished: bool, status: &str, bytes: Vec<u8>) -> Fetched {
    match status.trim().parse::<u16>() {
        Ok(code) if finished && (200..300).contains(&code) => Fetched::Body(bytes),
        Ok(code) if finished && (100..600).contains(&code) => Fetched::Status(code),
        _ => Fetched::Failed,
    }
}

/// Write `bytes` as `dir/name` atomically: `dir` (a real directory, never a link) mode
/// 0700, the file 0600.
pub(super) fn write_private(dir: &Path, name: &str, bytes: &[u8]) -> Option<()> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).ok()?;
    let metadata = std::fs::symlink_metadata(dir).ok()?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return None;
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).ok()?;
    let mut cached = tempfile::NamedTempFile::new_in(dir).ok()?;
    cached
        .as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o600))
        .ok()?;
    cached.write_all(bytes).ok()?;
    cached.persist(dir.join(name)).ok()?;
    Some(())
}

/// The host of an `https://` URL on port 443, or `None` when the URL is not a plain one
/// (too long, a control character or backslash, user info, another port, no path).
fn https_domain(url: &str) -> Option<&str> {
    if url.len() > 4096 || url.chars().any(char::is_control) || url.contains('\\') {
        return None;
    }
    let (authority, _) = url.strip_prefix("https://")?.split_once('/')?;
    let domain = authority.strip_suffix(":443").unwrap_or(authority);
    (!domain.is_empty()
        && domain
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-')))
    .then_some(domain)
}

/// An API endpoint of a game information source (exact hosts).
pub(crate) fn trusted_api_url(url: &str) -> bool {
    https_domain(url).is_some_and(|domain| {
        matches!(
            domain,
            "id.twitch.tv"
                | "api.igdb.com"
                | "www.steamgriddb.com"
                | "www.pcgamingwiki.com"
                | WIKIDATA_QUERY_HOST
                | WIKIPEDIA_HOST
        )
    })
}

pub(crate) fn trusted_art_url(url: &str) -> bool {
    let Some(domain) = https_domain(url) else {
        return false;
    };
    domain == "epicgames.com"
        || domain.ends_with(".epicgames.com")
        || domain == "unrealengine.com"
        || domain.ends_with(".unrealengine.com")
        || domain == "cdn.cloudflare.steamstatic.com"
        || domain == "shared.steamstatic.com"
        || domain == "store.steampowered.com"
        || domain == "images.igdb.com"
        || domain == "cdn.steamgriddb.com"
        || domain == "cdn2.steamgriddb.com"
        || MEDIA_HOSTS.contains(&domain)
}

/// A store's artwork URL: HTTPS on any public host name, since each store (an extension
/// too) names its own image hosts. Never an IP address, a single-label or a local name.
pub(crate) fn public_art_url(url: &str) -> bool {
    let Some(domain) = https_domain(url) else {
        return false;
    };
    let domain = domain.to_ascii_lowercase();
    let top = domain.rsplit('.').next().unwrap_or_default();
    domain.contains('.')
        && top.bytes().all(|byte| byte.is_ascii_alphabetic())
        && !top.is_empty()
        && ![
            "localhost",
            "local",
            "internal",
            "lan",
            "home",
            "arpa",
            "test",
        ]
        .contains(&top)
}

/// curl's `resolve` line pinning `domain` (port 443) to a public address it resolves to, so
/// curl never resolves it again to another. `Failed`: the name did not resolve (tried
/// again later); `Unusable`: it resolves to no public address.
fn pin_public(domain: &str) -> Result<String, Fetched> {
    use std::net::{IpAddr, ToSocketAddrs};
    let addresses = (domain, 443)
        .to_socket_addrs()
        .map_err(|_| Fetched::Failed)?;
    let ip = addresses
        .map(|address| address.ip())
        .find(|ip| public_ip(*ip))
        .ok_or(Fetched::Unusable)?;
    Ok(match ip {
        IpAddr::V4(ip) => format!("resolve = \"{domain}:443:{ip}\"\n"),
        IpAddr::V6(ip) => format!("resolve = \"{domain}:443:[{ip}]\"\n"),
    })
}

/// Not loopback, private, link-local, shared (CGNAT), unique-local, multicast or reserved.
fn public_ip(ip: std::net::IpAddr) -> bool {
    use std::net::{IpAddr, Ipv4Addr};
    let v4 = |ip: Ipv4Addr| {
        let [a, b, c, _] = ip.octets();
        !(ip.is_private()
            || ip.is_loopback()
            || ip.is_link_local()
            || ip.is_unspecified()
            || ip.is_broadcast()
            || ip.is_documentation()
            || ip.is_multicast()
            || a == 0
            || a >= 240
            || (a == 100 && (64..128).contains(&b))
            || (a == 192 && b == 0 && c == 0)
            || (a == 198 && (18..20).contains(&b)))
    };
    match ip {
        IpAddr::V4(ip) => v4(ip),
        IpAddr::V6(ip) => {
            let s = ip.segments();
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return v4(mapped);
            }
            // NAT64 (64:ff9b::/96) carries an IPv4 address.
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                let [_, _, _, _, _, _, hi, lo] = s;
                return v4(Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo)));
            }
            !(ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
                || (s[0] == 0x2001 && s[1] == 0x0db8)
                || s[..6] == [0; 6])
        }
    }
}

/// Download a source image (a SteamGridDB grid or hero, an IGDB image) through `fetch`:
/// the URL must be on the art allow-list, and the request carries nothing but it (no
/// header, no key) and may go to that URL's host alone.
pub(crate) fn fetch_source_image(url: &str, fetch: &dyn Fn(&Request) -> Fetched) -> Fetched {
    let Some(domain) = https_domain(url).filter(|_| trusted_art_url(url)) else {
        return Fetched::Unusable;
    };
    fetch(&Request {
        method: "GET",
        url,
        allowed: &[domain],
        headers: &[],
        body: None,
        limit: STEAM_ART_LIMIT,
    })
}

/// An extension's art file, re-checked against its roots at request time.
pub(super) fn extension_art(candidates: &[PathBuf], roots: &Roots) -> Option<Vec<u8>> {
    extension_art_head(candidates, roots, EXTENSION_ART_LIMIT)
}

/// `extension_art`, reading only the first `head` bytes of the file.
pub(super) fn extension_art_head(
    candidates: &[PathBuf],
    roots: &Roots,
    head: u64,
) -> Option<Vec<u8>> {
    candidates.iter().find_map(|p| {
        let real = roots.inside(p, true).ok()?;
        let rel = real.strip_prefix("/").ok()?.to_str()?.to_string();
        read_beneath_head(Path::new("/"), &rel, EXTENSION_ART_LIMIT, head)
            .filter(|d| image_type(d, true).is_some())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn epic_art_urls_are_https_cdn_only_without_redirect_authority_tricks() {
        for good in [
            "https://cdn1.epicgames.com/image.jpg",
            "https://cdn2.unrealengine.com:443/path/image.png?a=b",
        ] {
            assert!(trusted_art_url(good), "{good}");
        }
        for bad in [
            "http://cdn1.epicgames.com/image.jpg",
            "https://cdn1.epicgames.com:444/image.jpg",
            "https://cdn1.epicgames.com.evil.test/image.jpg",
            "https://epicgames.com@127.0.0.1/image.jpg",
            "https://127.0.0.1/image.jpg",
            "https://cdn1.epicgames.com\\@127.0.0.1/image.jpg",
            "https://cdn1.epicgames.com/image.jpg\n--insecure",
            "file:///tmp/image.jpg",
        ] {
            assert!(!trusted_art_url(bad), "{bad}");
        }
    }

    #[test]
    fn store_art_urls_are_https_on_public_host_names_only() {
        for good in [
            "https://images.gog-statics.com/box.jpg",
            "https://m.media-amazon.com/images/I/x.jpg",
            "https://cdn1.epicgames.com:443/image.png",
        ] {
            assert!(public_art_url(good), "{good}");
        }
        for bad in [
            "http://images.gog-statics.com/box.jpg",
            "https://images.gog-statics.com:8443/box.jpg",
            "https://127.0.0.1/image.jpg",
            "https://10.0.0.1/image.jpg",
            "https://localhost/image.jpg",
            "https://nas/image.jpg",
            "https://printer.local/image.jpg",
            "https://router.lan/image.jpg",
            "https://gog.com@127.0.0.1/image.jpg",
            "https://images.gog-statics.com\\@127.0.0.1/image.jpg",
            "file:///tmp/image.jpg",
        ] {
            assert!(!public_art_url(bad), "{bad}");
        }
    }

    const JPEG: &[u8] = b"\xff\xd8\xff\xe0 fixture";

    fn steam_root(files: &[&str]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for file in files {
            let path = root.path().join("appcache/librarycache").join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, JPEG).unwrap();
        }
        root
    }

    fn capsule(path: Option<&str>) -> LibraryAssets {
        LibraryAssets {
            capsule: path.map(str::to_owned),
            ..LibraryAssets::default()
        }
    }

    #[test]
    fn steam_cover_uses_named_capsule_path() {
        let root = steam_root(&["7/abc/library_capsule.jpg"]);
        let roots = [root.path().to_path_buf()];
        let assets = capsule(Some("abc/library_capsule.jpg"));
        assert_eq!(
            steam_cover(&roots, "7", Some(&assets)).as_deref(),
            Some(JPEG)
        );
        // The named file is the only one read: a path that is not there is no cover.
        let other = capsule(Some("def/library_capsule.jpg"));
        assert_eq!(steam_cover(&roots, "7", Some(&other)), None);
    }

    #[test]
    fn steam_cover_ignores_standin_without_capsule() {
        let root = steam_root(&["7/library_600x900.jpg", "7_library_600x900.jpg"]);
        let roots = [root.path().to_path_buf()];
        assert_eq!(steam_cover(&roots, "7", Some(&capsule(None))), None);
    }

    #[test]
    fn steam_cover_without_assets_behaves_as_before() {
        let root = steam_root(&["7/library_600x900.jpg"]);
        let roots = [root.path().to_path_buf()];
        assert_eq!(steam_cover(&roots, "7", None).as_deref(), Some(JPEG));
        let flat = steam_root(&["8_library_600x900.jpg"]);
        assert_eq!(
            steam_cover(&[flat.path().to_path_buf()], "8", None).as_deref(),
            Some(JPEG)
        );
        assert_eq!(steam_cover(&roots, "../7", None), None);
    }

    #[test]
    fn steam_cover_for_app_missing_from_appinfo_behaves_as_before() {
        // No record for the app (`assets: None`): the fixed local names, then the older CDN.
        let root = steam_root(&["7_library_600x900.jpg", "7/library_hero.jpg"]);
        let roots = [root.path().to_path_buf()];
        assert_eq!(steam_cover(&roots, "7", None).as_deref(), Some(JPEG));
        assert_eq!(steam_background(&roots, "7", None).as_deref(), Some(JPEG));
        assert_eq!(
            steam_remote_url("7", None, false).as_deref(),
            Some("https://cdn.cloudflare.steamstatic.com/steam/apps/7/library_600x900.jpg")
        );
        assert_eq!(
            steam_remote_url("7", None, true).as_deref(),
            Some("https://cdn.cloudflare.steamstatic.com/steam/apps/7/library_hero.jpg")
        );
    }

    #[test]
    fn steam_background_prefers_named_hero_and_never_the_standin_cover() {
        let root = steam_root(&["7/abc/library_hero.jpg", "7/library_600x900.jpg"]);
        let roots = [root.path().to_path_buf()];
        let named = LibraryAssets {
            hero: Some("abc/library_hero.jpg".into()),
            ..LibraryAssets::default()
        };
        assert_eq!(
            steam_background(&roots, "7", Some(&named)).as_deref(),
            Some(JPEG)
        );
        // No hero and no capsule named: the stand-in cover is not a background either.
        assert_eq!(steam_background(&roots, "7", Some(&capsule(None))), None);
        // Without app records, today's fallback to the cover file stays.
        assert_eq!(steam_background(&roots, "7", None).as_deref(), Some(JPEG));
    }

    #[test]
    fn steam_remote_urls_follow_the_named_paths() {
        let hashed = LibraryAssets {
            capsule: Some("abc/library_capsule.jpg".into()),
            hero: Some("def/library_hero.jpg".into()),
            ..LibraryAssets::default()
        };
        assert_eq!(
            steam_remote_url("7", Some(&hashed), false).as_deref(),
            Some(
                "https://shared.steamstatic.com/store_item_assets/steam/apps/7/abc/library_capsule.jpg"
            )
        );
        assert_eq!(
            steam_remote_url("7", Some(&hashed), true).as_deref(),
            Some(
                "https://shared.steamstatic.com/store_item_assets/steam/apps/7/def/library_hero.jpg"
            )
        );
        assert_eq!(steam_remote_url("7", Some(&capsule(None)), false), None);
        assert_eq!(
            steam_remote_url("7", None, false).as_deref(),
            Some("https://cdn.cloudflare.steamstatic.com/steam/apps/7/library_600x900.jpg")
        );
        assert_eq!(
            steam_remote_url("7", None, true).as_deref(),
            Some("https://cdn.cloudflare.steamstatic.com/steam/apps/7/library_hero.jpg")
        );
        assert_eq!(steam_remote_url("7x", None, false), None);
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        data.extend(width.to_be_bytes());
        data.extend(height.to_be_bytes());
        data.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
        data
    }

    fn jpeg(width: u16, height: u16, sof: u8) -> Vec<u8> {
        let mut data = b"\xff\xd8".to_vec();
        // An APP0 segment and a table before the frame header, as real files have.
        data.extend(b"\xff\xe0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00");
        data.extend(b"\xff\xdb\x00\x04\x00\x00");
        data.extend([0xff, sof, 0x00, 0x11, 8]);
        data.extend(height.to_be_bytes());
        data.extend(width.to_be_bytes());
        data.extend([3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
        data
    }

    fn webp(chunk: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut data = b"RIFF\0\0\0\0WEBP".to_vec();
        data.extend(chunk);
        data.extend((body.len() as u32).to_le_bytes());
        data.extend(body);
        data
    }

    fn webp_vp8(width: u16, height: u16) -> Vec<u8> {
        let mut body = vec![0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a];
        body.extend(width.to_le_bytes());
        body.extend(height.to_le_bytes());
        webp(b"VP8 ", &body)
    }

    fn webp_vp8l(width: u32, height: u32) -> Vec<u8> {
        let bits = (width - 1) | ((height - 1) << 14);
        let mut body = vec![0x2f];
        body.extend(bits.to_le_bytes());
        webp(b"VP8L", &body)
    }

    fn webp_vp8x(width: u32, height: u32) -> Vec<u8> {
        let mut body = vec![0; 4];
        body.extend(&(width - 1).to_le_bytes()[..3]);
        body.extend(&(height - 1).to_le_bytes()[..3]);
        webp(b"VP8X", &body)
    }

    #[test]
    fn portrait_reads_png_jpeg_webp_headers() {
        for (width, height, expected) in [(300, 450, true), (512, 512, false), (460, 215, false)] {
            let images = [
                ("png", png(width, height)),
                ("jpeg", jpeg(width as u16, height as u16, 0xc0)),
                ("progressive jpeg", jpeg(width as u16, height as u16, 0xc2)),
                ("webp", webp_vp8(width as u16, height as u16)),
                ("lossless webp", webp_vp8l(width, height)),
                ("extended webp", webp_vp8x(width, height)),
            ];
            for (format, data) in images {
                assert_eq!(portrait(&data), expected, "{format} {width}x{height}");
            }
        }
        // Exactly 1.2 times as tall counts; a hair less does not.
        assert!(portrait(&png(500, 600)));
        assert!(!portrait(&png(500, 599)));
        for garbage in [
            &b""[..],
            b"garbage",
            b"\x89PNG\r\n\x1a\nfake-png",
            b"\xff\xd8\xff\xe0fake-jpeg",
            b"RIFF\0\0\0\0WEBPVP8 ",
            &png(0, 450),
            &jpeg(300, 450, 0xc0)[..20],
        ] {
            assert!(!portrait(garbage), "{garbage:?}");
        }
    }

    #[test]
    fn fetch_outcome_from_curl_exit_and_status() {
        assert_eq!(
            fetched(true, "200", b"x".to_vec()),
            Fetched::Body(b"x".to_vec())
        );
        assert_eq!(fetched(true, "404", b"page".to_vec()), Fetched::Status(404));
        assert_eq!(fetched(true, "301", Vec::new()), Fetched::Status(301));
        assert_eq!(fetched(true, "503", Vec::new()), Fetched::Status(503));
        // A timeout or network error: curl exits non-zero and writes 000.
        assert_eq!(fetched(false, "000", Vec::new()), Fetched::Failed);
        assert_eq!(fetched(false, "200", b"partial".to_vec()), Fetched::Failed);
        assert_eq!(fetched(true, "", Vec::new()), Fetched::Failed);
        assert_eq!(fetched(true, "000", Vec::new()), Fetched::Failed);
        assert_eq!(fetch_status("https://example.com/x.jpg"), Fetched::Unusable);
    }

    #[test]
    fn curl_config_carries_headers_and_body() {
        let headers = [("Client-ID", "abc123"), ("Authorization", "Bearer tok-en")];
        let request = Request {
            method: "POST",
            url: "https://api.igdb.com/v4/games",
            allowed: &["api.igdb.com"],
            headers: &headers,
            body: Some("search \"Half \\ Life\";\nfields name;\tlimit 1;"),
            limit: 1000,
        };
        let config = curl_config(&request).unwrap();
        let lines: Vec<&str> = config.lines().collect();
        for line in [
            "silent",
            "globoff",
            "proto = \"=https\"",
            "connect-timeout = 3",
            "max-time = 8",
            "max-filesize = 1000",
            "write-out = \"%{stderr}%{http_code} %{redirect_url}\"",
            "url = \"https://api.igdb.com/v4/games\"",
            "request = \"POST\"",
            "header = \"Client-ID: abc123\"",
            "header = \"Authorization: Bearer tok-en\"",
            "data-raw = \"search \\\"Half \\\\ Life\\\";\\nfields name;\\tlimit 1;\"",
        ] {
            assert!(lines.contains(&line), "{line} missing from {config}");
        }
        assert!(!config.contains("location"), "{config}");
        // The body's newline is escaped, so every option stays on its own line.
        assert_eq!(lines.len(), 12, "{config}");

        let get = Request {
            method: "GET",
            url: "https://www.steamgriddb.com/api/v2/games/steam/620",
            allowed: &["www.steamgriddb.com"],
            headers: &[("Authorization", "Bearer k")],
            body: None,
            limit: 5,
        };
        let config = curl_config(&get).unwrap();
        assert!(config.contains("request = \"GET\"\n"), "{config}");
        assert!(!config.contains("data-raw"), "{config}");

        for (name, value) in [
            ("Authorization", "Bearer a\"b"),
            ("Authorization", "Bearer a\nX-Evil: 1"),
            ("Authorization", "Bearer a\rb"),
            ("Authorization", "Bearer a\u{7}b"),
            ("Authorization", "Bearer a\\b"),
            ("Authorization", ""),
            ("Authorization", "  "),
            ("Bad Name", "v"),
            ("Bad:Name", "v"),
            ("Bad\nName", "v"),
            ("", "v"),
        ] {
            let headers = [(name, value)];
            let refused = Request {
                headers: &headers,
                ..get
            };
            assert_eq!(curl_config(&refused), None, "{name:?}: {value:?}");
        }
        for method in ["PUT", "DELETE", "post", "GET\nurl = x"] {
            assert_eq!(curl_config(&Request { method, ..get }), None, "{method}");
        }
        // A body only goes with POST, and never carries other control characters.
        assert_eq!(
            curl_config(&Request {
                body: Some("x"),
                ..get
            }),
            None
        );
        assert_eq!(
            curl_config(&Request {
                body: Some("a\u{0}b"),
                ..request
            }),
            None
        );
    }

    #[test]
    fn wikimedia_requests_name_the_client_wait_longer_and_redirect_only_among_file_hosts() {
        let query = Request {
            method: "GET",
            url: "https://query.wikidata.org/sparql?query=x",
            allowed: &["query.wikidata.org"],
            headers: &[("Accept", "application/sparql-results+json")],
            body: None,
            limit: 5,
        };
        let config = curl_config(&query).unwrap();
        assert!(config.contains("max-time = 60\n"), "{config}");
        let agent = format!(
            "user-agent = \"MyGS-game-launcher/{} (logo lookup)\"\n",
            env!("CARGO_PKG_VERSION")
        );
        assert!(config.contains(&agent), "{config}");
        let other = Request {
            url: "https://api.igdb.com/v4/games",
            allowed: &["api.igdb.com"],
            ..query
        };
        let config = curl_config(&other).unwrap();
        assert!(config.contains("max-time = 8\n") && !config.contains("user-agent"));
        let file = "https://commons.wikimedia.org/wiki/Special:FilePath/A.svg?width=640";
        assert!(trusted_art_url(file));
        assert!(follows(
            file,
            "https://thumb.wikimedia.org/wikipedia/commons/thumb/a/ab/A.svg/960px-A.svg.png"
        ));
        assert!(follows(
            "https://commons.wikimedia.org/w/index.php?title=Special:Redirect/file/A.svg",
            "https://upload.wikimedia.org/wikipedia/commons/a/ab/A.png"
        ));
        for wrong in [
            "https://evil.example/A.png",
            "http://upload.wikimedia.org/A.png",
            "https://upload.wikimedia.org.evil.example/A.png",
        ] {
            assert!(!follows(file, wrong), "{wrong}");
        }
        assert!(!follows(
            "https://cdn2.steamgriddb.com/logo/a.png",
            "https://upload.wikimedia.org/A.png"
        ));
    }

    #[test]
    fn argv_has_no_url_or_secret() {
        let command = curl_command(1000, 8);
        assert_eq!(command.get_program(), "curl");
        let args: Vec<_> = command.get_args().collect();
        // The safety options come again after the configuration, so they win.
        assert_eq!(
            args,
            [
                "-q",
                "--config",
                "-",
                "--proto",
                "=https",
                "--max-redirs",
                "0",
                "--connect-timeout",
                "3",
                "--max-time",
                "8",
                "--max-filesize",
                "1000"
            ]
        );
        // An untrusted URL never reaches curl.
        let request = Request {
            method: "GET",
            url: "https://example.com/x",
            allowed: &["example.com"],
            headers: &[],
            body: None,
            limit: 5,
        };
        assert_eq!(fetch(&request), Fetched::Unusable);
    }

    #[test]
    fn a_public_name_is_fetched_only_from_a_public_address() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.1.1",
            "100.64.0.1",
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.1",
            "::1",
            "::",
            "fc00::1",
            "fd12::1",
            "fe80::1",
            "::ffff:192.168.1.1",
            "64:ff9b::a00:1",
            "2001:db8::1",
        ] {
            assert!(!public_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "93.184.216.34",
            "1.1.1.1",
            "2606:4700::1111",
            "::ffff:1.1.1.1",
        ] {
            assert!(public_ip(ip.parse().unwrap()), "{ip}");
        }
        // `localhost` resolves from the hosts file, with no network.
        assert_eq!(pin_public("localhost"), Err(Fetched::Unusable));
    }

    #[test]
    fn a_stores_public_art_url_reaches_curl_but_a_key_never_does() {
        let root = tempfile::tempdir().unwrap();
        NO_FETCH.set(true);
        // NO_FETCH panics only once every check has passed and curl is about to start.
        for url in [
            "https://images.gog-statics.com/box.jpg",
            "https://m.media-amazon.com/images/I/x.jpg",
        ] {
            let reached = std::panic::catch_unwind(|| epic_fetch(root.path(), "game", url, true));
            assert!(reached.is_err(), "{url} was refused before curl");
        }
        // Not public (the Steam/Epic path): still the allow-list.
        assert_eq!(
            epic_fetch(
                root.path(),
                "game",
                "https://images.gog-statics.com/box.jpg",
                false
            ),
            Fetched::Unusable
        );
        // A header or a body never goes to a host only `public_art_url` admits.
        let headers = [("Authorization", "Bearer key")];
        let keyed = Request {
            method: "GET",
            url: "https://images.gog-statics.com/box.jpg",
            allowed: &["images.gog-statics.com"],
            headers: &headers,
            body: None,
            limit: 5,
        };
        assert_eq!(fetch(&keyed), Fetched::Unusable);
        assert_eq!(
            fetch(&Request {
                method: "POST",
                headers: &[],
                body: Some("x"),
                ..keyed
            }),
            Fetched::Unusable
        );
        NO_FETCH.set(false);
    }

    #[test]
    fn a_key_only_reaches_its_own_source() {
        NO_FETCH.set(true);
        let headers = [("Authorization", "Bearer sgdb-key")];
        for (url, allowed) in [
            // Another API host, an image CDN, or no allowed host at all.
            (
                "https://api.igdb.com/v4/games",
                &["www.steamgriddb.com"][..],
            ),
            (
                "https://cdn2.steamgriddb.com/grid/x.png",
                &["www.steamgriddb.com"][..],
            ),
            ("https://www.steamgriddb.com/api/v2/x", &[][..]),
            (
                "https://www.steamgriddb.com.evil.test/x",
                &["www.steamgriddb.com.evil.test"][..],
            ),
        ] {
            let request = Request {
                method: "GET",
                url,
                allowed,
                headers: &headers,
                body: None,
                limit: 5,
            };
            // Refused before curl starts (NO_FETCH would panic otherwise).
            assert_eq!(fetch(&request), Fetched::Unusable, "{url}");
        }
        NO_FETCH.set(false);
    }

    #[test]
    fn quotes_and_at_signs_stay_literal() {
        let headers = [("X-Test", "@/etc/passwd")];
        let request = Request {
            method: "POST",
            url: "https://api.igdb.com/v4/a\"b",
            allowed: &["api.igdb.com"],
            headers: &headers,
            body: Some("@/etc/passwd"),
            limit: 5,
        };
        let config = curl_config(&request).unwrap();
        let lines: Vec<&str> = config.lines().collect();
        assert!(
            lines.contains(&"url = \"https://api.igdb.com/v4/a\\\"b\""),
            "{config}"
        );
        assert!(
            lines.contains(&"header = \"X-Test: @/etc/passwd\""),
            "{config}"
        );
        // `data-raw`, never `data`: curl does not read a file for a leading `@`.
        assert!(lines.contains(&"data-raw = \"@/etc/passwd\""), "{config}");
    }

    /// The real curl parses a hostile body as one value: `--libcurl` prints the options
    /// curl set, against a closed local port. Skipped when curl is missing.
    #[test]
    fn real_curl_sets_no_option_from_a_hostile_body() {
        use std::io::Write;
        use std::process::Stdio;
        if std::process::Command::new("curl")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("curl is missing; skipped");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let planted = dir.path().join("planted");
        let body = format!(
            "a\"\nurl = \"https://evil.test/\"\noutput = \"{}\"\nlocation\n",
            planted.display()
        );
        let headers = [("X-Test", "@/etc/passwd")];
        let request = Request {
            method: "POST",
            url: "https://127.0.0.1:9/x",
            allowed: &["127.0.0.1"],
            headers: &headers,
            body: Some(&body),
            limit: 100,
        };
        let config = curl_config(&request).unwrap();
        let mut child = curl_command(100, 8)
            .args(["--libcurl", "/dev/stdout"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(config.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        let code = String::from_utf8_lossy(&output.stdout);
        let set = |option: &str| {
            let needle = format!(", {option},");
            code.lines().filter(|line| line.contains(&needle)).count()
        };
        assert_eq!(set("CURLOPT_URL"), 1, "{code}");
        assert!(
            code.contains("CURLOPT_URL, \"https://127.0.0.1:9/x\""),
            "{code}"
        );
        assert_eq!(set("CURLOPT_FOLLOWLOCATION"), 0, "{code}");
        assert!(code.contains("CURLOPT_PROTOCOLS_STR, \"https\""), "{code}");
        assert!(code.contains("\"X-Test: @/etc/passwd\""), "{code}");
        // The whole hostile text is the body, as sent.
        let posted = code
            .lines()
            .find(|line| line.contains(", CURLOPT_POSTFIELDS,"))
            .unwrap_or_default();
        assert!(
            posted.contains("evil.test") && posted.contains("location"),
            "{code}"
        );
        assert!(!planted.exists());
    }

    #[test]
    fn trusted_api_hosts() {
        for good in [
            "https://id.twitch.tv/oauth2/token",
            "https://api.igdb.com/v4/games",
            "https://api.igdb.com:443/v4/external_games",
            "https://www.steamgriddb.com/api/v2/games/steam/620",
        ] {
            assert!(trusted_api_url(good), "{good}");
        }
        for bad in [
            "http://api.igdb.com/v4/games",
            "https://api.igdb.com:8443/v4/games",
            "https://api.igdb.com.evil.com/v4/games",
            "https://evil.api.igdb.com/v4/games",
            "https://igdb.com/v4/games",
            "https://steamgriddb.com/api/v2/x",
            "https://cdn2.steamgriddb.com/x.png",
            "https://twitch.tv/oauth2/token",
            "https://api.igdb.com",
            "https://api.igdb.com/v4/games\n",
            "https://user@api.igdb.com/v4/games",
            "https://shared.steamstatic.com/x.jpg",
        ] {
            assert!(!trusted_api_url(bad), "{bad}");
        }
    }

    #[test]
    fn trusted_art_hosts() {
        for good in [
            "https://cdn.cloudflare.steamstatic.com/steam/apps/7/library_600x900.jpg",
            "https://shared.steamstatic.com/store_item_assets/steam/apps/7/a/library_capsule.jpg",
            "https://store.steampowered.com/api/storesearch/?term=portal",
            "https://shared.steamstatic.com:443/x.jpg",
            "https://images.igdb.com/igdb/image/upload/t_cover_big_2x/co1x7d.jpg",
            "https://cdn2.steamgriddb.com/grid/abc.png",
            "https://cdn.steamgriddb.com/hero/abc.png",
        ] {
            assert!(trusted_art_url(good), "{good}");
        }
        for bad in [
            "http://shared.steamstatic.com/x.jpg",
            "https://shared.steamstatic.com:8443/x.jpg",
            "https://steamstatic.com/x.jpg",
            "https://evil.cloudflare.steamstatic.com/x.jpg",
            // It only redirects to shared.steamstatic.com, and redirects are not followed.
            "https://shared.cloudflare.steamstatic.com/x.jpg",
            "https://store.steampowered.com.evil.test/x",
            "https://steampowered.com/x",
            "https://images.igdb.com.evil.com/x.jpg",
            "https://igdb.com/x.jpg",
            "https://api.igdb.com/v4/games",
            "https://cdn3.steamgriddb.com/x.png",
            "https://www.steamgriddb.com/api/v2/x",
        ] {
            assert!(!trusted_art_url(bad), "{bad}");
        }
    }

    #[test]
    fn local_owner_is_a_plain_lowercase_uuid_file() {
        const ID: &str = "0123abcd-0123-4abc-8def-0123456789ab";
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("local");
        std::fs::create_dir(&local).unwrap();
        assert_eq!(local_owner(dir.path()), None, "absent");
        std::fs::write(local.join("identity"), ID).unwrap();
        assert_eq!(local_owner(dir.path()).as_deref(), Some(ID));
        for bad in [
            format!("{ID}\n"),
            ID.to_ascii_uppercase(),
            "not-a-uuid".into(),
            String::new(),
            format!("{ID}{ID}"),
        ] {
            std::fs::write(local.join("identity"), &bad).unwrap();
            assert_eq!(local_owner(dir.path()), None, "{bad:?}");
        }
        // A link is never followed, nor is a link in the path.
        std::fs::remove_file(local.join("identity")).unwrap();
        std::fs::write(dir.path().join("elsewhere"), ID).unwrap();
        symlink(dir.path().join("elsewhere"), local.join("identity")).unwrap();
        assert_eq!(local_owner(dir.path()), None);
        let linked = tempfile::tempdir().unwrap();
        symlink(&local, linked.path().join("local")).unwrap();
        std::fs::remove_file(local.join("identity")).unwrap();
        std::fs::write(local.join("identity"), ID).unwrap();
        assert_eq!(local_owner(linked.path()), None);
    }
}
