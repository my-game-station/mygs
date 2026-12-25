use super::*;
use crate::i18n::Language;
use crate::test_support::Stage;
use crate::views::settings::accounts::tests::sign_in;

const WIDTHS: [f32; 6] = [800., 900., 901., 1100., 1101., 1440.];

fn app(width: f32, language: Language, accounts: usize) -> App {
    let mut app = App::default();
    app.window_size = iced::Size::new(width, 620.);
    app.window = Some(iced::window::Id::unique());
    app.language = language;
    crate::i18n::open(language);
    sign_in(&mut app, accounts);
    app
}

fn place(app: &App, key: &str) -> iced::Rectangle {
    let mut stage = Stage::new(app.window_size);
    let found = stage.find(app.view_with_accessibility(true), key);
    found.unwrap_or_else(|| panic!("{key} is not drawn at {}", app.window_size.width))
}

/// Whatever is open, named or signed in, and in both languages.
#[test]
fn nothing_in_the_bar_overlaps() {
    for (width, accounts, language) in WIDTHS
        .into_iter()
        .flat_map(|width| [0, 1, 2, 3, 4].map(|n| (width, n)))
        .flat_map(|(width, n)| [Language::En, Language::Ar].map(|to| (width, n, to)))
    {
        let mut app = app(width, language, accounts);
        for (open, over) in [(1, 3), (3, 2), (4, 3), (2, 0)] {
            app.route.section = SECTIONS[open];
            let _ = app.update(Message::Input(InputMode::Mouse));
            let _ = app.update(Message::Accounts(
                crate::views::settings::accounts::Msg::Over(true),
            ));
            let _ = app.update(Message::Hover(SECTIONS[over].focus_key()));
            let tabs = bar::tabs(&app);
            let what = format!("{width} {accounts} {language:?} {open} {over}");
            let (x, wide) = bar::accounts(&app).bell;
            assert!(x + wide <= tabs.left, "{what}: the bell is on the tabs");
            let glyph = if tabs.glyphs {
                tokens::SPACE_2 + tokens::GLYPH_W
            } else {
                0.
            };
            let (last, wide) = tabs.spans[SECTIONS.len() - 1];
            let end = last + wide + tabs.gap + glyph;
            assert!(end <= width - 5. * bar::button(&app), "{what}: {end}");
        }
    }
    crate::i18n::open(Language::En);
}

#[test]
fn the_places_are_where_it_is_drawn() {
    for width in WIDTHS {
        for accounts in [0, 2, 3] {
            let app = app(width, Language::En, accounts);
            for item in app.items().0 {
                if item.group.as_deref() != Some("nav") {
                    continue;
                }
                let resting = item.key == crate::views::settings::accounts::ADD && accounts == 3;
                if resting {
                    continue;
                }
                let (at, rect) = (place(&app, &item.key), item.rect);
                let near = |a: f32, b: f32| (a - b).abs() <= 1.;
                assert!(
                    near(at.x, rect.left) && near(at.y, rect.top) && near(at.width, rect.width),
                    "{} at {width}: {at:?} {rect:?}",
                    item.key
                );
            }
            let bell = place(&app, "chrome:notifications");
            let middle = bell.x + bell.width / 2.;
            assert!((middle - bar::bell_center(&app)).abs() <= 1.);
        }
    }
}

/// The icon under the pointer stays there while its name comes, and nothing left of it moves.
#[test]
fn a_name_that_comes_moves_only_what_is_after_it() {
    let mut app = app(1440., Language::En, 1);
    let _ = app.update(Message::Input(InputMode::Mouse));
    let rest = bar::tabs(&app);
    assert_eq!(rest.names, [0., 1., 0., 0., 0.], "only the open one");
    for (i, section) in SECTIONS.iter().enumerate() {
        let _ = app.update(Message::Hover(section.focus_key()));
        let named = bar::tabs(&app);
        assert_eq!(named.names[i], 1.);
        assert_eq!(named.left, rest.left);
        for (at, was) in named.spans.iter().zip(rest.spans).take(i + 1) {
            assert_eq!(at.0, was.0, "{section:?}");
        }
    }
    // Another page moves none of the icons before it either.
    let _ = app.update(Message::Open(Section::Downloads));
    let _ = app.update(Message::Unhover(Section::Store.focus_key()));
    assert_eq!(bar::tabs(&app).left, rest.left);
}

#[test]
fn no_tab_moves_when_the_count_comes_grows_or_goes() {
    for width in [1440., 800.] {
        let mut app = app(width, Language::En, 0);
        let mut places = |count: usize| {
            app.downloads_active = count;
            SECTIONS.map(|section| place(&app, &section.focus_key()))
        };
        let none = places(0);
        for count in [1, 9, 10, 88, 0] {
            assert_eq!(places(count), none, "{count} at {width}");
        }
    }
}

#[test]
fn three_accounts_open_for_the_pad_and_push_the_bell() {
    let mut app = app(1440., Language::En, 3);
    let closed = bar::accounts(&app);
    assert_eq!((closed.avatars.len(), closed.open), (3, 0.));
    assert!(closed.add.is_none());
    app.input.mode = InputMode::Controller;
    app.focus.focus(Section::Settings.focus_key());
    let _ = app.update(Message::Navigate(InputMode::Controller, "left"));
    assert_eq!(app.focus.focused.as_deref(), Some("accounts:add"));
    let open = bar::accounts(&app);
    assert_eq!(open.open, 1.);
    assert!(open.add.is_some() && open.bell.0 > closed.bell.0);
    for store in ["accounts:card:c", "accounts:card:b", "accounts:card:a"] {
        let _ = app.update(Message::Navigate(InputMode::Controller, "left"));
        assert_eq!(app.focus.focused.as_deref(), Some(store));
    }
    // With an account everywhere there is no plus.
    sign_in(&mut app, 4);
    assert!(bar::accounts(&app).add.is_none());
    assert_eq!(bar::accounts(&app).avatars.len(), 4);
}
