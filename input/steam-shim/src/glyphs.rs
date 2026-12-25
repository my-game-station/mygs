//! MyGS's button icons and names for Steam Input origins. The table is written by
//! `tools/steam-input-glyphs/render.py`; the icons ship in `<runtime>/native/glyphs/<family>/`,
//! beside the stand-in's `sdk64`.

use std::path::{Path, PathBuf};

/// `ESteamInputGlyphSize`: 32, 128 and 256 px.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlyphSize {
    Small,
    Medium,
    Large,
}

/// Steam's base style: a clear button with light detail over a soft halo, a light button with
/// dark detail, or a dark button with light detail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlyphBase {
    Knockout,
    Light,
    Dark,
}

/// How PlayStation and Xbox face buttons are painted. Switch faces are always neutral.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaceColor {
    Neutral,
    Color,
    Solid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlyphStyle {
    pub base: GlyphBase,
    pub face: FaceColor,
}

impl GlyphStyle {
    /// The legacy and Xbox-origin calls take no style: dark buttons with coloured faces.
    pub const LEGACY: Self = Self {
        base: GlyphBase::Dark,
        face: FaceColor::Color,
    };

    /// `ESteamInputGlyphStyle`: Knockout 0, Light 1, Dark 2, then NeutralColorABXY 0x10 and
    /// SolidABXY 0x20. Faces are coloured unless neutral is asked for.
    pub fn from_flags(flags: u32) -> Self {
        let base = match flags & 0xf {
            1 => GlyphBase::Light,
            2 => GlyphBase::Dark,
            _ => GlyphBase::Knockout,
        };
        let face = if flags & 0x10 != 0 {
            FaceColor::Neutral
        } else if flags & 0x20 != 0 {
            FaceColor::Solid
        } else {
            FaceColor::Color
        };
        Self { base, face }
    }
}

/// `origin<TAB>family<TAB>name<TAB>color|-` lines; `color` marks a face drawn in colour.
const TABLE: &str = include_str!("../../../assets/steam-input-glyphs/origins.tsv");

struct Entry {
    family: &'static str,
    name: &'static str,
    coloured: bool,
}

fn entry(origin: u32) -> Option<Entry> {
    TABLE.lines().find_map(|line| {
        let mut cols = line.split('\t');
        let o = cols.next()?.parse::<u32>().ok()?;
        (o == origin).then_some(())?;
        Some(Entry {
            family: cols.next()?,
            name: cols.next()?,
            coloured: cols.next()? == "color",
        })
    })
}

/// The PNG for `origin` beside the stand-in at `own` (`<runtime>/native/sdk64/steamclient.so`).
pub fn glyph_file(own: &Path, origin: u32, size: GlyphSize, style: GlyphStyle) -> Option<PathBuf> {
    let e = entry(origin)?;
    let native = own.parent()?.parent()?;
    let px = match size {
        GlyphSize::Small => 32,
        GlyphSize::Medium => 128,
        GlyphSize::Large => 256,
    };
    let base = match style.base {
        GlyphBase::Knockout => "knockout",
        GlyphBase::Light => "light",
        GlyphBase::Dark => "dark",
    };
    let face = match style.face {
        _ if !e.coloured => "",
        FaceColor::Neutral => "",
        FaceColor::Color => "-color",
        FaceColor::Solid => "-solid",
    };
    let family = e.family;
    Some(native.join(format!("glyphs/{family}/{origin}-{base}{face}-{px}.png")))
}

/// The installed PNG, or none when the origin is not drawn or its file is missing.
pub fn glyph_path(origin: u32, size: GlyphSize, style: GlyphStyle) -> Option<PathBuf> {
    glyph_file(&crate::forward::own_path()?, origin, size, style).filter(|p| p.is_file())
}

/// The button's name as printed on the pad; empty for an origin MyGS does not draw.
pub fn origin_name(origin: u32) -> &'static str {
    entry(origin).map_or("", |e| e.name)
}

#[cfg(test)]
#[path = "glyphs_tests.rs"]
mod tests;
