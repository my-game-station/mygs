//! Tile-sized covers. A tile draws a cover about 230 px wide, and decoding a 1200x1600
//! cover while the grid scrolls drops frames in WebKitGTK (71 ms frames, against 17 ms with
//! 300 px covers). The host serves covers at most `WIDTH` x `HEIGHT`; a larger image is
//! scaled down once and kept beside the art store, keyed by the original's hash. The
//! original is never changed, so a failed scale serves it as before, and is remembered
//! (`.tile-failed`) so it is not decoded again. Small receivers (the Android TV and phone)
//! ask for smaller boxes: `thumb`, `backdrop` and `mark` (`THUMB`, `BACKDROP`, `MARK`).

use super::files::{STEAM_ART_LIMIT, any_image, image_size, read_beneath, write_private};
use std::path::Path;

/// A box an image is scaled to fit: width, height.
pub(super) type Size = (u32, u32);
/// Covers and icons in the desktop grid.
pub(super) const TILE: Size = (600, 900);
/// Covers drawn at most 300 px wide (`thumb`).
pub(super) const THUMB: Size = (300, 450);
/// Backgrounds on a small receiver (`backdrop`).
pub(super) const BACKDROP: Size = (1280, 720);
/// Logos on a small receiver (`mark`).
pub(super) const MARK: Size = (640, 360);

/// `data`, or a copy that fits in `size` (aspect kept, never larger) kept in `cache`.
/// Blocking.
pub(super) fn tile_sized(cache: &Path, data: Vec<u8>, size: Size) -> Vec<u8> {
    let Some((width, height)) = image_size(&data) else {
        return data;
    };
    if width <= size.0
        && height <= size.1
        && ((height <= size.0 && width <= size.1) || !has_quarter_turn(&data))
    {
        return data;
    }
    // shortcut: a copy whose original was replaced stays on disk, a few tens of KB per
    // changed cover; prune by age if the art store ever grows from it.
    let digest = hex_digest(&data);
    // The desktop tile keeps its first name, so copies made before the other boxes stay used.
    let name = if size == TILE {
        format!("{digest}.tile")
    } else {
        format!("{digest}.tile-{}x{}", size.0, size.1)
    };
    if let Some(small) = read_beneath(cache, &name, STEAM_ART_LIMIT).filter(|d| fits(d, size)) {
        return small;
    }
    // shortcut: the same bytes fail the same way, so the marker never expires; delete
    // `*.tile-failed` if a later image crate decodes more.
    let failed = format!("{digest}.tile-failed");
    if std::fs::symlink_metadata(cache.join(&failed)).is_ok_and(|meta| meta.is_file()) {
        return data;
    }
    let scaled = one_decode(|| scale(&data, size));
    match scaled {
        Some(small) => {
            let _ = write_private(cache, &name, &small);
            mygs_library::log::line(
                "host",
                &format!(
                    "myhost: art scaled to {}x{}: {} -> {} bytes",
                    size.0,
                    size.1,
                    data.len(),
                    small.len()
                ),
            );
            small
        }
        None => {
            // One byte: `read_beneath` refuses empty files elsewhere.
            let _ = write_private(cache, &failed, b"-");
            data
        }
    }
}

/// One decode at a time: a cover can need a few hundred MB while it is scaled, and the grid
/// and every device ask for many at once.
pub(super) fn one_decode<T>(work: impl FnOnce() -> T) -> T {
    static DECODE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = DECODE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    work()
}

pub(super) fn hex_digest(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn fits(data: &[u8], size: Size) -> bool {
    any_image(data) && image_size(data).is_some_and(|(w, h)| w <= size.0 && h <= size.1)
}

fn has_quarter_turn(data: &[u8]) -> bool {
    use image::{ImageDecoder, metadata::Orientation};
    matches!(
        bounded_decoder(data).and_then(|mut decoder| decoder.orientation().ok()),
        Some(
            Orientation::Rotate90
                | Orientation::Rotate270
                | Orientation::Rotate90FlipH
                | Orientation::Rotate270FlipH
        )
    )
}

fn bounded_decoder(data: &[u8]) -> Option<impl image::ImageDecoder + '_> {
    use image::{ImageReader, Limits};
    let mut reader = ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    // A larger image is served as it is (the marker), not decoded.
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 << 20);
    reader.limits(limits);
    reader.into_decoder().ok()
}

/// The picture, turned as its EXIF says: a copy carries none.
pub(super) fn decode(data: &[u8]) -> Option<image::DynamicImage> {
    use image::{DynamicImage, ImageDecoder};
    let mut decoder = bounded_decoder(data)?;
    let orientation = decoder.orientation().ok()?;
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    Some(image)
}

fn scale(data: &[u8], size: Size) -> Option<Vec<u8>> {
    use image::{ImageFormat, imageops::FilterType};
    let image = decode(data)?;
    let small = image.resize(size.0, size.1, FilterType::CatmullRom);
    let mut out = std::io::Cursor::new(Vec::new());
    if small.color().has_alpha() {
        small.write_to(&mut out, ImageFormat::Png).ok()?;
    } else {
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88);
        small.to_rgb8().write_with_encoder(encoder).ok()?;
    }
    Some(out.into_inner()).filter(|out| fits(out, size))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
        });
        let mut out = std::io::Cursor::new(Vec::new());
        image.write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
        out.into_inner()
    }

    fn files(dir: &Path) -> usize {
        std::fs::read_dir(dir).map_or(0, |entries| entries.count())
    }

    #[test]
    fn a_large_cover_is_served_and_kept_tile_sized_and_the_original_untouched() {
        let temp = tempfile::tempdir().unwrap();
        let large = jpeg(1200, 1600);
        let small = tile_sized(temp.path(), large.clone(), TILE);
        assert_eq!(image_size(&small), Some((600, 800)));
        assert!(small.starts_with(&[0xff, 0xd8]), "opaque art stays JPEG");
        assert_eq!(files(temp.path()), 1);
        // The second read is the kept copy, the same bytes.
        assert_eq!(tile_sized(temp.path(), large, TILE), small);
        assert_eq!(files(temp.path()), 1);
    }

    #[test]
    fn a_wide_image_fits_the_box_by_width() {
        let temp = tempfile::tempdir().unwrap();
        let small = tile_sized(temp.path(), jpeg(1920, 1080), TILE);
        assert_eq!(image_size(&small), Some((600, 338)));
    }

    #[test]
    fn each_box_keeps_its_own_copy_beside_the_others() {
        let temp = tempfile::tempdir().unwrap();
        let large = jpeg(1920, 2880);
        let tile = tile_sized(temp.path(), large.clone(), TILE);
        let thumb = tile_sized(temp.path(), large.clone(), THUMB);
        let backdrop = tile_sized(temp.path(), jpeg(3840, 2160), BACKDROP);
        assert_eq!(image_size(&tile), Some((600, 900)));
        assert_eq!(image_size(&thumb), Some((300, 450)));
        assert_eq!(image_size(&backdrop), Some((1280, 720)));
        assert_eq!(files(temp.path()), 3);
        // Read again: the kept copies, the same bytes, so the ETag stays.
        assert_eq!(tile_sized(temp.path(), large.clone(), THUMB), thumb);
        assert_eq!(tile_sized(temp.path(), large, TILE), tile);
        assert_eq!(files(temp.path()), 3);
    }

    #[test]
    fn a_logo_with_alpha_stays_png_and_a_small_one_is_never_upscaled() {
        let temp = tempfile::tempdir().unwrap();
        let logo = image::RgbaImage::from_pixel(1600, 600, image::Rgba([9, 9, 9, 0]));
        let mut png = std::io::Cursor::new(Vec::new());
        logo.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let mark = tile_sized(temp.path(), png.into_inner(), MARK);
        assert_eq!(image_size(&mark), Some((640, 240)));
        assert!(
            mark.starts_with(b"\x89PNG"),
            "a logo keeps its transparency"
        );
        let small = jpeg(200, 100);
        assert_eq!(tile_sized(temp.path(), small.clone(), MARK), small);
    }

    #[test]
    fn a_cover_within_the_box_is_untouched_and_nothing_is_kept() {
        let temp = tempfile::tempdir().unwrap();
        for data in [jpeg(300, 450), jpeg(600, 900)] {
            assert_eq!(tile_sized(temp.path(), data.clone(), TILE), data);
        }
        assert_eq!(files(temp.path()), 0);
    }

    #[test]
    fn data_that_is_not_an_image_or_does_not_decode_passes_unchanged() {
        let temp = tempfile::tempdir().unwrap();
        let text = b"not an image".to_vec();
        assert_eq!(tile_sized(temp.path(), text.clone(), TILE), text);
        // A header that claims 1200x1600 with no picture behind it.
        let broken = super::super::routes::cover_tests::png_of(1200, 1600);
        assert_eq!(tile_sized(temp.path(), broken.clone(), TILE), broken);
        // The failure is remembered, and no copy is kept.
        let failed = format!("{}.tile-failed", hex_digest(&broken));
        assert!(temp.path().join(failed).is_file());
        assert_eq!(files(temp.path()), 1);
    }

    #[test]
    fn a_cover_that_failed_to_scale_is_served_without_decoding_again() {
        let temp = tempfile::tempdir().unwrap();
        let large = jpeg(1200, 1600);
        let failed = format!("{}.tile-failed", hex_digest(&large));
        write_private(temp.path(), &failed, b"-").unwrap();
        assert_eq!(tile_sized(temp.path(), large.clone(), TILE), large);
    }

    fn quarter_turn_jpeg(width: u32, height: u32) -> Vec<u8> {
        let stored = jpeg(width, height);
        // EXIF orientation 6 is a 90-degree turn.
        let mut tiff = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01".to_vec();
        tiff.extend_from_slice(&[0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0, 0]);
        let mut turned = vec![0xff, 0xd8, 0xff, 0xe1];
        turned.extend_from_slice(&((tiff.len() + 2) as u16).to_be_bytes());
        turned.extend_from_slice(&tiff);
        turned.extend_from_slice(&stored[2..]);
        turned
    }

    #[test]
    fn an_exif_turn_is_applied_to_the_copy() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(
            image_size(&tile_sized(
                temp.path(),
                quarter_turn_jpeg(1600, 1200),
                TILE
            )),
            Some((600, 800))
        );
    }

    #[test]
    fn a_cover_that_fits_only_before_its_exif_turn_is_scaled() {
        let temp = tempfile::tempdir().unwrap();
        let turned = quarter_turn_jpeg(640, 320);
        assert_eq!(
            image_size(&tile_sized(temp.path(), turned, MARK)),
            Some((180, 360))
        );
    }

    #[test]
    fn a_kept_copy_that_is_not_tile_sized_is_made_again() {
        let temp = tempfile::tempdir().unwrap();
        let large = jpeg(1200, 1600);
        let name = format!("{}.tile", hex_digest(&large));
        write_private(temp.path(), &name, &large).unwrap();
        assert_eq!(
            image_size(&tile_sized(temp.path(), large, TILE)),
            Some((600, 800))
        );
    }
}
