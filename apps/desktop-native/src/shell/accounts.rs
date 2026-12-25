//! The accounts at the bar's start and the bell after them. Three accounts and more lie
//! on each other, the first one on top, until the pointer or the pad goes there. Where each
//! stands is `shell::bar`'s, what a press does `settings::accounts`'.
use super::bar;
use super::chrome::{Chrome, chrome_button, glyph};
use crate::app::{App, Message};
use crate::components::avatar;
use crate::i18n::tr;
use crate::state::stores::Status;
use crate::tokens;
use crate::ui;
use crate::views::library::lit;
use crate::views::settings::accounts::{self, ADD, CARD, Msg};
use iced::widget::{Space, button, container, mouse_area, row, stack, text};
use iced::{Element, Length, Padding};

/// Fainter while a window or a panel has the presses.
fn strength(app: &App) -> f32 {
    if bar::enabled(app) {
        1.
    } else {
        tokens::DISABLED
    }
}

/// A press on `content`, round like it.
fn round<'a>(
    app: &App,
    key: &str,
    name: String,
    content: Element<'a, Message>,
    press: bool,
) -> Element<'a, Message> {
    let enabled = press && bar::enabled(app);
    let press = enabled.then(|| accounts::press(key));
    let semantic = crate::accessibility::press(
        || crate::accessibility::Spec::button(&name, enabled),
        &press,
    );
    let control = button(content)
        .padding(0)
        .on_press_maybe(press)
        .style(|_, _| button::Style::default());
    let control = ui::motion::animate(
        control,
        ui::motion::Effect::Shaped(tokens::RADIUS_ROUND, false),
        lit(app, key),
        enabled,
        tokens::CHROME_HOVER,
    );
    mouse_area(ui::bound(
        key,
        crate::accessibility::control(control, semantic),
    ))
    .on_enter(Message::Hover(key.to_owned()))
    .on_exit(Message::Unhover(key.to_owned()))
    .into()
}

fn at<'a>(x: f32, content: Element<'a, Message>) -> Element<'a, Message> {
    container(content)
        .padding(Padding::ZERO.left(x))
        .center_y(tokens::WINDOW_CHROME_HEIGHT)
        .into()
}

pub fn view(app: &App) -> Element<'_, Message> {
    let p = tokens::DARK;
    let place = bar::accounts(app);
    // The bell is the last of them, and the whole reaches no further.
    let width = place.bell.0 + place.bell.1;
    let mut layers = stack![
        Space::new()
            .width(place.bell.0)
            .height(tokens::WINDOW_CHROME_HEIGHT)
    ];
    if let Some((x, _)) = place.add {
        layers = layers.push(at(x, add(app, place.avatars.is_empty(), place.open)));
    }
    let views = accounts::views(app);
    // The first account is drawn last, over the others.
    let strength = strength(app);
    for (i, (store, (x, _))) in place.avatars.iter().enumerate().rev() {
        let Some(view) = views.iter().find(|view| view.store == *store) else {
            continue;
        };
        let name = [
            view.store_name.as_str(),
            view.title.as_str(),
            if view.status == Status::NeedsSignIn {
                view.status.label()
            } else {
                view.problem.as_str()
            },
        ];
        let name: Vec<_> = name.into_iter().filter(|words| !words.is_empty()).collect();
        let shown = avatar::Shown {
            covered: i > 0 && place.open < 0.5,
            strength,
        };
        let picture = avatar::avatar(view, accounts::picture(app, store), shown, p);
        if place.open < 1. {
            layers = layers.push(at(*x - tokens::SEGMENT_GAP, avatar::edge(p)));
        }
        let key = format!("{CARD}{store}");
        let account = round(app, &key, name.join(" · "), picture, true);
        layers = layers.push(at(*x, account));
    }
    let known = mouse_area(layers)
        .on_enter(Message::Accounts(Msg::Over(true)))
        .on_exit(Message::Accounts(Msg::Over(false)));
    container(row![known, bell(app)])
        .width(width)
        .height(tokens::WINDOW_CHROME_HEIGHT)
        .into()
}

fn add<'a>(app: &App, nobody: bool, open: f32) -> Element<'a, Message> {
    let p = tokens::DARK;
    if !nobody {
        // It comes with the others while the stack opens.
        let plus = container(avatar::add(strength(app), p))
            .width(tokens::BAR_AVATAR * open)
            .clip(true);
        return round(app, ADD, tr("Add account").into(), plus.into(), true);
    }
    let known = accounts::known(app);
    let mut content = row![avatar::nobody(strength(app), p)]
        .spacing(tokens::SPACE_2)
        .align_y(iced::Alignment::Center);
    if known {
        let words = text(tr("Sign in"))
            .size(tokens::TYPE_14)
            .font(tokens::FONT_BOLD)
            .shaping(text::Shaping::Advanced)
            .wrapping(text::Wrapping::None)
            .color(p.fg.scale_alpha(strength(app)));
        content = content.push(container(words).padding(Padding::ZERO.right(tokens::SPACE_2)));
    }
    round(app, ADD, tr("Sign in").into(), content.into(), known)
}

fn bell<'a>(app: &App) -> Element<'a, Message> {
    let p = tokens::DARK;
    let free = app.route.modal.is_empty() || app.route.modal == "notifications";
    let strength = if free { 1. } else { tokens::DISABLED };
    let wide = bar::button(app);
    let icon = container(glyph("bell", tokens::TYPE_16, p.fg).opacity(strength))
        .center_x(wide)
        .center_y(tokens::CHROME_BUTTON);
    let edge = |room: f32| (room - tokens::TYPE_16) / 2.;
    let icon = ui::badge::on_icon(
        icon,
        app.needs_you,
        edge(wide),
        edge(tokens::CHROME_BUTTON),
        p,
    );
    let press = Message::Chrome(Chrome::Notifications);
    let bell = chrome_button(icon, free, false, press, lit(app, "chrome:notifications"));
    container(bell)
        .center_y(tokens::WINDOW_CHROME_HEIGHT)
        .width(Length::Shrink)
        .into()
}
