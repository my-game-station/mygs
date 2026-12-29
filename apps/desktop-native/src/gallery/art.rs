//! The pictures of the made-up games: a calm two-colour ground, a simple shape and the title.
use super::*;
use crate::test_support::png;
use crate::tokens;
use iced::widget::{container, image as picture, stack, text};
use iced::{Element, Length};

const GROUNDS: [[[u8; 3]; 2]; 8] = [
    [[66, 94, 160], [24, 16, 60]],
    [[150, 70, 110], [44, 14, 34]],
    [[58, 120, 96], [10, 32, 38]],
    [[150, 104, 58], [48, 26, 16]],
    [[92, 78, 158], [26, 18, 58]],
    [[52, 110, 140], [12, 22, 46]],
    [[140, 74, 66], [40, 16, 28]],
    [[96, 118, 72], [20, 32, 24]],
];
/// Twice a cover's size in the usual window.
const WIDTH: u32 = 460;
const HEIGHT: u32 = 657;

/// A game's picture as its host sends it.
pub fn ground(name: &str) -> image::RgbaImage {
    let seed = name
        .bytes()
        .fold(7_u32, |sum, b| sum.wrapping_mul(31).wrapping_add(b.into()));
    let [top, foot] = GROUNDS[seed as usize % GROUNDS.len()];
    image::RgbaImage::from_fn(WIDTH, HEIGHT, |x, y| {
        let (x, y) = (x as f32 / WIDTH as f32, y as f32 / HEIGHT as f32);
        // How far inside the shape, in parts of the width: a sun, hills or a slope.
        let inside = match seed / 8 % 3 {
            0 => 0.3 - (x - 0.7).hypot((y - 0.26) * 1.43),
            1 => y - 0.74 - 0.05 * (x * 6. + (seed % 7) as f32).sin(),
            _ => y + x * 0.5 - 1.05,
        };
        let light = 16. * (inside * WIDTH as f32).clamp(0., 1.);
        let way = (y + x * 0.35) / 1.35;
        let mix = |i: usize| f32::from(top[i]) * (1. - way) + f32::from(foot[i]) * way + light;
        image::Rgba([mix(0) as u8, mix(1) as u8, mix(2) as u8, 255])
    })
}

/// `ground` with the title on it.
fn cover(name: &str) -> image::RgbaImage {
    if let Some(art) = showcase::cover(name, WIDTH, HEIGHT) {
        return art;
    }
    let ground = picture::Handle::from_rgba(WIDTH, HEIGHT, ground(name).into_raw());
    let title = text(name.to_owned())
        .size(tokens::TYPE_28 * 2.)
        .font(crate::ui::display(name))
        .color(tokens::DARK.fg);
    // Above the middle, which the game page blurs behind its own words.
    let title = container(title)
        .padding([2. * tokens::SPACE_12, tokens::SPACE_10])
        .width(Length::Fill);
    let view: Element<'_, ()> = stack![picture(ground), title].into();
    let size = Size::new(WIDTH as f32, HEIGHT as f32);
    Stage::new(size).shot(view, 0., None).0
}

/// A game's picture without words: a part of it as an icon or, `wide`, as the one behind its
/// page.
pub fn plain(name: &str, wide: bool) -> Art {
    let height = if wide { WIDTH * 9 / 16 } else { WIDTH };
    let ground = image::DynamicImage::ImageRgba8(ground(name)).crop_imm(0, 0, WIDTH, height);
    let ground = ground.into_rgba8().into_raw();
    Art::Image(picture::Handle::from_rgba(WIDTH, height, ground))
}

/// The cover of a game and the grey one it has while it is away, as the Library bakes them.
pub fn baked(name: &str) -> (Art, Option<Art>) {
    type Covers = HashMap<String, (Art, Option<Art>)>;
    static BAKED: LazyLock<Mutex<Covers>> = LazyLock::new(Mutex::default);
    // The tests look at no picture: one does for all.
    let name = if std::env::var_os("MYGS_GALLERY").is_some() {
        name
    } else {
        "Game"
    };
    let mut baked = BAKED.lock().unwrap();
    if let Some(known) = baked.get(name) {
        return known.clone();
    }
    let mut app = App::default();
    let read = Ok(json!({"online": true, "games": [{"id": "0"}]}));
    drop(app.update(Message::Library(LibraryMsg::Read("local".into(), read))));
    let (key, reply) = ("local:0", Ok(json!({"dataUrl": png(&cover(name))})));
    drop(app.update(Message::Library(LibraryMsg::Cover(key.into(), reply))));
    let grey = app.covers.grey.get(key).cloned();
    let art = (app.covers.art[key].clone(), grey);
    baked.insert(name.to_owned(), art.clone());
    art
}
