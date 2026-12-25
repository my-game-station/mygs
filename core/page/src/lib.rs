//! The page vocabulary: what an extension (or a store) describes and the host serves.
//! Pure types and checks: no IO, no logging.

pub mod i18n;
pub mod model;
pub mod question;
pub mod reach;
pub mod revision;
pub mod standard;
pub mod validate;
pub mod value;

pub use model::*;

/// The page vocabulary version: 2 adds `reach`, locked rows and the settings page kind;
/// 3 adds questions.
/// Protocol 2 and 3 descriptions are vocabulary 1.
pub const VOCABULARY: u32 = 3;

/// Item kinds, as sent in the host's `hello`.
pub const ITEM_KINDS: [&str; 17] = [
    "switch",
    "choice",
    "multi",
    "slider",
    "number",
    "text",
    "secret",
    "path",
    "list",
    "colour",
    "range",
    "info",
    "button",
    "toggle_list",
    "rows",
    "cards",
    "progress",
];
/// Surfaces, as sent in the host's `hello`.
pub const SURFACES: [&str; 5] = ["hero", "panel", "menu", "banner", "overlay"];
