//! Launch checks, icons and the refusal type shared by the page routes.
//!
//! - `GET /mygs/v1/extensions/<id>/icon/<key>` (paired devices): the icon bytes, ETag = key.
//! - The same through the local owner's control op `extensions.icon`.
//!
//! Card images of the served pages are served by key the same way, after the icons.
//!
//! An icon key is the first 16 hex digits of the file's SHA-256, so a changed icon is a new
//! key. A path never leaves the host.
use super::extension::content_key;
use super::files::{extension_art, image_type};
use super::{HostLibrary, InProcessLibrary, Reply};
use mygs_extension::manifest::valid_id;
use mygs_extension::protocol::Roots;
use mygs_extension::protocol::{Icon, read_icon};
use std::path::PathBuf;

/// Where an icon key's bytes are read from.
enum IconFile {
    /// An icon inside the install folder (install, relative path).
    Install(PathBuf, String),
    /// A card image, read again inside the extension's roots.
    Image(PathBuf, Roots),
}

/// Why a request was not served: an HTTP status, a slug for the paired route and a sentence
/// for the control op.
#[derive(Debug)]
pub struct Refusal {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
}

impl Refusal {
    pub(crate) fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }
}

impl From<Refusal> for Reply {
    fn from(r: Refusal) -> Self {
        Reply::error(r.status, r.code)
    }
}

impl HostLibrary {
    /// The file of the icon with this key: an install icon first, then a card image.
    fn icon_source(&self, ext: &str, key: &str) -> Option<IconFile> {
        let e = self.extensions.get(ext)?;
        if e.meta.recomp
            && let Some((_, rel)) = e.meta.badge.as_ref().filter(|(k, _)| k == key)
        {
            let folder = self.inputs.extensions.join(ext);
            return Some(IconFile::Install(folder, rel.clone()));
        }
        if let Some(rel) = e.icon_path(key) {
            return Some(IconFile::Install(e.install.clone(), rel.to_owned()));
        }
        let path = e.images.get(key)?;
        Some(IconFile::Image(path.clone(), e.roots.clone()))
    }
}

impl InProcessLibrary {
    /// The early local launch check; file reads run without the library lock.
    pub async fn launch_check(&self, game: &str) -> super::LaunchCheck {
        self.ensure_loaded().await;
        let target = self.0.lock().await.check_target(game);
        tokio::task::spawn_blocking(move || super::launch::check(target))
            .await
            .unwrap_or_default()
    }

    /// The icon of extension `ext` with this key, read again from its file.
    pub async fn icon(&self, ext: &str, key: &str) -> Option<Icon> {
        self.ensure_loaded().await;
        let source = self.0.lock().await.icon_source(ext, key)?;
        let key = key.to_owned();
        tokio::task::spawn_blocking(move || {
            let icon = match source {
                IconFile::Install(install, rel) => read_icon(&install, &rel).ok()?,
                IconFile::Image(path, roots) => {
                    let data = extension_art(&[path], &roots)?;
                    Icon {
                        content_type: image_type(&data, true)?,
                        data,
                    }
                }
            };
            (content_key(&icon.data) == key).then_some(icon)
        })
        .await
        .ok()
        .flatten()
    }

    /// `/mygs/v1/extensions/<id>/icon/<key>`; `None` for other paths.
    pub async fn mygs_route(
        &self,
        method: &str,
        path: &str,
        if_none_match: Option<&str>,
    ) -> Option<Reply> {
        let parts: Vec<&str> = path.strip_prefix("/mygs/v1/")?.split('/').collect();
        match parts.as_slice() {
            ["extensions", id, "icon", key] => {
                if method != "GET" {
                    return Some(Reply::error(405, "method-not-allowed"));
                }
                if !valid_id(id) || !valid_key(key) {
                    return Some(Reply::error(404, "not-found"));
                }
                let Some(icon) = self.icon(id, key).await else {
                    return Some(Reply::error(404, "no-icon"));
                };
                let etag = (*key).to_owned();
                if if_none_match == Some(etag.as_str()) {
                    return Some(Reply {
                        status: 304,
                        content_type: icon.content_type.into(),
                        body: Vec::new(),
                        etag: Some(etag),
                    });
                }
                Some(Reply {
                    status: 200,
                    content_type: icon.content_type.into(),
                    body: icon.data,
                    etag: Some(etag),
                })
            }
            _ => None,
        }
    }
}

impl crate::host_daemon::Shared {
    /// Admit a launch's Cloud and route answers or a source's advertised launch variant. The
    /// caller has checked that a paired device may launch.
    pub(crate) async fn check_launch_action(
        self: &std::sync::Arc<Self>,
        game: &str,
        action: &str,
        viewer: super::Viewer<'_>,
    ) -> Result<(), Refusal> {
        use super::page_store::Target;

        let invalid = || Refusal::new(400, "invalid-launch-action", "Unknown launch action.");
        let invalid_target =
            || Refusal::new(404, "invalid-launch", "No launch recipe is available.");
        if viewer.paired && crate::launch_resolver::owner_route_action(action) {
            return Err(super::page_store::owner_only());
        }
        // A launcher session: its button sits on the extension page.
        self.library.ensure_loaded().await;
        let launcher = self
            .library
            .0
            .lock()
            .await
            .launcher_ext(game)
            .map(str::to_owned);
        if let Some(ext) = launcher {
            let page = self
                .library
                .launch_page(super::PageOf::Extension(&ext))
                .await?;
            let button = super::page::launcher_button(&page, action).ok_or_else(invalid)?;
            return admits(button, viewer.paired);
        }
        let page = match Target::resolve(self, super::PageOf::Game(game)).await? {
            Some(Target::Local(_)) => {
                return Err(if viewer.paired {
                    invalid_target()
                } else {
                    invalid()
                });
            }
            Some(Target::Store(store)) => {
                use crate::resolver::{EPIC_SOURCE, STEAM_SOURCE};

                let source = store.library_source();
                let recovery = match source {
                    STEAM_SOURCE => crate::launch_resolver::recovery_action(action),
                    EPIC_SOURCE => crate::launch_resolver::epic_cloud_action(action),
                    _ => false,
                };
                let owner_choice = match source {
                    STEAM_SOURCE => recovery,
                    EPIC_SOURCE => {
                        recovery
                            || matches!(
                                action,
                                mygs_store_epic::PLAY_OFFLINE | mygs_store_epic::UPDATE_AND_PLAY
                            )
                    }
                    _ => false,
                };
                // The legacy Steam and Epic executors still accept only their own launch choices.
                let supported = match source {
                    STEAM_SOURCE | EPIC_SOURCE => owner_choice,
                    _ => true,
                };
                if !supported {
                    return Err(if viewer.paired {
                        invalid_target()
                    } else {
                        invalid()
                    });
                }
                if !store.installed() {
                    return Err(invalid());
                }
                if owner_choice && (recovery || !viewer.paired) {
                    if source == STEAM_SOURCE
                        && self
                            .library
                            .0
                            .lock()
                            .await
                            .local_launch_title(game)
                            .is_none()
                    {
                        return Err(invalid());
                    }
                    // Launch-time recovery can report choices absent from the current page.
                    return Ok(());
                }
                store.describe().await?
            }
            None => self
                .library
                .launch_page(super::PageOf::Game(game))
                .await
                .map_err(|r| {
                    if viewer.paired && r.code == "game-unknown" {
                        invalid_target()
                    } else {
                        r
                    }
                })?,
        };
        let button = super::page::variant_button(&page, action).ok_or_else(invalid)?;
        admits(button, viewer.paired)
    }
}

/// An icon key: 16 lowercase hex digits.
pub fn valid_key(key: &str) -> bool {
    key.len() == 16
        && key
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Standard base64 with padding.
pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            out.push(if i <= c.len() {
                T[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

/// A launch button a paired device presses must be `remote`; a disabled one runs for nobody.
fn admits(button: &mygs_page::Item, paired: bool) -> Result<(), Refusal> {
    if paired && !button.remote {
        return Err(super::page_store::owner_only());
    }
    if button.disabled_reason.is_some() {
        return Err(Refusal::new(
            400,
            "invalid-launch-action",
            "Unknown launch action.",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_the_standard_vectors() {
        for (plain, coded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(super::base64(plain.as_bytes()), coded);
        }
    }
}
