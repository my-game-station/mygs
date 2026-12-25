//! Prepare library raster art before handing it to the renderer.
use super::{App, Message, Msg, Task, Value, bridge, cause, json, pump_covers};
use crate::ui::cover::Art;
use iced::advanced::image::Id;
use iced::widget::image::Handle;
use image::ImageDecoder;
use std::collections::VecDeque;

pub(super) fn pixels(handle: Handle) -> Option<image::RgbaImage> {
    match handle {
        Handle::Bytes(_, bytes) => {
            let mut decoder = image::ImageReader::new(std::io::Cursor::new(bytes))
                .with_guessed_format()
                .ok()?
                .into_decoder()
                .ok()?;
            let orientation = decoder.orientation().ok();
            let mut decoded = image::DynamicImage::from_decoder(decoder).ok()?;
            if let Some(orientation) = orientation {
                decoded.apply_orientation(orientation);
            }
            Some(decoded.into_rgba8())
        }
        Handle::Rgba {
            width,
            height,
            pixels,
            ..
        } => image::RgbaImage::from_raw(width, height, pixels.to_vec()),
        _ => None,
    }
}

pub(crate) fn decode(url: &str, width: u32, height: u32) -> Option<Art> {
    let art = Art::from_data_url(url)?;
    let Art::Image(handle) = art else {
        return Some(art);
    };
    if let Handle::Rgba {
        width: w,
        height: h,
        ..
    } = &handle
        && *w <= width
        && *h <= height
    {
        return Some(Art::Image(handle));
    }
    raster(handle, width, height).map(Art::Image)
}

fn raster(handle: Handle, width: u32, height: u32) -> Option<Handle> {
    let raster = pixels(handle)?;
    let raster = if raster.width() > width || raster.height() > height {
        image::DynamicImage::ImageRgba8(raster)
            .resize(width, height, image::imageops::FilterType::Triangle)
            .into_rgba8()
    } else {
        raster
    };
    Some(Handle::from_rgba(
        raster.width(),
        raster.height(),
        raster.into_raw(),
    ))
}

/// Tile handles can stay compressed for the full library. Keep only the recent
/// focused covers decoded for the cover flight's CPU-side source.
#[derive(Debug, Default)]
pub(super) struct Flights {
    pending: bool,
    recent: VecDeque<(Id, Option<Art>)>,
}

fn handle(art: &Art) -> Option<&Handle> {
    match art {
        Art::Image(handle) | Art::Icon(handle) => Some(handle),
        Art::Svg(_) => None,
    }
}

impl Flights {
    pub(super) fn get<'a>(&'a self, art: &'a Art) -> Option<&'a Art> {
        let handle = handle(art)?;
        if matches!(handle, Handle::Rgba { .. }) {
            return Some(art);
        }
        self.recent
            .iter()
            .find(|(id, _)| *id == handle.id())?
            .1
            .as_ref()
    }

    pub(super) fn ready(&mut self, id: Id, art: Option<Art>) {
        self.pending = false;
        self.recent.push_back((id, art));
        if self.recent.len() > 4 {
            self.recent.pop_front();
        }
    }
}

pub(crate) fn preflight(app: &mut App) -> Task<Message> {
    let flights = &mut app.covers.flights;
    if flights.pending || app.library.shelf_view || !app.route.on_shelf() {
        return Task::none();
    }
    let Some(art) = app
        .covers
        .ambient
        .target_game()
        .and_then(|key| app.covers.art.get(key))
    else {
        return Task::none();
    };
    let Some(handle) = handle(art).filter(|handle| matches!(handle, Handle::Bytes(..))) else {
        return Task::none();
    };
    let id = handle.id();
    if let Some(index) = flights.recent.iter().position(|(cached, _)| *cached == id) {
        let entry = flights.recent.remove(index).unwrap();
        flights.recent.push_back(entry);
        return Task::none();
    }
    let handle = handle.clone();
    let icon = matches!(art, Art::Icon(_));
    flights.pending = true;
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                raster(handle, BAKE.0, BAKE.1).map(if icon { Art::Icon } else { Art::Image })
            })
            .await
            .ok()
            .flatten()
        },
        move |art| Message::Library(Msg::FlightArt(id, art)),
    )
}

pub(super) fn picture(reply: Value) -> Option<Art> {
    Art::from_data_url(reply["dataUrl"].as_str()?)
}

/// A cover and its grey copy.
pub(crate) type Picture = (Art, Option<Art>);

/// The size library art is baked to: the tile shape at twice the tile.
const BAKE: (u32, u32) = (420, 600);

/// An opaque raster as JPEG (quality 90; the default 75 bands smooth gradients), else PNG.
fn compress(raster: image::RgbaImage, grey: bool) -> Option<Handle> {
    let opaque = raster.pixels().all(|p| p[3] == 255);
    let image = image::DynamicImage::ImageRgba8(raster);
    let image = match (grey, opaque) {
        (true, true) => image.grayscale().into_luma8().into(),
        (true, false) => image.grayscale(),
        (false, true) => image.into_rgb8().into(),
        (false, false) => image,
    };
    let mut bytes = std::io::Cursor::new(Vec::new());
    if opaque {
        image
            .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
                &mut bytes, 90,
            ))
            .ok()?;
    } else {
        image.write_to(&mut bytes, image::ImageFormat::Png).ok()?;
    }
    Some(Handle::from_bytes(bytes.into_inner()))
}

/// The art fitted to the tile shape (`art_fit`), kept compressed. A picture that cannot be
/// read, and an SVG, stay as they are.
pub(super) fn bake(art: Art) -> Art {
    let (Art::Image(handle) | Art::Icon(handle)) = &art else {
        return art;
    };
    pixels(handle.clone())
        .and_then(|raster| compress(crate::art_fit::fit(&raster, BAKE.0, BAKE.1), false))
        .map_or(art, Art::Image)
}

/// CSS `grayscale(1)` of a raster cover, kept compressed. Svg icons have none (iced can only
/// tint them). Made from the baked art, so it has the same fit.
pub(super) fn grey(art: &Art) -> Option<Art> {
    let (Art::Image(handle) | Art::Icon(handle)) = art else {
        return None;
    };
    let mut raster = pixels(handle.clone())?;
    if raster.width() > BAKE.0 || raster.height() > BAKE.1 {
        raster = image::DynamicImage::ImageRgba8(raster)
            .resize(BAKE.0, BAKE.1, image::imageops::FilterType::Triangle)
            .into_rgba8();
    }
    let handle = compress(raster, true)?;
    Some(match art {
        Art::Icon(_) => Art::Icon(handle),
        _ => Art::Image(handle),
    })
}

pub(super) fn with_grey(art: Option<Art>) -> Option<Picture> {
    art.map(|art| {
        let art = bake(art);
        let grey = grey(&art);
        (art, grey)
    })
}

pub(super) fn cover(
    key: String,
    mut payload: Value,
    icon: bool,
    embedded: Option<String>,
    renew: bool,
) -> Task<Message> {
    Task::perform(
        async move {
            if let Some(url) = embedded
                && let Some(art) =
                    tokio::task::spawn_blocking(move || with_grey(Art::from_data_url(&url)))
                        .await
                        .ok()
                        .flatten()
            {
                return Ok(Some(art));
            }
            let mut reply = bridge::call("feature", payload.clone()).await?;
            if renew && reply["changed"] == true {
                payload["cache"] = json!("first");
                reply = bridge::call("feature", payload).await?;
            }
            Ok(
                tokio::task::spawn_blocking(move || with_grey(picture(reply)))
                    .await
                    .ok()
                    .flatten(),
            )
        },
        move |reply| Message::Library(Msg::CoverReady(key.clone(), icon, reply)),
    )
}

pub(super) fn received(
    app: &mut App,
    key: String,
    icon: bool,
    reply: Result<Option<Picture>, Value>,
) -> Task<Message> {
    if !icon
        && reply
            .as_ref()
            .is_err_and(|error| error["code"] == "not-found")
        && let Some(game) = app.library.games.iter().find(|game| game.key() == key)
    {
        let payload = json!({"hostId":game.host_id,"method":"GET","path":format!("/mygs/v1/art/{}/icon",game.id),"cache":"first"});
        return cover(key, payload, true, None, false);
    }
    app.covers.loading.remove(&key);
    app.covers.in_flight = app.covers.in_flight.saturating_sub(1);
    match reply {
        Ok(Some((art, grey))) => {
            match grey {
                Some(grey) => app.covers.grey.insert(key.clone(), grey),
                None => app.covers.grey.remove(&key),
            };
            app.covers.art.insert(key, art);
        }
        Ok(None) => {}
        Err(error) => {
            let kind = if icon { "icon" } else { "cover" };
            mygs_library::log::line("native", &format!("{kind} of {key}: {}", cause(&error)));
            // A game without art is not asked for again.
            if error["code"] != "not-found" {
                app.covers.failed.insert(key);
            }
        }
    }
    pump_covers(app)
}

#[test]
fn grey_keeps_the_size_and_drops_the_colour() {
    let red = image::RgbaImage::from_pixel(4, 6, image::Rgba([220, 30, 30, 255]));
    let mut png = std::io::Cursor::new(Vec::new());
    red.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let art = Art::Image(Handle::from_bytes(png.into_inner()));
    let Some(Art::Image(copy)) = grey(&art) else {
        panic!("a raster cover has a grey copy");
    };
    let copy = pixels(copy).unwrap();
    assert_eq!(copy.dimensions(), (4, 6));
    let [r, g, b, a] = copy.get_pixel(2, 3).0;
    assert!(r.abs_diff(g) <= 1 && g.abs_diff(b) <= 1, "{r} {g} {b}");
    assert_eq!(a, 255);
    // Rec. 709 luma of the red, as CSS grayscale(1).
    assert!(r.abs_diff(70) <= 3, "{r}");
    let svg = iced::widget::svg::Handle::from_memory(b"<svg/>".to_vec());
    assert!(grey(&Art::Svg(svg)).is_none());
}

#[test]
fn every_cover_is_baked_to_the_tile_shape_and_its_grey_copy_matches() {
    let art = |w, h| {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(w, h, image::Rgba([90, 120, 200, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        Art::Image(Handle::from_bytes(png.into_inner()))
    };
    // 2:3 and 3:4 covers, a store header and a square icon.
    for (w, h) in [(400, 600), (600, 800), (460, 215), (512, 512)] {
        let (colour, grey) = with_grey(Some(art(w, h))).unwrap();
        let (Art::Image(colour), Some(Art::Image(grey))) = (colour, grey) else {
            panic!("{w}x{h}");
        };
        let (colour, grey) = (pixels(colour).unwrap(), pixels(grey).unwrap());
        assert_eq!(colour.dimensions(), BAKE, "{w}x{h}");
        assert_eq!(grey.dimensions(), BAKE, "{w}x{h}");
        // No empty edge, and the grey copy has the colour's fit: it is its luma.
        for (x, y) in [(0, 0), (BAKE.0 - 1, BAKE.1 - 1), (BAKE.0 / 2, 0)] {
            let [r, g, b, a] = colour.get_pixel(x, y).0;
            let luma =
                (0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b)) as i32;
            assert_eq!(a, 255);
            assert!(
                (i32::from(grey.get_pixel(x, y)[0]) - luma).abs() <= 6,
                "{w}x{h}"
            );
        }
    }
}
