//! The pictures for the README: the scenes with invented games that have painted covers.
//!
//! `MYGS_GALLERY_GAMES=<dir>` names a folder with `games.tsv` (id, title, kind of game, more, and last its description) and,
//! for each id, its cover, background and logo as `out/<id>-cover.png`, `-back.png` and
//! `-logo.png`. The games take the place of the first ones of `title`.
use super::*;
use std::path::PathBuf;

pub struct Invented {
    pub title: String,
    pub kind: String,
    pub about: String,
    cover: PathBuf,
    back: PathBuf,
    logo: PathBuf,
}

static GAMES: LazyLock<Vec<Invented>> = LazyLock::new(|| {
    let Some(dir) = std::env::var_os("MYGS_GALLERY_GAMES").map(PathBuf::from) else {
        return vec![];
    };
    let list = std::fs::read_to_string(dir.join("games.tsv")).expect("games.tsv");
    let game = |line: &str| {
        let mut part = line.split('\t');
        let mut next = || part.next().expect("id, title, kind").to_owned();
        let (id, title, kind) = (next(), next(), next());
        let about = line.rsplit('\t').next().unwrap().to_owned();
        let picture = |which| dir.join(format!("out/{id}-{which}.png"));
        let (cover, back, logo) = (picture("cover"), picture("back"), picture("logo"));
        Invented {
            title,
            kind,
            about,
            cover,
            back,
            logo,
        }
    };
    list.lines().map(game).collect()
});

pub fn nth(i: usize) -> Option<&'static Invented> {
    GAMES.get(i)
}

fn picture(name: &str, path: impl Fn(&Invented) -> &PathBuf) -> Option<image::DynamicImage> {
    let path = path(GAMES.iter().find(|game| game.title == name)?);
    Some(image::open(path).unwrap_or_else(|error| panic!("{}: {error}", path.display())))
}

pub fn cover(name: &str, width: u32, height: u32) -> Option<image::RgbaImage> {
    let filter = image::imageops::FilterType::Lanczos3;
    let art = picture(name, |game| &game.cover)?.resize_to_fill(width, height, filter);
    Some(art.into_rgba8())
}

pub fn back(name: &str) -> Option<image::RgbaImage> {
    Some(picture(name, |game| &game.back)?.into_rgba8())
}

/// The logo without the empty space around it, as the host trims it.
pub fn logo(name: &str) -> Option<Art> {
    let art = picture(name, |game| &game.logo)?.into_rgba8();
    let seen = || art.enumerate_pixels().filter(|(.., pixel)| pixel[3] > 8);
    let (left, right) = (seen().map(|p| p.0).min()?, seen().map(|p| p.0).max()?);
    let (top, foot) = (seen().map(|p| p.1).min()?, seen().map(|p| p.1).max()?);
    let (width, height) = (right - left + 1, foot - top + 1);
    let art = image::imageops::crop_imm(&art, left, top, width, height).to_image();
    let handle = iced::widget::image::Handle::from_rgba(width, height, art.into_raw());
    Some(Art::Image(handle))
}
