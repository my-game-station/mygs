//! Every design token of the desktop app, ported once from the retired web app's
//! `style.css`. No other module writes a raw size or colour:
//! `tests/tokens.rs` fails on one (design.md sections 8 and 9).
use iced::{Color, Font, Shadow, Vector, font};
use std::time::Duration;

/// The colours of one theme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub bg: Color,
    pub surface: Color,
    pub raised: Color,
    pub line: Color,
    pub fg: Color,
    pub muted: Color,
    pub accent: Color,
    pub accent_soft: Color,
    /// A row's state tag, on the tint of the accent.
    pub tag: Color,
    pub danger: Color,
    /// The ground of a destructive choice, under white ink.
    pub danger_fill: Color,
    pub ok: Color,
    pub warn: Color,
    pub info: Color,
    pub on_accent: Color,
    /// The heart on a favourite's cover.
    pub favorite: Color,
    pub qr_ink: Color,
    /// The words beside the footer's buttons, and in an empty text box.
    pub hint: Color,
    pub placeholder: Color,
    pub loading: Color,
    /// A drawn key: its letter and its edge; and a value typed by hand.
    pub key: Color,
    pub key_line: Color,
    pub typed: Color,
    pub back: Color,
    /// An icon button that is on.
    pub chosen: Color,
    pub online: Color,
    /// The empty part of a bar, and a line that parts two things.
    pub track: Color,
    pub hairline: Color,
    pub empty: Color,
    pub empty_line: Color,
    /// A destructive button on a page: its ground, under the pointer, its words and edge.
    pub danger_button: [Color; 4],
    /// Platinum, gold, silver and bronze.
    pub tiers: [Color; 4],
}

/// The fixed background of the launcher under every page.
pub const GROUND: Color = hex(0x060818);
/// Its colour fields: the centre in parts of the width and the height, the reach in parts of the
/// width, and the alpha in the middle.
pub const GROUND_FIELDS: [([f32; 4], Color); 5] = [
    ([0.12, 0.18, 0.62, 0.9], hex(0x1d3c9e)),
    ([0.82, 0.10, 0.52, 0.8], hex(0x5e2ca8)),
    ([0.22, 1.00, 0.58, 0.75], hex(0x0a6f7e)),
    ([0.95, 0.90, 0.48, 0.6], hex(0x9c2a66)),
    ([0.55, 0.52, 0.40, 0.5], hex(0x27226a)),
];
/// A field's alpha from its centre to its edge, in even steps.
pub const GROUND_FALLOFF: [f32; 5] = [1., 0.8, 0.45, 0.16, 0.];
pub const GRAIN_SIZE: usize = 64;
pub const GRAIN_ALPHA: u32 = 7;
/// The launcher shows it whole. Here grey words lie on it everywhere, and at more than this
/// they cannot be read in its teal corner.
pub const GROUND_STRENGTH: f32 = 0.75;
/// What Settings covers of that again, down to the launcher's 0.6.
pub const GROUND_CALM: f32 = 1. - 0.6 / GROUND_STRENGTH;
/// The dark behind the top bar: over a game's picture, and its part of that on the ground.
pub const BAR_BAND: f32 = 150.;
pub const BAR_BAND_ALPHA: f32 = 0.55;
pub const BAR_BAND_GROUND: f32 = 0.4;
/// A game's picture over the page's colour, and that colour over the picture: from the top to
/// the bottom, and from the side where words start. The launcher's 0.8 is too bright here:
/// the Library has words all over it.
pub const ART_STRENGTH: f32 = 0.41;
pub const ART_DOWN: [f32; 3] = [0.2, 0.55, 0.95];
pub const ART_SIDE: f32 = 0.7;
/// The page's colour over the ground, under the footer's small words.
pub const FOOTER_VEIL: f32 = 0.45;

const fn hex(value: u32) -> Color {
    Color::from_rgb8((value >> 16) as u8, (value >> 8) as u8, value as u8)
}
const fn hexa(value: u32) -> Color {
    Color::from_rgba8(
        (value >> 24) as u8,
        (value >> 16) as u8,
        (value >> 8) as u8,
        (value & 0xff) as f32 / 255.0,
    )
}

/// The launcher's colours (assets/theme.json), and the few it has no use for.
pub const DARK: Palette = Palette {
    bg: hex(0x151a21),
    surface: hex(0x1b222c),
    raised: hex(0x242c38),
    line: hex(0x303a48),
    fg: hex(0xf3f6fa),
    muted: hex(0xa2adbd),
    accent: hex(0x4c8dff),
    accent_soft: hex(0x223959),
    danger: hex(0xf5a5a5),
    danger_fill: hex(0xb4443f),
    ok: hex(0x7fd6a4),
    warn: hex(0xf2c46d),
    info: hex(0xa8ccff),
    on_accent: hex(0x0b1220),
    favorite: hex(0xff4d5e),
    qr_ink: hex(0x1d2633),
    hint: hex(0x8695aa),
    placeholder: hex(0x8793a6),
    loading: hex(0x9eafc5),
    key: hex(0xbcc8d9),
    key_line: hex(0x3a4658),
    typed: hex(0xcad9ee),
    tag: hex(0xb9d3ff),
    back: hex(0xa3b2c6),
    chosen: hex(0x8ab6ff),
    online: hex(0x7fd7b0),
    hairline: hexa(0xffffff12),
    empty: hexa(0x1a222c66),
    empty_line: hexa(0xffffff07),
    tiers: [hex(0xcfe3ff), hex(0xe6c36a), hex(0xc3cbd6), hex(0xc98a5a)],
    danger_button: [hex(0x442a33), hex(0x55353f), hex(0xffc0c0), hex(0x70404b)],
    track: hexa(0xffffff1f),
};

pub const MOTION_GLIDE: Duration = Duration::from_millis(1000);
/// A cover's progress glides from one 5 s Library read to the next.
pub const COVER_GLIDE: Duration = Duration::from_millis(5000);
/// `.cover.clock`: the art outside the sweep is `grayscale(1) brightness(.45)`; a paused or
/// failed sweep is `brightness(.7)`.
pub const SWEEP_GREY: f32 = 0.45;
pub const SWEEP_HELD: f32 = 0.7;
/// `.cover-bar`'s track along the top edge of an updating cover.
pub const COVER_TRACK: Color = hexa(0xffffff26);
/// `.cover.clock::after`: clear to 60%, then this at the bottom.
pub const CLOCK_SHADE: Color = hexa(0x000000aa);
/// `.cover.busy::after`: top, 40% and bottom.
pub const BUSY_SHADE: [Color; 3] = [hexa(0x00000088), hexa(0x00000033), hexa(0x000000bb)];
/// The clock badge's `text-shadow`, drawn as a dark copy one pixel under the text.
pub const BADGE_TEXT_SHADOW: Color = hexa(0x000000cc);
/// `GameTitle` on the game page: the logo box is 120 px tall and up to half the hero wide.
pub const HERO_LOGO_HEIGHT: f32 = 120.0;
pub const HERO_LOGO_WIDTH: f32 = 600.0;
/// `.hero-download`'s maximum width.
pub const HERO_DOWNLOAD_WIDTH: f32 = 520.0;
/// `.detail-cover`: `box-shadow: 0 18px 32px #0005`, `border: 1px solid #ffffff17`.
pub const DETAIL_COVER_SHADOW: Color = hexa(0x00000055);
pub const DETAIL_COVER_EDGE: Color = hexa(0xffffff17);
pub const DETAIL_COVER_DROP: f32 = 18.0;
/// Library.svelte `.cover.playing::before`: a 3 px ring in the Playing green with a
/// `0 0 18px` glow at 0x66 alpha, breathing down to 0.35 like the recording light.
pub const PLAYING_RING: f32 = 3.;
pub const PLAYING_GLOW: f32 = 18.;
pub const PLAYING_GLOW_ALPHA: f32 = 0.4;
pub const PLAYING_DIM: f32 = 0.35;
pub const PRESS_SCALE: f32 = 0.98;
pub const DISABLED: f32 = 0.42;
pub const TITLE_HEIGHT: f32 = 1.12;
pub const SECTION_HEIGHT: f32 = 22.;
/// Type scale (design.md section 8), in logical pixels.
pub const TYPE_28: f32 = 28.0; // page title
pub const TYPE_20: f32 = 20.0; // selected item title
pub const TYPE_16: f32 = 16.0; // screen title
pub const TYPE_14: f32 = 14.0; // row
pub const TYPE_12: f32 = 12.0; // caption
pub const TYPE_11: f32 = 11.0; // hint
/// The join pick's two digits only.
pub const TYPE_MATCH: f32 = 40.0;

pub const RADIUS_CARD: f32 = 16.0;
pub const RADIUS_CONTROL: f32 = 10.0;
pub const RADIUS_ROUND: f32 = 999.0;
/// The corner of a cover or another picture: a share of its short side.
pub const ART_SHARE: f32 = 0.08;
pub fn art_corner(width: f32, height: f32) -> f32 {
    width.min(height) * ART_SHARE
}

/// 4 px spacing grid.
pub const SPACE_1: f32 = 4.0;
pub const SPACE_2: f32 = 8.0;
pub const SPACE_3: f32 = 12.0;
pub const SPACE_4: f32 = 16.0;
pub const SPACE_5: f32 = 20.0;
pub const SPACE_6: f32 = 24.0;
pub const SPACE_8: f32 = 32.0;
pub const SPACE_10: f32 = 40.0;
pub const SPACE_12: f32 = 48.0;

/// The one bar at the top: accounts, bell, tabs and the window's buttons.
pub const WINDOW_CHROME_HEIGHT: f32 = 64.0;
/// A button of that bar.
pub const CHROME_BUTTON: f32 = 44.0;
/// A hairline: borders.
pub const LINE: f32 = 1.0;
pub const NAV_INDICATOR: f32 = 3.0;
/// The banner column (`.banner-stack`, `min(380px, ...)`).
pub const BANNER_WIDTH: f32 = 380.0;
/// The Notifications column (`.notification-panel`: 400 px) and a card's picture
/// (`.n-cover`: 44 by 66, square in a stack's head).
pub const NOTIFICATION_PANEL_WIDTH: f32 = 400.0;
pub const NOTIFICATION_THUMB_WIDTH: f32 = 44.0;
pub const NOTIFICATION_THUMB_HEIGHT: f32 = 66.0;
/// The window edge that resizes an undecorated window.
pub const RESIZE_EDGE: f32 = 5.0;
/// A Library tile (`.game-grid`: `minmax(210px, 1fr)`, gap 28 by 22) and its 7:10 cover.
pub const TILE_WIDTH: f32 = 210.0;
pub const TILE_ASPECT: f32 = 0.70;
pub const TILE_COVER_HEIGHT: f32 = TILE_WIDTH / TILE_ASPECT;
pub const GRID_GAP_X: f32 = 20.0;
pub const GRID_GAP_Y: f32 = 28.0;
/// The Shelf row's gap (`.layout-shelf .game-grid`, 20 px).
pub const SHELF_GAP: f32 = SPACE_5;
/// The search field (`.inline-search`: 200 px, 360 px open).
pub const SEARCH_WIDTH: f32 = 200.0;
pub const SEARCH_WIDTH_OPEN: f32 = 360.0;
/// The shelf hero's text column (`.shelf-hero`, `max-width: 720px`).
pub const SHELF_HERO_WIDTH: f32 = 720.0;
/// The game panel over the page (`.game-panel`: `min(720px, 100vw - 24px)`).
pub const GAME_PANEL_WIDTH: f32 = 720.0;
/// Settings' home column (`.home-body`: 800 px), the category rail beside a page (202 px),
/// the context pane (280 px) and a text field at a row's end.
pub const SETTINGS_HOME_WIDTH: f32 = 800.0;
pub const SETTINGS_RAIL_WIDTH: f32 = 202.0;
pub const CONTEXT_PANE_WIDTH: f32 = 280.0;
pub const TEXT_FIELD_WIDTH: f32 = 240.0;
pub const CHOICE_MAX: f32 = 420.;
pub const PAGE_MAX_INSET: f32 = 90.;
pub const DIALOG_WIDTH: f32 = 480.0;
/// Add game, for its pictures.
pub const DIALOG_WIDE: f32 = 640.0;
/// A pairing dialog's button: half the card's content less the gap, one or two to a row.
pub const PAIR_BUTTON_WIDTH: f32 = (DIALOG_WIDTH - 2. * DIALOG_PAD - SPACE_3) / 2.;
/// A Devices page button: one width for every one.
pub const PAGE_BUTTON_WIDTH: f32 = 140.0;
/// The first open: its lists, a page of commands, the two panels of its last page;
/// its buttons, one in a card and one in a row; a store's card and mark, a command's name, a code
/// and the logo.
pub const SETUP_WIDTH: f32 = 520.0;
pub const SETUP_WIDE: f32 = 760.0;
pub const SETUP_PANELS: f32 = 900.0;
pub const SETUP_BUTTON: f32 = 150.0;
pub const SETUP_SMALL: f32 = 120.0;
pub const SETUP_PAIR: f32 = 104.0;
pub const SETUP_STORE: f32 = 200.0;
pub const SETUP_MARK: f32 = 52.0;
pub const SETUP_LABEL: f32 = 84.0;
pub const SETUP_CODE: f32 = 92.0;
pub const SETUP_LOGO: f32 = 143.0;
/// Its covers: the front one and the room of all three, then how the two behind it differ: how far
/// out and down, their size, their turn in degrees and their light.
pub const SETUP_COVER: f32 = 190.0;
pub const SETUP_COVER_HEIGHT: f32 = 272.0;
pub const SETUP_FAN: f32 = 290.0;
pub const SETUP_BEHIND_OUT: f32 = 92.0;
pub const SETUP_BEHIND_DROP: f32 = 14.0;
pub const SETUP_BEHIND: f32 = 0.88;
pub const SETUP_BEHIND_TURN: f32 = 12.0;
pub const SETUP_BEHIND_LIGHT: f32 = 0.62;
pub const SETUP_COVER_SHADOW: Color = hexa(0x000000aa);
/// What stands around a list of games on it, and a window that is too low for large codes.
pub const SETUP_AROUND: f32 = 260.0;
pub const SETUP_LOW: f32 = 700.0;
/// The box of a row that can be ticked.
pub const CHECK: f32 = 22.0;
pub const CHECK_RADIUS: f32 = 6.0;
/// The approver's three number circles and the requester's one.
pub const MATCH_CIRCLE: f32 = 88.0;
pub const MATCH_CIRCLE_SHOWN: f32 = 120.0;
/// A focused number circle grows more than a control: it is the whole choice.
pub const MATCH_GROW: f32 = 1.08;
/// The picture of an account on Settings › Accounts.
pub const AVATAR: f32 = 64.0;
/// The sign-in dialog's step box keeps one height through its steps (`.sign-in-step`: 296 px),
/// its picture box (`.sign-in-visual`: 96 px) and a QR code's cell (`qrImage` cell 6).
pub const SIGN_IN_STEP_HEIGHT: f32 = 296.0;
pub const SIGN_IN_VISUAL: f32 = 96.0;
pub const QR_CELL: f32 = 6.0;
/// A play record screenshot in the strip (`.play-shots img`: 96 px high).
pub const SHOT_HEIGHT: f32 = SPACE_12 * 2.0;
/// One segment of the launch step bar (`.play-steps span`: `--space-6` by 4 px).
pub const STEP_WIDTH: f32 = SPACE_6;
pub const STEP_HEIGHT: f32 = SPACE_1;
/// A launch step still to come: the words' colour, see-through, as on the TV and the phone
/// (`assets/theme.json`, launch.step_ahead_alpha).
pub const STEP_AHEAD: f32 = 0.4;
/// The status line's room under Play: the bar and two lines, kept so nothing moves.
pub const PLAY_STATUS_HEIGHT: f32 = SPACE_10;
/// A play record or panel row (`Row`: 58 px).
pub const ROW_HEIGHT: f32 = 58.;
/// A row so narrow that its value is under its name.
pub const ROW_FOLDED: f32 = 83.;
/// What a row's arrow has empty beside its ink, alone and in the ground of a stepper's.
pub const ARROW_BLANK: f32 = 5.;
pub const STEP_BLANK: f32 = 11.;
/// A nav icon's box: the web app's 20 px Lucide icons.
pub const ICON: f32 = TYPE_20;
/// A thin progress bar (`.ui-progress`, 4 px) and a download row's or gauge's bar (6 px).
pub const PROGRESS_HEIGHT: f32 = SPACE_1;
pub const JOB_BAR_HEIGHT: f32 = 6.0;
/// The piece that runs along a bar without a value, as a share of the track, and how many even
/// pieces stand there with reduced motion.
pub const PROGRESS_PIECE: f32 = 0.3;
pub const PROGRESS_STILL: usize = 8;
/// A download row (`.job-row`: 144 px high) and its flush 2:3 cover.
pub const JOB_ROW_HEIGHT: f32 = 144.0;
/// The card about a new version of MyGS above them, and the app's icon in it.
pub const UPDATE_HEIGHT: f32 = 160.;
pub const UPDATE_ICON: f32 = 64.;
pub const JOB_COVER_WIDTH: f32 = JOB_ROW_HEIGHT * 2.0 / 3.0;
/// A download row's buttons share one width so the columns line up (112 px, 44 px icon only).
pub const JOB_BUTTON_WIDTH: f32 = 112.0;
pub const JOB_ICON_BUTTON_WIDTH: f32 = 44.0;
/// The cards of the Devices page's grid, at the least. A card keeps one height whatever its lines
/// say.
pub const DEVICE_CARD_WIDTH: f32 = 280.0;
/// A card of the Devices page, and how wide the drawing on it is.
pub const DEVICE_SHELF: f32 = 216.0;
pub const DEVICE_ART: f32 = 176.0;
pub const STATUS_DOT: f32 = 10.0;
pub const DEVICE_CARD_HEIGHT: f32 = 128.0;
/// `DeviceIcon` sizes: this host's card and an info page's.
pub const DEVICE_ICON_HOST: f32 = 56.0;
pub const DEVICE_ICON_INFO: f32 = 64.0;
/// A metric tile on this host's info page.
pub const METRIC_TILE_HEIGHT: f32 = 112.0;
/// An extension Store tile: at least this wide; its icon; and the details' logo box.
pub const ENTRY_WIDTH: f32 = 320.0;
pub const ENTRY_ICON: f32 = 56.0;
pub const ENTRY_LOGO: iced::Size = iced::Size::new(360.0, 200.0);
/// The Store's covers are at least so wide; the platforms' chips, the large picture on its
/// front, a game's cover and logo on its page, and a recomp's card there.
pub const STORE_COVER: f32 = 150.0;
pub const CHIP_HEIGHT: f32 = 36.0;
/// The front's large buttons, and the drawing behind their words; under the width the words are small.
pub const STORE_CATEGORY: f32 = 104.0;
pub const CATEGORY_WIDE: f32 = 180.0;
pub const CATEGORY_ICON: f32 = 34.0;
pub const CATEGORY_GHOST: f32 = 92.0;
/// Each category's two colours: games, recomps, emulators, extensions, mods.
pub const CATEGORIES: [[Color; 2]; 5] = [
    [hex(0x2459c9), hex(0x1a3f97)],
    [hex(0x0f7f7a), hex(0x0b5560)],
    [hex(0x7a3fc0), hex(0x512a8c)],
    [hex(0xb0503a), hex(0x7c3050)],
    [hex(0xa8741c), hex(0x6d4213)],
];
/// A platform's drawing, its ground on a cover, and how high that is.
pub const PLATFORM_MARK: f32 = 20.0;
pub const PLATFORM_HEIGHT: f32 = 32.0;
pub const PLATFORM_LARGE: f32 = 84.0;
/// An add-on's own picture where it is see-through, a category's drawing on its empty page, and a line to
/// a category.
pub const STORE_MARK: f32 = 72.0;
pub const EMBLEM: f32 = 128.0;
pub const WAY_HEIGHT: f32 = 76.0;
/// A recomp's own page: its icon, how wide its text may be, how high a game's pictures are, and
/// how far one press reads on.
pub const RECOMP_ICON: f32 = 104.0;
pub const STORE_TEXT: f32 = 860.0;
pub const STORE_PICTURE: f32 = 150.0;
pub const READING_STEP: f32 = 160.0;
/// What floats over a page: the round buttons and the open search.
pub const FLOAT: Color = hexa(0xffffff1c);
pub const FLOAT_EDGE: Color = hexa(0xffffff30);
pub const PLATFORM_GROUND: Color = hexa(0x0b1017d9);
/// A wide picture is kept at this size.
pub const STORE_WIDE: iced::Size = iced::Size::new(1600.0, 900.0);
pub const STORE_SEARCH: f32 = 640.0;
pub const STORE_LOGO: iced::Size = iced::Size::new(340.0, 96.0);
pub const RECOMP_HEIGHT: f32 = 156.0;
/// An add-on's card in a list, whose picture is as wide as it is high; its ground and the picture's.
pub const ADD_ON_HEIGHT: f32 = 104.0;
pub const ADD_ON_GROUND: Color = hexa(0xffffff0f);
pub const ADD_ON_PICTURE: Color = hexa(0xffffff14);
/// A row on Settings › Sources: the name, who signs it and its state.
pub const SOURCE_ROW_HEIGHT: f32 = 78.0;
/// The switch track (`.ui-switch`: 44 by 26, an 18 px knob).
pub const SWITCH_WIDTH: f32 = 44.0;
pub const SWITCH_HEIGHT: f32 = 26.;
pub const SWITCH_KNOB: f32 = 18.0;
/// A status pill's dot.
pub const DOT: f32 = SPACE_2;

/// DeviceIcon.svelte gradient stops, outline and glyph in device type order.
pub const DEVICE_TINTS: [[Color; 4]; 6] = [
    [hex(0x2b405f), hex(0x1e2b3e), hex(0x345079), hex(0xaac9f8)],
    [hex(0x2b515f), hex(0x1e353e), hex(0x346779), hex(0xaae3f8)],
    [hex(0x2b5c5f), hex(0x1e3b3e), hex(0x347579), hex(0xaaf3f8)],
    [hex(0x3e2b5f), hex(0x2a1e3e), hex(0x4d3479), hex(0xc7aaf8)],
    [hex(0x5f2b43), hex(0x3e1e2d), hex(0x793454), hex(0xf8aace)],
    [hex(0x2b485f), hex(0x1e303e), hex(0x345b79), hex(0xaad6f8)],
];
pub const DEVICE_ANGLE: f32 = 150.;

/// Mirrors `src/lib/motion.ts`.
pub const MOTION_MICRO: Duration = Duration::from_millis(120);
pub const MOTION_PEER: Duration = Duration::from_millis(220);
pub const MOTION_DRILL: Duration = Duration::from_millis(260);

/// Focus: grow, glow and tint, never a ring.
pub const FOCUS_GROW: f32 = 1.02;
/// The accent over a focused row, control or option. The launcher screens 0.3 over it, which iced
/// cannot; laid over like this, more would hide the grey words of a row.
pub const FOCUS_TINT: Color = hexa(0x4c8dff47);
/// The same under the pointer, weaker: a row that it is over is not one that has focus.
pub const HOVER_TINT: Color = hexa(0x4c8dff1f);
/// The same over a ground that is the accent itself, where the accent would not show.
pub const FOCUS_ON_ACCENT: Color = hexa(0xffffff4d);
/// Under a focused tab or tool of the bars.
pub const PLATE: Color = hexa(0xffffff2e);
/// iced draws a shadow at half its strength where it starts: 0.35 there.
pub const PLATE_SHADOW: Shadow = Shadow {
    color: hexa(0x000000b3),
    offset: Vector::new(0., 3.),
    blur_radius: 10.,
};
/// An open list of choices: the page under it and its lit line.
pub const CHOICE_BACKDROP: Color = hexa(0x151a2166);
pub const CHOICE_FOCUS: Color = hexa(0x4c8dff4d);
/// The page under a panel or the notifications: how far it is blurred, in parts of its width, and
/// the page's colour over it. The second is for reduced motion, which has no blur.
pub const FROST_BLUR: f32 = 0.0135;
pub const FROST_DIM: f32 = 0.5;
pub const DIM_ALONE: f32 = 0.72;
/// The page under a window, which is not blurred.
pub const SCRIM: Color = hexa(0x000000b8);
/// The edge of a side panel, in the colour of its words.
pub const PANEL_EDGE: f32 = 0.12;
/// Around a notification that waits for an answer.
pub const NEEDS_YOU_EDGE: f32 = 1.5;
/// A cover with its name.
pub const COVER_GROW: f32 = 1.02;
/// The launcher's lift of a cover or a card: the shadow and the halo as they are at full focus.
/// The sizes are of the card's own, at the start and at the end.
pub const LIFT_SHADOW_BLUR: f32 = 44.;
pub const LIFT_SHADOW_DROP: f32 = 30.;
pub const LIFT_SHADOW_ALPHA: f32 = 0.78;
pub const LIFT_SHADOW_WIDTH: [f32; 2] = [0.84, 0.7];
pub const LIFT_SHADOW_HEIGHT: [f32; 2] = [0.92, 1.04];
pub const LIFT_GLOW: Color = hex(0xdbe9ff);
pub const LIFT_GLOW_BLUR: f32 = 28.;
pub const LIFT_GLOW_ALPHA: f32 = 0.5;
pub const LIFT_GLOW_SCALE: f32 = 1.06;
pub const LIFT_SHEEN_ALPHA: f32 = 0.14;
pub const LIFT_SHEEN_END: f32 = 0.55;
/// What a row that scrolls leaves free above and below for them.
pub const LIFT_ROOM: [f32; 2] = [40., 112.];

/// "Nunito Sans Variable" at weight 450 in the web app; bundled as static faces
/// (`assets/fonts`, made by `tools/fonts.py`), the 450 face named Regular.
pub const FONT: Font = Font::with_name("Nunito Sans");
pub const FONT_SEMIBOLD: Font = Font {
    weight: font::Weight::Semibold,
    ..FONT
};
pub const FONT_BOLD: Font = Font {
    weight: font::Weight::Bold,
    ..FONT
};
/// Static instances for weights iced cannot select individually.
pub fn face(weight: u16) -> Font {
    match weight {
        600 => FONT_SEMIBOLD,
        700 => FONT_BOLD,
        400 => Font::with_name("Nunito Sans 400"),
        500 => Font::with_name("Nunito Sans 500"),
        650 => Font::with_name("Nunito Sans 650"),
        750 => Font::with_name("Nunito Sans 750"),
        780 => Font::with_name("Nunito Sans 780"),
        800 => Font::with_name("Nunito Sans 800"),
        _ => FONT,
    }
}
/// Titles: `DISPLAY` from 28 px, `TITLE` from 16 px. `BUTTON` is for buttons, and Nunito Sans
/// has everything else.
pub const DISPLAY: Font = Font {
    weight: font::Weight::Black,
    ..Font::with_name("MyGS Display")
};
/// For words with letters that MyGS Display does not have (`ui::display`).
pub const DISPLAY_BOLD: Font = Font {
    weight: font::Weight::Bold,
    ..DISPLAY
};
pub const TITLE: Font = Font {
    weight: font::Weight::Bold,
    ..Font::with_name("MyGS Title")
};
/// The words on a button, under 16 px.
pub const BUTTON: Font = Font {
    weight: font::Weight::Bold,
    ..Font::with_name("MyGS Text")
};
pub const TITLE_SEMIBOLD: Font = Font {
    weight: font::Weight::Semibold,
    ..TITLE
};
pub const ITEM_NORMAL_LINE: f32 = 27.;
pub const TITLE_NORMAL_LINE: f32 = 38.;
pub const SECTION_BADGE_HEIGHT: f32 = SECTION_HEIGHT + SPACE_1;
pub const RAIL_SELECTED: Color = hex(0xc0d7f7);
pub const FONT_FILES: [&[u8]; 15] = [
    include_bytes!("../../../assets/fonts/res/font/mygs_text_bold.ttf"),
    include_bytes!("../../../assets/fonts/res/font/mygs_display_heavy.ttf"),
    include_bytes!("../../../assets/fonts/res/font/mygs_display_bold.ttf"),
    include_bytes!("../../../assets/fonts/res/font/mygs_title_bold.ttf"),
    include_bytes!("../../../assets/fonts/res/font/mygs_title_semibold.ttf"),
    include_bytes!("../assets/fonts/NunitoSans-Caption.ttf"),
    include_bytes!("../assets/fonts/NunitoSans-400.ttf"),
    include_bytes!("../assets/fonts/NunitoSans-500.ttf"),
    include_bytes!("../assets/fonts/NunitoSans-650.ttf"),
    include_bytes!("../assets/fonts/NunitoSans-750.ttf"),
    include_bytes!("../assets/fonts/NunitoSans-780.ttf"),
    include_bytes!("../assets/fonts/NunitoSans-800.ttf"),
    include_bytes!("../assets/fonts/NunitoSans-Regular.ttf"),
    include_bytes!("../assets/fonts/NunitoSans-SemiBold.ttf"),
    include_bytes!("../assets/fonts/NunitoSans-Bold.ttf"),
];

/// The iced theme of the palette, so built-in widgets start from the same colours.
pub fn theme() -> iced::Theme {
    let p = DARK;
    iced::Theme::custom(
        "MyGS",
        iced::theme::Palette {
            background: p.bg,
            text: p.fg,
            primary: p.accent,
            success: p.ok,
            warning: p.warn,
            danger: p.danger_fill,
        },
    )
}

/// A notification's tone (`--tone`): accent, warning or danger.
pub fn tone(severity: crate::state::banners::Severity, palette: Palette) -> Color {
    use crate::state::banners::Severity;
    match severity {
        Severity::Info => palette.accent,
        Severity::Warning => palette.warn,
        Severity::Error => palette.danger,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ink` as it is seen on `ground`, which itself lies on `below`: WCAG's contrast.
    fn contrast(ink: Color, ground: Color, below: Color) -> f32 {
        let over = |top: Color, low: Color| Color {
            r: top.r * top.a + low.r * (1. - top.a),
            g: top.g * top.a + low.g * (1. - top.a),
            b: top.b * top.a + low.b * (1. - top.a),
            a: 1.,
        };
        let ground = over(ground, below);
        let light = |c: Color| c.relative_luminance() + 0.05;
        let (a, b) = (light(over(ink, ground)), light(ground));
        a.max(b) / a.min(b)
    }

    /// `assets/theme.json` holds MyGS Launcher's look. What the desktop takes from it unchanged
    /// has the same numbers here; names that it does not know are the launcher's own.
    #[test]
    fn the_launchers_numbers_are_ours() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/theme.json");
        let theme: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let value = |name: &str| match &theme["values"][name]["value"] {
            serde_json::Value::Null => panic!("{name} is not in theme.json"),
            value => value.clone(),
        };
        let hex = |c: Color| {
            let [r, g, b, _] = c.into_rgba8();
            format!("#{r:02X}{g:02X}{b:02X}")
        };
        let p = DARK;
        for (name, ours) in [
            ("color.background", p.bg),
            ("color.surface", p.surface),
            ("color.raised", p.raised),
            ("color.line", p.line),
            ("color.foreground", p.fg),
            ("color.muted", p.muted),
            ("color.accent", p.accent),
            ("color.accent_soft", p.accent_soft),
            ("color.danger", p.danger),
            ("color.danger_fill", p.danger_fill),
            ("color.scrim", SCRIM),
            ("color.ok", p.ok),
            ("color.warn", p.warn),
            ("color.on_accent", p.on_accent),
            ("color.favorite", p.favorite),
            ("ground.color", GROUND),
            ("glow.ink", LIFT_GLOW),
        ] {
            assert_eq!(value(name), hex(ours), "{name}");
        }
        // The fills of a window's buttons, as `ui/button.rs` picks them.
        for (name, fill, ink) in [
            ("rest", p.raised, p.fg),
            ("danger_rest", p.raised, p.danger),
            ("focused", p.accent, p.on_accent),
            ("danger_focused", p.danger_fill, Color::WHITE),
        ] {
            let theirs = value(&format!("window_button.{name}"));
            assert_eq!(theirs["fill"], hex(fill), "{name}");
            assert_eq!(theirs["ink"], hex(ink), "{name}");
        }
        let same = |name: &str, theirs: &serde_json::Value, ours: f32| {
            let theirs = theirs.as_f64().unwrap_or_else(|| panic!("{name}")) as f32;
            // A colour's alpha is kept in steps of 1/255.
            assert!(
                (theirs - ours).abs() < 0.0025,
                "{name}: {theirs}, not {ours}"
            );
        };
        let fields = ["blue", "violet", "teal", "magenta", "indigo"];
        for (name, (place, color)) in fields.into_iter().zip(GROUND_FIELDS) {
            let theirs = value(&format!("ground.field.{name}"));
            assert_eq!(theirs["color"], hex(color), "{name}");
            for (part, ours) in ["x", "y", "radius", "strength"].into_iter().zip(place) {
                same(&format!("{name}.{part}"), &theirs[part], ours);
            }
        }
        for (name, ours) in [
            ("ground.falloff", &GROUND_FALLOFF[..]),
            ("ground.falloff_at", &[0., 0.25, 0.5, 0.75, 1.]),
            ("art.scrim_down", &ART_DOWN),
        ] {
            let theirs = value(name);
            assert_eq!(theirs.as_array().unwrap().len(), ours.len(), "{name}");
            for (i, ours) in ours.iter().enumerate() {
                same(name, &theirs[i], *ours);
            }
        }
        for (name, ours) in [
            ("ground.grain_size_px", GRAIN_SIZE as f32),
            ("ground.grain_alpha_max", GRAIN_ALPHA as f32),
            (
                "ground.settings_strength",
                GROUND_STRENGTH * (1. - GROUND_CALM),
            ),
            ("ground.bar_band_strength", BAR_BAND_GROUND),
            ("lift.shadow_blur_dp", LIFT_SHADOW_BLUR),
            ("lift.shadow_drop_dp", LIFT_SHADOW_DROP),
            ("lift.shadow_alpha", LIFT_SHADOW_ALPHA),
            ("lift.shadow_height_rest", LIFT_SHADOW_HEIGHT[0]),
            ("lift.shadow_height_full", LIFT_SHADOW_HEIGHT[1]),
            ("lift.shadow_width_rest", LIFT_SHADOW_WIDTH[0]),
            ("lift.shadow_width_full", LIFT_SHADOW_WIDTH[1]),
            ("lift.glow_blur_dp", LIFT_GLOW_BLUR),
            ("lift.glow_alpha", LIFT_GLOW_ALPHA),
            ("lift.glow_scale", LIFT_GLOW_SCALE),
            ("lift.sheen_alpha", LIFT_SHEEN_ALPHA),
            ("lift.sheen_end", LIFT_SHEEN_END),
            ("lift.room_above_dp", LIFT_ROOM[0]),
            ("lift.room_below_dp", LIFT_ROOM[1]),
            ("frost.dim", FROST_DIM),
            ("frost.dim_without_blur", DIM_ALONE),
            ("panel.edge_alpha", PANEL_EDGE),
            ("notice.needs_you_edge_dp", NEEDS_YOU_EDGE),
            ("window.dim", SCRIM.a),
            ("bar.tab_pill_alpha", TAB_PILL.a),
            ("bar.plate_alpha", PLATE.a),
            ("bar.plate_shadow_blur_dp", PLATE_SHADOW.blur_radius),
            ("bar.plate_shadow_drop_dp", PLATE_SHADOW.offset.y),
            // iced starts a shadow at half its strength.
            ("bar.plate_shadow_edge_alpha", PLATE_SHADOW.color.a / 2.),
            ("art.scrim_side", ART_SIDE),
            ("art.bar_band_dp", BAR_BAND),
            ("art.bar_band_alpha", BAR_BAND_ALPHA),
            ("corner.art_share", ART_SHARE),
        ] {
            same(name, &value(name), ours);
        }
        for (name, ours) in [
            ("corner.control", RADIUS_CONTROL),
            ("corner.panel", RADIUS_CARD),
        ] {
            same(name, &value(name)["desktop"], ours);
        }
        // Box blurs one after the other are a Gaussian: the variances add up.
        let frost = |name: &str| value(&format!("frost.{name}")).as_f64().unwrap() as f32;
        let side = 2. * frost("box_radius_px") + 1.;
        let sigma = (frost("box_passes") * (side * side - 1.) / 12.).sqrt();
        let theirs = sigma / frost("copy_width_px");
        assert!((theirs - FROST_BLUR).abs() < 0.0002, "frost: {theirs}");
    }

    #[test]
    fn a_pictures_corner_follows_its_short_side() {
        assert_eq!(art_corner(200., 300.), 16.);
        assert_eq!(art_corner(300., 200.), 16.);
    }

    #[test]
    fn words_and_icons_can_be_read() {
        let mut faint = vec![];
        let p = DARK;
        let mut check = |what: &str, ink, ground, below, least: f32| {
            let has = contrast(ink, ground, below);
            if has < least {
                faint.push(format!("{what}: {has:.2} of {least}"));
            }
        };
        for (place, ground) in [("page", p.bg), ("card", p.surface), ("raised", p.raised)] {
            for (name, ink) in [
                ("words", p.fg),
                ("muted", p.muted),
                ("danger", p.danger),
                ("ok", p.ok),
                ("warn", p.warn),
                ("info", p.info),
                ("placeholder", p.placeholder),
                ("hint", p.hint),
                ("loading", p.loading),
                ("key", p.key),
                ("typed", p.typed),
                ("back", p.back),
            ] {
                check(&format!("{name} on the {place}"), ink, ground, ground, 4.5);
            }
            for (name, ink) in [("ok", p.ok), ("warn", p.warn), ("muted", p.muted)] {
                let pill = ink.scale_alpha(0.14);
                check(
                    &format!("{name} pill on the {place}"),
                    ink,
                    pill,
                    ground,
                    4.5,
                );
            }
            let tag = p.accent.scale_alpha(0.14);
            check(&format!("tag on the {place}"), p.tag, tag, ground, 4.5);
        }
        check("accent words", p.accent, p.surface, p.surface, 4.5);
        for (what, tint) in [("pointer", HOVER_TINT), ("focus", FOCUS_TINT)] {
            check(
                &format!("grey words of a row under the {what}"),
                p.muted,
                tint,
                p.surface,
                4.5,
            );
        }
        check("words on the accent", p.on_accent, p.accent, p.accent, 4.5);
        check(
            "words on the focused accent",
            p.on_accent,
            FOCUS_ON_ACCENT,
            p.accent,
            4.5,
        );
        check(
            "words on red",
            Color::WHITE,
            p.danger_fill,
            p.danger_fill,
            4.5,
        );
        check("rail", p.info, p.accent_soft, p.accent_soft, 4.5);
        check(
            "icon that is on",
            p.chosen,
            p.accent_soft,
            p.accent_soft,
            3.,
        );
        check("online dot", p.online, p.bg, p.bg, 3.);
        for tier in p.tiers {
            check("trophy", tier, p.surface, p.surface, 3.);
        }
        let [ground, hover, ink, _] = p.danger_button;
        check("danger answer at rest", p.danger, p.raised, p.raised, 4.5);
        for (place, below) in [("page", p.bg), ("card", p.surface), ("raised", p.raised)] {
            check(
                &format!("danger button on the {place}"),
                ink,
                ground,
                below,
                4.5,
            );
            let what = format!("danger button on the {place}, pointer");
            check(&what, ink, hover, below, 4.5);
        }
        // What lies on a cover can be read over the lightest art.
        let white = Color::WHITE;
        for ink in [DARK.fg, DARK.ok] {
            assert!(contrast(ink, TAG_BG, white) >= 4.5);
        }
        assert!(faint.is_empty(), "too faint:\n{}", faint.join("\n"));
    }

    #[test]
    fn weights_have_distinct_faces() {
        let weights = [400, 450, 500, 600, 650, 700, 750, 780, 800];
        // And the caption's face, and the five of titles and buttons.
        assert_eq!(weights.len() + 6, FONT_FILES.len());
        for (i, w) in weights.iter().enumerate() {
            assert!(!weights[..i].iter().any(|other| face(*other) == face(*w)));
        }
    }
}

pub const DIALOG_PAD: f32 = 37.;
pub const DIALOG_GAP: f32 = 26.;
pub const BUTTON_PAD: f32 = 17.;
pub const BUTTON_GAP: f32 = 9.;
pub const BUTTON_ICON: f32 = 17.;
pub const BUTTON_HEIGHT: f32 = 44.;
pub const PRIMARY_HOVER: Color = hex(0x669dff);
pub const SECONDARY_HOVER: Color = hex(0x303b4b);
pub const SECONDARY_BORDER: Color = hexa(0xffffff09);
pub const ROW_CONTROL: f32 = 180.;
pub const SQUARE_CARD: f32 = 160.;
pub const SHORTCUT_LINE: f32 = 45.;
pub const SHORTCUT_PAD_LINE: f32 = 53.;
pub const GLYPH_W: f32 = 34.;
pub const GLYPH_H: f32 = 30.;
pub const KEY_SIZE: f32 = 22.;
/// `.cover.offline > img`: brightness(0.6) over the grey cover.
pub const COVER_OFFLINE_SHADE: Color = hexa(0x00000066);
/// Tile.svelte `.dimmed`: saturate(0.08) contrast(0.7) brightness(0.62) is 0.434x + 0.093.
pub const COVER_DIM_SHADE: Color = hexa(0x2a2a2a91);
/// Library.svelte `.card-heart`: a filled 18 px heart with `drop-shadow(0 1px 3px #000a)`.
pub const CARD_HEART: f32 = 18.;
pub const CARD_HEART_SHADOW: Color = hexa(0x000000aa);
pub const FALLBACK_FG: Color = hex(0xd7e3f3);
pub const FALLBACK_START: Color = hex(0x344967);
pub const FALLBACK_END: Color = hex(0x1b2634);
pub const FIELD_HEIGHT: f32 = 38.;
pub const FIELD_PAD: f32 = 13.;
/// Above and below 14 px words in a plain text box, which makes it 30.8 high.
pub const INPUT_PAD: f32 = 6.3;
pub const ARROW_WIDTH: f32 = 28.;
pub const SEGMENT_GAP: f32 = 2.;
pub const SEGMENTS_WIDTH: f32 = 260.;
pub const SWATCH: f32 = 18.;
pub fn swatch(value: &str) -> Option<Color> {
    let digits = value.strip_prefix('#')?;
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok().map(hex)
}
pub const TAG_BG: Color = hexa(0x0d1117c2);
/// Behind the marks of two or more stores on a cover: the background at 0.55, as on the phone.
pub const MARKS_BG: Color = hexa(0x151a218c);
pub const TAG_EDGE: Color = hexa(0xffffff38);
pub const TAG_SHADOW: Shadow = Shadow {
    offset: Vector::new(0., 1.),
    blur_radius: 4.,
    color: hexa(0x00000066),
};
pub const COVER_START: Color = hex(0x273447);
pub const COVER_END: Color = hex(0x18232f);
/// The grounds of a tool's cover, start and end.
pub const PROTON_COVER: [Color; 2] = [hex(0x3b2a6b), hex(0x151028)];
pub const UMU_COVER: [Color; 2] = [hex(0x0f5a56), hex(0x08201f)];
pub const RUNTIME_COVER: [Color; 2] = [hex(0x1f4a78), hex(0x0b1a2c)];
pub const ICON_START: Color = hex(0x18345a);
pub const ICON_END: Color = hex(0x101c32);
pub const FALLBACK_GAP: f32 = 25.;
pub const GRID_SCROLLBAR: f32 = 20.;
/// The bar of a scroll area, as iced draws it.
pub const SCROLLBAR: f32 = 10.;
/// The room at both sides of a page.
pub fn gutter(width: f32) -> f32 {
    ((width - GRID_SCROLLBAR) * 0.02).max(SPACE_6)
}
pub fn grid(width: f32) -> (usize, f32, f32) {
    let outer = width - GRID_SCROLLBAR;
    let inset = gutter(width);
    let content = outer - inset * 2.;
    let cols = 3 + [760., 1000., 1250., 1500.]
        .iter()
        .filter(|&&v| content >= v)
        .count();
    (
        cols,
        ((content - GRID_GAP_X * (cols - 1) as f32) / cols as f32).max(1.),
        inset,
    )
}
#[test]
fn responsive_grid_breakpoints() {
    for (width, n) in [(700., 3), (900., 4), (1280., 5), (1400., 6), (1800., 7)] {
        let (cols, w, inset) = grid(width);
        assert_eq!(cols, n);
        assert!(
            (inset * 2. + w * n as f32 + (n - 1) as f32 * GRID_GAP_X + GRID_SCROLLBAR - width)
                .abs()
                < 0.001
        );
    }
}
/// Behind the open tab.
pub const TAB_PILL: Color = hexa(0xffffff26);
pub const NAV_ICON: f32 = 19.;
/// The tabs, the accounts and the window's buttons stand closer up to this window, so that
/// nothing overlaps; up to the next one LB and RB are left out as well.
pub const NAV_BREAK: f32 = 1100.;
pub const NAV_NARROW: f32 = 900.;
/// An account in the bar, and how far one peeks out from under the one before it.
pub const BAR_AVATAR: f32 = 34.;
pub const BAR_PEEK: f32 = 12.;
pub const BAR_BADGE: f32 = 16.;
pub const CHROME_HOVER: Color = hexa(0xffffff0c);
pub const CLOSE_HOVER: Color = hex(0xb63242);
pub const BRAND_MARK: f32 = 89.;
pub const BRAND_HEIGHT: f32 = 40.;
pub const CHROME_ICON: f32 = 15.;
pub const UTILITY_GAP: f32 = 10.;
pub const FOOTER_HEIGHT: f32 = 42.;
pub const FOOTER_GAP: f32 = 23.;
pub const FOOTER_EDGE: Color = hexa(0xffffff06);
pub const CAP_PAD: f32 = 5.;
pub const STATUS_GAP: f32 = 7.;

/// Grid top after the header: content padding 32, header 76, gap 30,
/// grid padding 5, less the native header's reserved height.
pub const GRID_TOP: f32 = 32. + 76. + 30. + 5. - HEADER_HEIGHT;

pub const HEADER_HEIGHT: f32 = SPACE_8 + 76.;
pub const EMPTY_MIN: f32 = 360.;
pub const EMPTY_ICON: f32 = 42.;
pub const ERROR_EDGE: Color = hex(0x725047);
pub const ERROR_BG: Color = hex(0x362a29);
pub const ERROR_INK: Color = hex(0xedb69c);
pub const SECTION_COUNT: Color = hexa(0xffffff14);

/// Premultiplied sRGB mix, including a translucent second colour.
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let (x, y) = (a.a * t, b.a * (1. - t));
    let alpha = x + y;
    if alpha == 0. {
        return Color::TRANSPARENT;
    }
    Color::from_rgba(
        (a.r * x + b.r * y) / alpha,
        (a.g * x + b.g * y) / alpha,
        (a.b * x + b.b * y) / alpha,
        alpha,
    )
}
pub const TOOL_SIZE: f32 = 46.;
pub const PROGRESS_CARD_MIN: f32 = 176.;

pub const OFFLINE: Color = hex(0x6c788b);

pub const FIELD_LINE: f32 = 19.;
pub const CATEGORY_HEIGHT: f32 = 82.;
pub const CATEGORY_GAP: f32 = 9.;
pub const CATEGORY_PAD: f32 = 22.;
pub const HOME_SEARCH_GAP: f32 = 28.;
pub const SUBPAGE_INK: Color = hex(0xc4cdd9);
pub const VERSION_READ_ONLY: f32 = 65.;
pub const VERSION_ACTION: f32 = 66.;
pub const VERSION_PROGRESS: f32 = 81.;
pub const SUBPAGE_ICON: f32 = 18.;
pub const HOME_CARD_INSET: f32 = SPACE_1;
pub const HOME_HEADER_LINE: f32 = 1.2;
pub const SOURCE_SHADOW_PAD: f32 = 6.;
pub const STATUS_SIZE: f32 = 6.;
pub const STATUS_SHADOW: Shadow = Shadow {
    color: hexa(0x7fd7b033),
    offset: Vector::ZERO,
    blur_radius: 9.,
};
pub const CAPTION_FONT: Font = Font::with_name("Nunito Sans Caption");
pub const TEXT_ACTION: Color = hex(0x9ec2ff);
pub const TEXT_ACTION_HOVER: Color = hex(0xd0e2ff);
pub const BUTTON_LARGE_HEIGHT: f32 = 49.;
pub const BUTTON_LARGE_PAD: f32 = 26.;
pub const TEXT_ACTION_HEIGHT: f32 = 36.;
pub const BUTTON_PLAIN_HEIGHT: f32 = SPACE_6;
pub const BUTTON_PLAIN_PAD: f32 = 6.;
