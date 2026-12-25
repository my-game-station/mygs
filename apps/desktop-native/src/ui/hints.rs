//! Pad glyphs and the footer's hints: ports of `components/ControllerHint.svelte`,
//! `ui/HintBar.svelte` and the hint choice in `shell/AppFooter.svelte`.
use crate::i18n::tr;
use crate::input::InputMode;
use crate::state::navigation::Route;
use crate::tokens;
use iced::widget::{container, svg};
use iced::{Color, Element};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Confirm,
    Back,
    Search,
    More,
    PrevTab,
    NextTab,
    PrevSettings,
    NextSettings,
    Select,
}

/// The glyph set: PlayStation pads get theirs, every other pad the Xbox set.
pub fn playstation(family: &str) -> bool {
    family == "playstation"
}

/// The button's name, as the web app's tooltip gives it.
pub fn label(family: &str, control: Control) -> &'static str {
    let ps = playstation(family);
    match control {
        Control::Confirm if ps => tr("Cross"),
        Control::Back if ps => tr("Circle"),
        Control::Search if ps => tr("Triangle"),
        Control::More if ps => tr("Square"),
        Control::PrevTab if ps => "L1",
        Control::NextTab if ps => "R1",
        Control::PrevSettings if ps => "L2",
        Control::NextSettings if ps => "R2",
        Control::Select if ps => tr("Create"),
        Control::Select => tr("View"),
        Control::Confirm => "A",
        Control::Back => "B",
        Control::Search => "Y",
        Control::More => "X",
        Control::PrevTab => "LB",
        Control::NextTab => "RB",
        Control::PrevSettings => "LT",
        Control::NextSettings => "RT",
    }
}

macro_rules! prompts {
    ($($control:ident => $file:literal),* $(,)?) => {
        fn glyph_role(control: Control) -> &'static str {
            match control { $(Control::$control => $file,)* }
        }
        fn glyph_bytes(family: &str, control: Control) -> &'static [u8] {
            match (playstation(family), control) {
                $(
                    (false, Control::$control) => include_bytes!(concat!(
                        "../../assets/input-prompts/xbox-", $file, ".svg")),
                    (true, Control::$control) => include_bytes!(concat!(
                        "../../assets/input-prompts/playstation-", $file, ".svg")),
                )*
            }
        }
    };
}

prompts! {
    Confirm => "confirm",
    Back => "back",
    Search => "search",
    More => "more",
    PrevTab => "prevTab",
    NextTab => "nextTab",
    PrevSettings => "prevSettings",
    NextSettings => "nextSettings",
    Select => "select",
}

/// One pad glyph. Hidden, it keeps its space and draws nothing, so the bar never changes
/// under the pointer.
pub fn glyph<'a, M: 'a>(family: &str, control: Control, hidden: bool) -> Element<'a, M> {
    let platform = if playstation(family) {
        "playstation"
    } else {
        "xbox"
    };
    let role = glyph_role(control);
    let handle = crate::icons::optical(&format!("prompt/{platform}/{role}"))
        .unwrap_or_else(|| svg::Handle::from_memory(glyph_bytes(family, control)));
    container(super::motion::animate(
        svg(handle).width(tokens::GLYPH_W).height(tokens::GLYPH_H),
        super::motion::Effect::Hint(role),
        !hidden,
        false,
        Color::TRANSPARENT,
    ))
    .into()
}

/// What the footer asks besides the route.
#[derive(Clone, Copy, Debug, Default)]
pub struct Focused {
    /// The app has started: there are games to filter.
    pub ready: bool,
    /// A game on the shelf has focus.
    pub game: bool,
    /// A download that waits in this device's queue has focus.
    pub queued: bool,
    /// The game panel is open: only OK and Back act, and X on a changed row.
    pub panel: bool,
    /// A changed row of the game panel has focus, and X resets it.
    pub reset: bool,
    /// The keyboard over a text field has the pad.
    pub typing: bool,
}

/// The footer's pad hints for the screen, each its glyphs and its catalogue key (`AppFooter`).
/// Y (glyph "search") is the game menu, X (glyph "more") filters; each hint
/// shows only where its button acts. The pointer and the keyboard get no pad hints. Under an
/// open game panel, in the notifications and in a window only OK and Back act, but for X on a
/// changed row of the panel.
pub fn footer_hints(
    mode: InputMode,
    route: &Route,
    focused: Focused,
) -> Vec<(&'static [Control], &'static str)> {
    if mode != InputMode::Controller {
        return Vec::new();
    }
    if focused.typing {
        let keys: [(&'static [Control], _); 4] = [
            (&[Control::Confirm], "footer.type"),
            (&[Control::More], "footer.delete"),
            (&[Control::Search], "footer.space"),
            (&[Control::Back], "common.close"),
        ];
        return keys.to_vec();
    }
    let over = focused.panel || !route.modal.is_empty();
    let shelf = route.on_shelf() && focused.ready && !over;
    let all: [(bool, &[Control], _); 6] = [
        (true, &[Control::Confirm], "footer.ok"),
        (route.has_back(), &[Control::Back], "footer.back"),
        (
            focused.queued,
            &[Control::PrevSettings, Control::NextSettings],
            "footer.move",
        ),
        (
            !over && (route.selected.is_some() || (shelf && focused.game && !route.filters_open)),
            &[Control::Search],
            "footer.more",
        ),
        (shelf, &[Control::More], "footer.filters"),
        (focused.reset, &[Control::More], "footer.reset"),
    ];
    let shown = all.into_iter().filter(|(acts, ..)| *acts);
    shown.map(|(_, control, key)| (control, key)).collect()
}

/// The app menu shortcut's key cap and label key: Menu or Options on a pad, `?` otherwise.
pub fn menu_shortcut(mode: InputMode, family: &str) -> (&'static str, &'static str) {
    match mode {
        InputMode::Controller if playstation(family) => ("Options", "footer.appMenu"),
        InputMode::Controller => ("Menu", "footer.appMenu"),
        _ => ("?", "footer.shortcuts"),
    }
}

/// The app menu mixes keyboard caps with controller glyphs.
pub fn shortcut<'a, M: 'a>(
    (what, keys, pads): crate::state::dialogs::Shortcut,
    family: &str,
    p: tokens::Palette,
) -> Element<'a, M> {
    use iced::widget::{Space, row, text};
    use iced::{Alignment, Border, Length};
    let mut end = row![].spacing(tokens::SPACE_2).align_y(Alignment::Center);
    let cap = |key: &str| {
        container(
            text(key.to_owned())
                .size(tokens::TYPE_12)
                .font(tokens::FONT)
                .shaping(iced::widget::text::Shaping::Advanced)
                .color(p.typed),
        )
        .padding([0., tokens::CAP_PAD + tokens::LINE])
        .center_x(if key.chars().count() == 1 {
            Length::Fixed(tokens::KEY_SIZE)
        } else {
            Length::Shrink
        })
        .center_y(tokens::KEY_SIZE)
        .style(move |_| container::Style {
            border: Border {
                width: tokens::LINE,
                color: p.line,
                radius: tokens::RADIUS_CONTROL.into(),
            },
            ..Default::default()
        })
    };
    if let Some((first, last)) = keys.split_once(" / ") {
        end = end
            .push(cap(first))
            .push(text("/").size(tokens::TYPE_12).color(p.muted));
        if pads.is_empty() {
            end = end.push(cap(last));
        }
    } else if pads.is_empty() {
        end = end.push(cap(&keys));
    }
    for &pad in pads {
        end = end.push(glyph(family, pad, false));
    }
    let height = if pads.is_empty() {
        tokens::SHORTCUT_LINE
    } else {
        tokens::SHORTCUT_PAD_LINE
    };
    iced::widget::column![
        container(
            row![
                super::motion::baseline(
                    text(what)
                        .size(tokens::TYPE_12)
                        .shaping(iced::widget::text::Shaping::Advanced)
                        .color(p.muted),
                    tokens::LINE
                ),
                Space::new().width(Length::Fill),
                end
            ]
            .align_y(Alignment::Start)
        )
        .center_y(height - tokens::LINE),
        container(Space::new())
            .width(Length::Fill)
            .height(tokens::LINE)
            .style(move |_| container::Style {
                background: Some(p.line.into()),
                ..Default::default()
            })
    ]
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::navigation::Section;

    #[test]
    fn playstation_pads_get_their_glyphs_and_every_other_pad_the_xbox_set() {
        assert_eq!(label("playstation", Control::Confirm), "Cross");
        assert_eq!(label("generic", Control::Confirm), "A");
        assert_eq!(label("xbox", Control::NextTab), "RB");
        assert_ne!(
            glyph_bytes("playstation", Control::Back),
            glyph_bytes("xbox", Control::Back)
        );
        assert_eq!(
            glyph_bytes("generic", Control::Back),
            glyph_bytes("xbox", Control::Back)
        );
    }

    #[test]
    fn a_hidden_glyph_keeps_its_space() {
        let shown: Element<'static, ()> = glyph("xbox", Control::PrevTab, false);
        let hidden: Element<'static, ()> = glyph("xbox", Control::PrevTab, true);
        assert_eq!(
            crate::input::layout_boxes(shown),
            crate::input::layout_boxes(hidden)
        );
    }

    #[test]
    fn footer_hints_show_only_where_their_button_acts() {
        let hints = |route: &Route, focused| {
            let hints = footer_hints(InputMode::Controller, route, focused);
            let keys = hints.into_iter().map(|(_, key)| key);
            let named = |key: &&str| crate::i18n::t(Default::default(), key) != *key;
            keys.inspect(|key| assert!(named(key), "{key} has no words"))
                .collect::<Vec<_>>()
        };
        let ready = Focused {
            ready: true,
            ..Default::default()
        };
        let game = Focused {
            game: true,
            ..ready
        };
        let shelf = Route::default();
        assert!(footer_hints(InputMode::Mouse, &shelf, game).is_empty());
        assert_eq!(
            hints(&shelf, game),
            ["footer.ok", "footer.more", "footer.filters"],
            "B does nothing at the Library"
        );
        assert_eq!(
            hints(&shelf, ready),
            ["footer.ok", "footer.filters"],
            "no game focused: no game menu"
        );
        assert_eq!(hints(&shelf, Focused::default()), ["footer.ok"], "starting");
        let open = Route {
            filters_open: true,
            ..Route::default()
        };
        assert_eq!(
            hints(&open, game),
            ["footer.ok", "footer.back", "footer.filters"]
        );
        let mut downloads = Route::default();
        downloads.go(Section::Downloads);
        assert_eq!(hints(&downloads, ready), ["footer.ok", "footer.back"]);
        let queued = Focused {
            queued: true,
            ..ready
        };
        assert_eq!(
            hints(&downloads, queued),
            ["footer.ok", "footer.back", "footer.move"]
        );
        let game = Route {
            selected: Some("steam:620".into()),
            ..Route::default()
        };
        assert_eq!(
            hints(&game, ready),
            ["footer.ok", "footer.back", "footer.more"]
        );
        let panel = Focused {
            panel: true,
            ..ready
        };
        assert_eq!(
            hints(&game, panel),
            ["footer.ok", "footer.back"],
            "Y opened the panel and does nothing in it"
        );
        let changed = Focused {
            reset: true,
            ..panel
        };
        assert_eq!(
            hints(&game, changed),
            ["footer.ok", "footer.back", "footer.reset"]
        );
        let mut list = Route::default();
        list.open_modal("notifications", None);
        assert_eq!(hints(&list, ready), ["footer.ok", "footer.back"]);
        let typing = Focused {
            typing: true,
            ..ready
        };
        assert_eq!(
            hints(&shelf, typing),
            [
                "footer.type",
                "footer.delete",
                "footer.space",
                "common.close"
            ]
        );
    }

    #[test]
    fn the_app_menu_shortcut_names_the_pad_button() {
        assert_eq!(
            menu_shortcut(InputMode::Controller, "playstation"),
            ("Options", "footer.appMenu")
        );
        assert_eq!(
            menu_shortcut(InputMode::Controller, "xbox"),
            ("Menu", "footer.appMenu")
        );
        assert_eq!(
            menu_shortcut(InputMode::Keyboard, "xbox"),
            ("?", "footer.shortcuts")
        );
    }
}
