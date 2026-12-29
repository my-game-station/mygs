use super::*;
use crate::i18n::{t, tr_with};
use iced::widget::column;

pub(super) const RENAME_DEVICE: &str = "devices:rename";
pub(super) const ADD: &str = "devices:add";
pub(super) const RENAME_GROUP: &str = "devices:rename-group";
pub(super) const LEAVE: &str = "devices:leave";
pub(super) const RECOVER: &str = "devices:recover";
/// A Nearby row's button: `devices:near:<id>`.
pub(super) const NEAR: &str = "devices:near:";
/// The line that says this device is in no group.
pub(super) const NOT_IN_GROUP: f32 = tokens::SECTION_HEIGHT;
/// A Nearby row: the page button with room above and below.
pub(super) const NEAR_ROW: f32 = tokens::BUTTON_HEIGHT + 2. * tokens::SPACE_2;

/// Renaming this device or its group, and leaving it.
pub(super) const MORE: &str = "devices:more";

/// The header's buttons and how wide each is: Add device in a group, and More.
pub(super) fn headers(app: &App) -> Vec<(&'static str, f32)> {
    if !app.library.local_available {
        return Vec::new();
    }
    let add = t(app.language, "join.addDevice");
    let add = ui::button::width(&add, true, Look::Primary).ceil();
    let add = app.devices.group.group.is_some().then_some((ADD, add));
    add.into_iter().chain([(MORE, tokens::SPACE_10)]).collect()
}

/// "<name> group · N devices"
pub(super) fn group_words(name: &str, count: usize) -> String {
    crate::i18n::count_with(
        count,
        "{name} group · 1 device",
        "{name} group · {n} devices",
        &[("name", &name)],
    )
}

fn button<'a>(
    app: &App,
    key: &str,
    label: String,
    look: Look,
    width: f32,
    p: Palette,
) -> Element<'a, Message> {
    hot(
        ui::button::sized(
            label,
            None,
            look,
            lit(app, key),
            p,
            Some(press(key)),
            Some(width),
        ),
        key,
    )
}

/// A Nearby row's button. While its device is asked it says so and takes no press.
pub(crate) fn near_button<'a>(
    app: &App,
    key: &str,
    label: String,
    look: Look,
    width: f32,
    p: Palette,
) -> Element<'a, Message> {
    if !asking(app, key) {
        return button(app, key, label, look, width, p);
    }
    let wait = ui::loading::waiting(crate::i18n::tr("Asking").into(), p);
    let wait = container(wait)
        .center_x(width)
        .center_y(tokens::BUTTON_HEIGHT);
    let wait = crate::accessibility::status(wait, || crate::i18n::tr("Asking").to_owned());
    hot(wait, key)
}

/// This device first, then the others of its group.
pub(super) fn shelved(app: &App, all: &[Device]) -> Vec<Device> {
    let (local, members) = devices::device_sections(all);
    let members = app.devices.group.group.is_some().then_some(members);
    local
        .into_iter()
        .chain(members.into_iter().flatten())
        .collect()
}

/// Every controller, and under them this device and its group, each on a card that flies.
pub(super) fn list_view<'a>(app: &'a App, all: &[Device], p: Palette) -> Element<'a, Message> {
    let language = app.language;
    let g = &app.devices.group;
    let actions = headers(app).into_iter().map(|(key, width)| {
        if key == MORE {
            let more = ui::button::icon("ellipsis", false, lit(app, key), p, press(key));
            return hot(more, key);
        }
        let label = t(language, "join.addDevice");
        let (on, press) = (lit(app, key), Some(press(key)));
        let add = ui::button::sized(
            label,
            Some("plus"),
            Look::Primary,
            on,
            p,
            press,
            Some(width),
        );
        hot(add, key)
    });
    let actions = row(actions)
        .spacing(tokens::SPACE_2)
        .height(tokens::BUTTON_HEIGHT)
        .align_y(iced::Alignment::Center);
    let head = ui::page::header(app.route.section.title(language), actions.into());
    let section = |title: String, content: Element<'a, Message>| -> Element<'a, Message> {
        column![ui::page::section_header(title, None, None, p), content]
            .spacing(tokens::SPACE_3)
            .into()
    };
    let (joined, pads) = controllers::shelf(app, p);
    let mut page: Vec<Element<'a, Message>> = joined.into_iter().collect();
    page.push(section(t(language, "nav.controllers"), pads));
    let title = match &g.group {
        Some(group) => group_words(&group.name, group.members.len()),
        None => t(language, "join.thisDevice"),
    };
    let cards = shelved(app, all);
    let cards = cards.iter().map(|d| device_card(app, d, p)).collect();
    page.push(section(title, shelf(app, cards)));
    if g.group.is_none() {
        let words = line(t(language, "join.notInGroup"), p.muted);
        page.push(container(words).center_y(NOT_IN_GROUP).into());
        if app.library.local_available {
            page.push(nearby(app, p));
        }
    }
    ui::page::body(head, page, tokens::SPACE_8, app.window_size.width)
}

/// Cards of one size in lines.
pub(super) fn shelf<'a>(app: &App, cards: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    let (columns, _, width) = columns(app);
    let mut lines = column![].spacing(SHELF_GAP);
    let mut cards = cards.into_iter().peekable();
    while cards.peek().is_some() {
        let line = cards.by_ref().take(columns);
        let line = line.map(|card| container(card).width(width).into());
        lines = lines.push(row(line).spacing(SHELF_GAP));
    }
    lines.into()
}

/// The palette of a card that stands back.
pub(super) fn faded(p: Palette, alpha: f32) -> Palette {
    Palette {
        surface: p.surface.scale_alpha(alpha),
        fg: p.fg.scale_alpha(alpha),
        warn: p.warn.scale_alpha(alpha),
        muted: p.muted.scale_alpha(alpha),
        ok: p.ok.scale_alpha(alpha),
        info: p.info.scale_alpha(alpha),
        ..p
    }
}

/// A drawing over a name and a line, with one thing at the end of them. Focused or under the
/// pointer it flies: the glow and the shadow of the launcher.
pub(super) fn shelf_card<'a>(
    app: &'a App,
    key: &str,
    art: Element<'a, Message>,
    (title, place): (String, String),
    (end, said): (Element<'a, Message>, String),
    p: Palette,
) -> Element<'a, Message> {
    let press = Some(press(key));
    let semantic = crate::accessibility::press(
        || crate::accessibility::Spec {
            value: Some(format!("{place}, {said}")),
            ..crate::accessibility::Spec::button(&title, true)
        },
        &press,
    );
    let lifted = lit(app, key) || app.input.hovering(key);
    let words = row![
        column![
            ui::line::Line {
                ink: Some(p.fg),
                ..name(title)
            },
            detail(place, p.muted)
        ]
        .spacing(tokens::SPACE_1)
        .width(Length::Fill),
        end
    ]
    .spacing(tokens::SPACE_2)
    .align_y(iced::Alignment::End);
    let content = column![container(art).center(Length::Fill), words].spacing(tokens::SPACE_2);
    let card = iced::widget::button(
        container(content)
            .padding([tokens::SPACE_4, tokens::SPACE_5])
            .width(Length::Fill)
            .height(tokens::DEVICE_SHELF),
    )
    .padding(0)
    .on_press_maybe(press)
    .style(move |_, _| iced::widget::button::Style {
        background: Some(p.surface.into()),
        border: Border::default().rounded(tokens::RADIUS_CARD),
        text_color: p.fg,
        ..Default::default()
    });
    let card = ui::motion::animate(
        card,
        ui::motion::Effect::Card,
        lifted,
        false,
        iced::Color::TRANSPARENT,
    );
    let card = crate::accessibility::control(card, semantic);
    let menu = Message::Devices(Msg::Menu(key.to_owned()));
    let card: Element<'a, Message> = if key.starts_with("device:") {
        mouse_area(card).on_right_press(menu).into()
    } else {
        card
    };
    hot(card, key)
}

fn device_card<'a>(app: &'a App, d: &Device, p: Palette) -> Element<'a, Message> {
    let key = card_key(d);
    let lifted = lit(app, &key) || app.input.hovering(&key);
    let away = d.state == State::Offline && !lifted;
    let alpha = if away { 0.55 } else { 1. };
    let p = faded(p, alpha);
    let height = tokens::DEVICE_ART * 170. / 240.;
    let art = iced::widget::svg(crate::icons::device(d.device_type, d.color.as_deref()))
        .width(tokens::DEVICE_ART)
        .height(height)
        .opacity(alpha);
    let ink = match d.state {
        State::Online => p.ok,
        State::Offline | State::HostingOff => p.muted,
    };
    let dot = container(Space::new())
        .width(tokens::STATUS_DOT)
        .height(tokens::STATUS_DOT)
        .style(move |_| container::Style {
            background: Some(ink.into()),
            border: Border::default().rounded(tokens::RADIUS_ROUND),
            ..Default::default()
        });
    let said = d.state.word(app.language);
    let dot = container(dot).padding(iced::Padding::ZERO.bottom(tokens::SPACE_1));
    let place = if !d.playing.is_empty() {
        let on = controllers::now::playing_on(app);
        if on.is_empty() {
            tr_with("Playing {game}", &[("game", &d.playing)])
        } else {
            let vars: [(&str, &dyn std::fmt::Display); 2] = [("game", &d.playing), ("device", &on)];
            tr_with("Playing {game} on {device}", &vars)
        }
    } else if d.kind == Kind::Local && app.devices.group.group.is_some() {
        t(app.language, "join.thisDevice")
    } else {
        d.line.clone()
    };
    shelf_card(
        app,
        &key,
        art.into(),
        (d.name.clone(), place),
        (dot.into(), said),
        p,
    )
}

/// Nearby while alone: devices to pair with, groups to ask to join.
fn nearby<'a>(app: &'a App, palette: Palette) -> Element<'a, Message> {
    let language = app.language;
    let rows = app.devices.group.nearby_rows();
    let mut section = column![ui::page::section_header(
        t(language, "join.nearby"),
        (!rows.is_empty()).then_some(rows.len()),
        None,
        palette
    )]
    .spacing(tokens::SPACE_3);
    if rows.is_empty() {
        return section
            .push(if app.devices.searching {
                ui::loading::waiting(t(language, "join.searching"), palette)
            } else {
                line(t(language, "join.noDevices"), palette.muted)
            })
            .into();
    }
    for row_ in rows {
        let key = near_key(row_);
        let (icon, words, label) = match row_ {
            group_state::NearbyRow::Group { name, devices, .. } => (
                "monitor-smartphone",
                group_words(name, *devices),
                t(language, "join.askToJoin"),
            ),
            group_state::NearbyRow::Device { name, kind, .. } => (
                devices::device_type(kind).icon(),
                name.clone(),
                t(language, "join.pair"),
            ),
        };
        section = section.push(
            container(
                row![
                    ui::icon(icon, tokens::TYPE_20, palette.fg),
                    container(name(words)).width(Length::Fill),
                    near_button(
                        app,
                        &key,
                        label,
                        Look::Secondary,
                        tokens::PAGE_BUTTON_WIDTH,
                        palette
                    )
                ]
                .spacing(tokens::SPACE_3)
                .align_y(iced::Alignment::Center),
            )
            .width(Length::Fill)
            .height(NEAR_ROW)
            .center_y(NEAR_ROW)
            .padding([0., tokens::SPACE_4])
            .style(move |_| plain(palette)),
        );
    }
    section.into()
}

/// The name on a card or a row.
pub(super) fn name(words: String) -> ui::line::Line {
    ui::line::Line {
        size: tokens::TYPE_16,
        height: tokens::SECTION_HEIGHT,
        font: tokens::TITLE,
        ..ui::line::Line::new(words)
    }
}

/// The large name on this device's card and on what it plays.
pub(super) fn title_line(words: impl Into<String>) -> ui::line::Line {
    ui::line::Line {
        size: tokens::TYPE_20,
        height: tokens::SPACE_6 + 2. * tokens::LINE,
        font: tokens::TITLE,
        ..ui::line::Line::new(words)
    }
}

/// The small line under a name.
pub(super) fn detail(words: String, ink: iced::Color) -> ui::line::Line {
    ui::line::Line {
        size: tokens::TYPE_12,
        height: tokens::TYPE_16,
        ink: Some(ink),
        ..ui::line::Line::new(words)
    }
}

/// A card that is no button.
pub(super) fn plain(palette: Palette) -> container::Style {
    container::Style {
        background: Some(palette.surface.into()),
        border: Border::default().rounded(tokens::RADIUS_CARD),
        ..Default::default()
    }
}
