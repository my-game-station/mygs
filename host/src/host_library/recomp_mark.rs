//! A recomp's own mark: the icon its source entry names, made small and kept beside the
//! extension, and served by key like an emulator's badge. Its manifest names a badge that its
//! package never has.
use super::cover_source::{self, CoverCache};
use super::extension::icon_key;
use super::files::{Fetched, fetch_public_art};
use super::{HostLibrary, tile};
use crate::operations::jobs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const PREFIX: &str = ".mark-";
/// The longest side kept: apps draw it at a few dozen pixels.
const SIDE: u32 = 128;

/// The file of the icon at `url`; another address is another file.
fn file(url: &str) -> String {
    format!(
        "{PREFIX}{}.png",
        super::extension::content_key(url.as_bytes())
    )
}

/// The marks kept in `folder`.
fn kept(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.starts_with(PREFIX) && name.ends_with(".png"))
        .collect();
    names.sort();
    names
}

/// The mark of the recomp `id` as (key, file in `folder`): the icon its entry names now, else
/// the one kept before, until the new one is there. `None` when the entry names no icon.
pub(super) fn of(folder: &Path, id: &str, icon: Option<&str>) -> Option<(String, String)> {
    let now = file(icon?);
    let mut names = kept(folder);
    names.sort_by_key(|name| *name != now);
    let name = names.into_iter().next()?;
    Some((icon_key(id, folder, &name)?, name))
}

/// The picture at most `SIDE` wide and high, as PNG.
fn small(data: &[u8]) -> Option<Vec<u8>> {
    let mut image = tile::decode(data)?;
    if image.width() > SIDE || image.height() > SIDE {
        image = image.thumbnail(SIDE, SIDE);
    }
    let mut out = std::io::Cursor::new(Vec::new());
    image
        .to_rgba8()
        .write_to(&mut out, image::ImageFormat::Png)
        .ok()?;
    Some(out.into_inner())
}

/// Fetch the icon at `url` for the recomp in `folder`; true when it is kept there now. One that
/// is not there or no picture is not asked again for a day.
pub(super) fn take(
    folder: &Path,
    url: &str,
    cache: &CoverCache,
    download: &mut dyn FnMut(&str) -> Fetched,
) -> bool {
    let dead = format!("own:mark:{url}");
    if cache.known(&dead) {
        return false;
    }
    let data = match download(url) {
        Fetched::Body(data) => small(&data),
        Fetched::Status(404 | 410) | Fetched::Unusable => None,
        // Not known: asked again at a later load.
        Fetched::Failed | Fetched::Status(_) => return false,
    };
    let Some(data) = data else {
        cache.store(&dead, None);
        return false;
    };
    // Never into the folder of an extension being removed: the write would make it again.
    if !folder.join(".current").is_file() {
        return false;
    }
    let name = file(url);
    if let Err(e) = jobs::persist_bytes(&folder.join(&name), &data) {
        mygs_library::log::line(
            "host",
            &format!("myhost: a recomp's icon is not kept: {e:#}"),
        );
        return false;
    }
    for old in kept(folder).into_iter().filter(|old| *old != name) {
        let _ = std::fs::remove_file(folder.join(old));
    }
    true
}

/// The one fetch that runs, and whether the library must be read again for what it brought.
#[derive(Default)]
pub(super) struct Marks {
    running: AtomicBool,
    pub(super) fresh: AtomicBool,
}

impl HostLibrary {
    /// The recomps whose icon is not here yet, as (folder, address).
    pub(super) fn marks_wanted(&self) -> Vec<(PathBuf, String)> {
        let wanted = self.extensions.iter().filter_map(|(id, ext)| {
            let url = ext.meta.listing.as_ref()?.icon.clone()?;
            let folder = self.inputs.extensions.join(id);
            (!folder.join(file(&url)).is_file()).then_some((folder, url))
        });
        wanted.collect()
    }

    /// Fetch the icons that are not here yet, in the background; the library is read again when
    /// one came.
    pub(super) fn fetch_marks(&self) {
        let wanted = self.marks_wanted();
        if wanted.is_empty() || self.recomp_marks.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let (marks, cache) = (
            self.recomp_marks.clone(),
            CoverCache::new(self.inputs.cover_cache()),
        );
        let run = move || {
            let mut fresh = false;
            for (folder, url) in wanted {
                let mut download = |url: &str| {
                    cover_source::throttle();
                    fetch_public_art(url)
                };
                fresh |= take(&folder, &url, &cache, &mut download);
            }
            marks.running.store(false, Ordering::SeqCst);
            if fresh {
                marks.fresh.store(true, Ordering::SeqCst);
            }
        };
        let thread = std::thread::Builder::new().name("mygs-marks".into());
        if let Err(e) = thread.spawn(run) {
            self.recomp_marks.running.store(false, Ordering::SeqCst);
            mygs_library::log::line("host", &format!("myhost: recomp icons: {e}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(side: u32, format: image::ImageFormat) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        let image = image::RgbImage::from_fn(side, side, |x, y| image::Rgb([x as u8, y as u8, 9]));
        image.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    #[test]
    fn an_icon_is_kept_small_until_the_entry_names_another() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let folder = base.join("sample");
        std::fs::create_dir_all(&folder).unwrap();
        let cache = CoverCache::new(base.join("covers"));
        let (one, two) = ("https://a.example/one", "https://a.example/two");
        let big = picture(619, image::ImageFormat::Jpeg);
        let mut asked = 0;
        let mut got = |url: &str, answer: Fetched| {
            let mut answer = Some(answer);
            take(&folder, url, &cache, &mut |_| {
                asked += 1;
                answer.take().unwrap()
            })
        };
        // An extension being removed has no current version: its folder is not made again.
        assert!(!got(one, Fetched::Body(big.clone())));
        assert_eq!(of(&folder, "sample", Some(one)), None);
        std::fs::write(folder.join(".current"), "1").unwrap();
        // A failure is asked again, a kept icon is served as a small PNG.
        assert!(!got(one, Fetched::Status(500)));
        assert!(got(one, Fetched::Body(big)));
        let (key, name) = of(&folder, "sample", Some(one)).unwrap();
        let kept_file = std::fs::read(folder.join(&name)).unwrap();
        assert_eq!(
            super::super::files::image_type(&kept_file, true),
            Some("image/png")
        );
        assert_eq!(
            super::super::files::image_size(&kept_file),
            Some((SIDE, SIDE))
        );
        // The entry names another icon: the old one stays until the new one is there.
        assert_eq!(of(&folder, "sample", Some(two)).unwrap().0, key);
        assert!(!got(two, Fetched::Body(b"<html>".to_vec())));
        assert_eq!(of(&folder, "sample", Some(two)).unwrap().0, key);
        // No picture there: not asked again for a day.
        assert!(!got(
            two,
            Fetched::Body(picture(64, image::ImageFormat::Png))
        ));
        let three = "https://a.example/three";
        assert!(got(
            three,
            Fetched::Body(picture(64, image::ImageFormat::Png))
        ));
        assert_eq!(kept(&folder), [file(three)]);
        assert_eq!(of(&folder, "sample", None), None);
        assert_eq!(asked, 5);
    }
}
