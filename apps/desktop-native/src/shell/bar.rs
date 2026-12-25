//! Where everything in the bar at the top stands, and how it moves. The view and the
//! pad's boxes read the same places. The tabs keep their left edge whatever is open or named,
//! so that no icon slips away from under the pointer.
use crate::app::App;
use crate::i18n::tr;
use crate::state::navigation::{SECTIONS, Section};
use crate::tokens;
use crate::ui;
use crate::views::settings::accounts;
use std::time::{Duration, Instant};

const TABS: usize = SECTIONS.len();

/// A width on its way between nothing (0) and all of it (1).
#[derive(Clone, Copy, Debug, Default)]
struct Grow {
    to: bool,
    from: f32,
    value: f32,
    since: Option<Instant>,
}
impl Grow {
    /// `now` is `None` where nothing moves: it is there at once.
    fn go(&mut self, to: bool, now: Option<Instant>) {
        if self.to != to {
            (self.to, self.from, self.since) = (to, self.value, now);
        }
        let end = f32::from(u8::from(self.to));
        let Some((since, now)) = self.since.zip(now) else {
            (self.value, self.since) = (end, None);
            return;
        };
        let t = now.saturating_duration_since(since).as_secs_f32() / TIME.as_secs_f32();
        if t >= 1. {
            (self.value, self.since) = (end, None);
        } else {
            self.value = self.from + (end - self.from) * (1. - (1. - t).powi(3));
        }
    }
}
const TIME: Duration = tokens::MOTION_PEER;

#[derive(Clone, Copy, Debug, Default)]
pub struct Motion {
    named: [Grow; TABS],
    accounts: Grow,
}
impl Motion {
    pub fn moving(&self) -> bool {
        self.accounts.since.is_some() || self.named.iter().any(|tab| tab.since.is_some())
    }
}

/// A tab says its name when it is open, focused or under the pointer.
fn named(app: &App, section: Section) -> bool {
    let key = section.focus_key();
    section == app.route.section
        || (enabled(app) && (app.input.hovering(&key) || app.shown_focus().as_ref() == Some(&key)))
}

/// Follows the page, the focus and the pointer; `now` is `None` in the tests.
pub fn sync(app: &mut App, now: Option<Instant>) {
    let now = now.filter(|_| !app.reduced_motion());
    let names = SECTIONS.map(|section| named(app, section));
    let open = accounts::spread(app);
    for (tab, named) in app.bar.named.iter_mut().zip(names) {
        tab.go(named, now);
    }
    app.bar.accounts.go(open, now);
}

/// The bar takes presses for the page: not under a window or beside a game's panel.
pub fn enabled(app: &App) -> bool {
    app.route.modal.is_empty() && app.panel.is_none() && !app.game.variants_open
}

/// A control's left edge and width.
pub type Span = (f32, f32);

pub struct Tabs {
    /// Where the row begins, with LB if there is room for it.
    pub left: f32,
    pub glyphs: bool,
    pub pad: f32,
    pub gap: f32,
    pub size: f32,
    /// Each tab, and how much of its name shows.
    pub spans: [Span; TABS],
    pub names: [f32; TABS],
}

pub fn compact(app: &App) -> bool {
    app.window_size.width <= tokens::NAV_BREAK
}

/// How wide a button of the bar is.
pub fn button(app: &App) -> f32 {
    if compact(app) {
        tokens::SPACE_10
    } else {
        tokens::CHROME_BUTTON
    }
}

/// The window's buttons at the end of the bar.
const BUTTONS: f32 = 5.;

pub fn tabs(app: &App) -> Tabs {
    let width = app.window_size.width;
    let compact = compact(app);
    let glyphs = width > tokens::NAV_NARROW;
    let (pad, gap, size) = if compact {
        (tokens::STATUS_GAP, 0., tokens::TYPE_14)
    } else {
        (tokens::FIELD_PAD, tokens::SPACE_1, tokens::TYPE_16)
    };
    let label = |section: &Section| {
        let words = section.title(app.language);
        let measured = ui::measure(&words, tokens::FONT_BOLD, size, 1., f32::INFINITY);
        measured.width.ceil() + tokens::BUTTON_GAP
    };
    let labels = SECTIONS.each_ref().map(label);
    let bare = tokens::NAV_ICON + 2. * pad;
    let glyph = if glyphs {
        tokens::GLYPH_W + tokens::SPACE_2
    } else {
        0.
    } + gap;
    let icons = bare * TABS as f32 + gap * (TABS - 1) as f32;
    let mut widest = labels;
    widest.sort_by(|a, b| b.total_cmp(a));
    // The middle of the window is the middle of the row with one name in it. Two names, the
    // open one and the one that is pointed at, must still end before the window's buttons.
    let left = (width - icons - widest[0]) / 2. - glyph;
    let whole = icons + widest[0] + widest[1] + 2. * glyph;
    let left = left.min(width - BUTTONS * button(app) - whole).round();
    let names = std::array::from_fn(|i| app.bar.named[i].value);
    let mut x = left + glyph;
    let spans = std::array::from_fn(|i| {
        let wide = (bare + labels[i] * app.bar.named[i].value).round();
        let span = (x, wide);
        x += wide + gap;
        span
    });
    Tabs {
        left,
        glyphs,
        pad,
        gap,
        size,
        spans,
        names,
    }
}

/// The accounts at the bar's start and the bell after them.
pub struct Accounts {
    /// The stores that are signed in, by their place.
    pub avatars: Vec<(String, Span)>,
    /// Plus, or Log in while nobody is.
    pub add: Option<Span>,
    /// How far the stack is open; two accounts or fewer are no stack.
    pub open: f32,
    pub bell: Span,
}

pub fn accounts(app: &App) -> Accounts {
    let compact = compact(app);
    let start = if compact {
        tokens::SPACE_2
    } else {
        tokens::SPACE_4
    };
    let gap = if compact {
        tokens::SPACE_1
    } else {
        tokens::SPACE_2
    };
    let whole = tokens::BAR_AVATAR + gap;
    let stores = accounts::signed_in(app);
    let open = if accounts::stacked(stores.len()) {
        app.bar.accounts.value
    } else {
        1.
    };
    let step = tokens::BAR_PEEK + (whole - tokens::BAR_PEEK) * open;
    let place = |i: usize| (start + step * i as f32).round();
    let count = stores.len();
    let avatars = stores.into_iter().enumerate();
    let avatars: Vec<_> = avatars
        .map(|(i, store)| (store, (place(i), tokens::BAR_AVATAR)))
        .collect();
    let mut end = avatars.last().map_or(start, |(_, (x, wide))| x + wide);
    let add = if count == 0 {
        let words = ui::measure(
            tr("Sign in"),
            tokens::FONT_BOLD,
            tokens::TYPE_14,
            1.,
            f32::INFINITY,
        );
        let wide = if accounts::known(app) {
            tokens::BAR_AVATAR + tokens::SPACE_2 + words.width.ceil() + tokens::SPACE_2
        } else {
            tokens::BAR_AVATAR
        };
        Some((start, wide))
    } else {
        (accounts::more(app) && open > 0.)
            .then_some((end + gap, tokens::BAR_AVATAR))
            .map(|(x, wide)| (x - (1. - open) * whole, wide))
    };
    if let Some((x, wide)) = add {
        end = end.max(x + wide);
    }
    Accounts {
        avatars,
        add,
        open,
        bell: ((end + tokens::SPACE_1).round(), button(app)),
    }
}

/// The middle of the bell, where banners come from.
pub fn bell_center(app: &App) -> f32 {
    let (x, wide) = accounts(app).bell;
    x + wide / 2.
}
