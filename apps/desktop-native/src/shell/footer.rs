//! The bar at the bottom: Refresh and the status line, the pad's button hints, the
//! pointer's shortcuts, the focused control's help line, and the MyGS logo at the end. It keeps
//! one height in every input mode.
use crate::app::{App, Message};
use crate::i18n;
use crate::input::InputMode;
use crate::shell::chrome::Chrome;
use crate::tokens::{self, Palette};
use crate::ui::hints;
use crate::views::library::lit;
use iced::widget::{Space, button, container, row, text};
use iced::{Background, Border, Element, Length};

pub(super) fn key_cap<'a>(label: &str, palette: Palette) -> Element<'a, Message> {
    container(
        text(label.to_owned())
            .size(tokens::TYPE_11)
            .line_height(iced::Pixels(tokens::CHROME_ICON))
            .shaping(iced::widget::text::Shaping::Advanced)
            .font(tokens::face(650))
            .color(palette.key),
    )
    .padding([0.0, tokens::CAP_PAD + tokens::LINE])
    .center_y(tokens::SWATCH)
    .center_x(if label.len() == 1 {
        Length::Fixed(tokens::NAV_ICON)
    } else {
        Length::Shrink
    })
    .style(move |_| container::Style {
        background: None,
        border: Border {
            radius: tokens::RADIUS_CONTROL.into(),
            color: palette.key_line,
            width: tokens::LINE,
        },
        ..Default::default()
    })
    .into()
}

fn shortcut<'a>(
    focused: bool,
    cap: &str,
    label: String,
    palette: Palette,
    message: Message,
) -> Element<'a, Message> {
    let press = Some(message);
    let semantic =
        crate::accessibility::press(|| crate::accessibility::Spec::button(&label, true), &press);
    let control = button(
        row![
            key_cap(cap, palette),
            text(label)
                .font(tokens::FONT_BOLD)
                .size(tokens::TYPE_11)
                .line_height(iced::Pixels(tokens::CHROME_ICON))
                .shaping(iced::widget::text::Shaping::Advanced)
                .color(palette.muted)
        ]
        .spacing(tokens::SPACE_2)
        .align_y(iced::Alignment::Center),
    )
    .padding([tokens::SPACE_2, tokens::NAV_INDICATOR])
    .on_press_maybe(press)
    .style(move |_, status| button::Style {
        background: (status == button::Status::Hovered)
            .then_some(Background::Color(palette.raised)),
        text_color: palette.fg,
        border: Border {
            radius: tokens::RADIUS_CONTROL.into(),
            ..Default::default()
        },
        ..Default::default()
    });
    crate::ui::bound(
        if cap == "/" {
            "footer:search"
        } else {
            "footer:shortcuts"
        },
        crate::accessibility::control(
            crate::ui::motion::animate(
                control,
                crate::ui::motion::Effect::Control,
                focused,
                true,
                palette.raised,
            ),
            semantic,
        ),
    )
}

pub fn view(app: &App) -> Element<'_, Message> {
    let palette = tokens::DARK;
    let language = app.language;
    let focused = hints::Focused {
        ready: app.load == crate::app::Load::Ready,
        game: app.focused_game,
        queued: crate::views::downloads::queued(app),
        panel: app.panel.is_some(),
        reset: crate::views::game::reset_key(app).is_some(),
        typing: app.typing.is_some(),
    };
    let line = row![refresh(app)]
        .spacing(tokens::FOOTER_GAP)
        .align_y(iced::Alignment::Center);
    let own = crate::views::store::hints(app);
    let own = own
        .into_iter()
        .filter(|_| app.input.mode == InputMode::Controller && app.typing.is_none());
    let mut line = hints::footer_hints(app.input.mode, &app.route, focused)
        .into_iter()
        .chain(own)
        .fold(line, |line, (controls, key)| {
            let glyph = |control: &hints::Control| hints::glyph(&app.family, *control, false);
            line.push(
                row![
                    row(controls.iter().map(glyph)).spacing(tokens::SPACE_1),
                    text(i18n::t(language, key))
                        .size(tokens::TYPE_11)
                        .line_height(iced::Pixels(tokens::CHROME_ICON))
                        .shaping(iced::widget::text::Shaping::Advanced)
                        .color(palette.hint),
                ]
                .spacing(tokens::SPACE_2)
                .align_y(iced::Alignment::Center),
            )
        });
    // Only what works here: a window or Notifications takes every press, and a click beside a
    // panel closes it.
    let free = app.route.modal.is_empty();
    let beside = app.panel.is_some() || app.game.variants_open;
    if free && !beside && app.input.mode != InputMode::Controller && app.route.on_shelf() {
        line = line.push(shortcut(
            crate::views::library::lit(app, "footer:search"),
            "/",
            i18n::t(language, "footer.search"),
            palette,
            Message::Navigate(InputMode::Keyboard, "search"),
        ));
    }
    if free && !(beside && app.input.mode == InputMode::Mouse) {
        let (cap, label) = hints::menu_shortcut(app.input.mode, &app.family);
        line = line.push(shortcut(
            crate::views::library::lit(app, "footer:shortcuts"),
            cap,
            i18n::t(language, label),
            palette,
            Message::Navigate(InputMode::Mouse, "app-menu"),
        ));
    }
    line = line
        .push(Space::new().width(Length::Fill))
        .push(crate::accessibility::status(
            text(app.help.clone())
                .size(tokens::TYPE_12)
                .color(palette.muted),
            || app.help.clone(),
        ))
        // The name of the app, and no button.
        .push(
            iced::widget::svg(crate::icons::wordmark())
                .width(tokens::BRAND_MARK)
                .height(tokens::BRAND_HEIGHT),
        );
    container(line)
        .padding([0., tokens::gutter(app.window_size.width)])
        .center_y(tokens::FOOTER_HEIGHT)
        .width(Length::Fill)
        .into()
}

/// Refresh and what goes on, in one place.
fn refresh(app: &App) -> Element<'_, Message> {
    let palette = tokens::DARK;
    let free = app.route.modal.is_empty();
    let status = if app.refreshing {
        i18n::t(app.language, "window.refreshing")
    } else {
        app.status_line()
    };
    let press = Message::Chrome(Chrome::Refresh);
    let icon: Element<'_, Message> = if app.refreshing {
        crate::ui::loading::spinner(tokens::CHROME_ICON, palette.muted, 0.)
    } else {
        let strength = if free { 1. } else { tokens::DISABLED };
        let icon = super::chrome::glyph("refresh-cw", tokens::CHROME_ICON, palette.fg);
        icon.opacity(strength).into()
    };
    let icon = container(icon)
        .center_x(tokens::SPACE_8)
        .center_y(tokens::SPACE_8);
    let refresh = super::chrome::chrome_button(
        icon.into(),
        free && !app.refreshing,
        false,
        press,
        lit(app, "chrome:refresh"),
    );
    if status.is_empty() {
        return refresh;
    }
    let warning = app
        .connection
        .as_ref()
        .is_some_and(|(_, online, _)| !*online);
    let online = !warning && !app.library.connected.is_empty();
    // A figure at the end outlives a long name before it.
    let (name, figure) = match status.rsplit_once(" · ") {
        Some((name, figure)) => (name.to_owned(), format!(" · {figure}")),
        None => (status, String::new()),
    };
    // Half of a small window is for the hints and the logo.
    let room = (app.window_size.width / 3.).min(tokens::BANNER_WIDTH);
    let ink = if online {
        palette.online
    } else if warning {
        palette.warn
    } else {
        tokens::OFFLINE
    };
    let dot = container(Space::new())
        .width(tokens::STATUS_SIZE)
        .height(tokens::STATUS_SIZE)
        .style(move |_| container::Style {
            background: Some(ink.into()),
            shadow: if online {
                tokens::STATUS_SHADOW
            } else {
                Default::default()
            },
            border: Border {
                radius: tokens::RADIUS_ROUND.into(),
                ..Default::default()
            },
            ..Default::default()
        });
    let words = container(crate::ui::motion::baseline(
        crate::ui::line::Line {
            kept: figure,
            font: tokens::face(400),
            size: tokens::TYPE_11,
            height: tokens::CHROME_ICON,
            ..crate::ui::line::Line::new(name)
        },
        tokens::LINE,
    ))
    .max_width(room)
    .width(Length::Shrink);
    let words = row![dot, words]
        .spacing(tokens::STATUS_GAP)
        .align_y(iced::Alignment::Center);
    let status = button(container(words).center_y(tokens::SPACE_8))
        .padding([0., tokens::QR_CELL])
        .on_press_maybe(free.then_some(Message::Chrome(Chrome::Notifications)))
        .style(move |_, s| button::Style {
            text_color: if warning {
                palette.warn
            } else if s == button::Status::Hovered {
                palette.fg
            } else {
                palette.muted
            },
            ..Default::default()
        });
    let status = crate::ui::motion::animate(
        status,
        crate::ui::motion::Effect::Chrome,
        lit(app, "chrome:status"),
        free,
        tokens::CHROME_HOVER,
    );
    row![refresh, crate::ui::bound("chrome:status", status)]
        .spacing(tokens::SPACE_1)
        .align_y(iced::Alignment::Center)
        .into()
}

/// The ground of the footer. It is a part of the page, which a panel frosts; the hints on it are
/// not.
pub fn veil<'a>() -> Element<'a, Message> {
    let edge = container(Space::new())
        .width(Length::Fill)
        .height(tokens::LINE)
        .style(|_| container::background(tokens::FOOTER_EDGE));
    container(edge)
        .width(Length::Fill)
        .height(tokens::FOOTER_HEIGHT)
        .style(|_| container::background(tokens::DARK.bg.scale_alpha(tokens::FOOTER_VEIL)))
        .into()
}
