//! NowPlaying.svelte. Status outlives the roster when the last pad leaves.
use super::*;
use crate::i18n::{tr, tr_with};
use iced::widget::{column, image, svg};
use ui::cover::Art;
pub(in super::super) const CLOSE: &str = "devinfo:close-session";
pub(in super::super) fn title(app: &App) -> &str {
    let s = &app.devices.status;
    if s["local_game_running"] == true || s["stream_game_running"] == true {
        s["game_title"]
            .as_str()
            .filter(|v| !v.is_empty())
            .unwrap_or(tr("Game running"))
    } else {
        app.devices.controllers.game()
    }
}
pub(in super::super) fn playing_on(app: &App) -> &str {
    match app.devices.status["playing_device"].as_str() {
        Some("This host") => tr("this host"),
        Some(v) if !v.is_empty() => v,
        _ => "",
    }
}
fn cover<'a>(app: &App, p: Palette, local: bool) -> Element<'a, Message> {
    let size = tokens::SPACE_12 + tokens::SPACE_6;
    let id = &app.devices.status["game_id"];
    let art = app
        .library
        .games
        .iter()
        .find(|g| local && g.host_id == "local" && g.id == *id)
        .and_then(|g| app.covers.art.get(&g.key()));
    let content: Element<Message> = match art {
        Some(Art::Image(handle) | Art::Icon(handle)) => image(handle.clone())
            .width(size)
            .height(size)
            .content_fit(iced::ContentFit::Cover)
            .border_radius(tokens::art_corner(size, size))
            .into(),
        Some(Art::Svg(h)) => svg(h.clone()).width(size).height(size).into(),
        _ => ui::icon("gamepad-2", tokens::TYPE_28, p.info).into(),
    };
    container(content)
        .center(size)
        .style(move |_| container::Style {
            background: Some(p.raised.into()),
            border: Border {
                radius: tokens::art_corner(size, size).into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}
/// How high the panel is.
pub(in super::super) const HEIGHT: f32 =
    tokens::SPACE_12 + tokens::SPACE_6 + 2. * (tokens::SPACE_4 + tokens::LINE);

/// The game that runs on `d` and the device it plays on, while the page shows it.
pub(in super::super) fn shown<'a>(app: &'a App, d: &Device) -> Option<(&'a str, &'a str)> {
    let (name, device) = if d.kind == Kind::Local {
        (title(app), playing_on(app))
    } else {
        let host = d.host_ids.first()?;
        let r = app.devices.controllers.players.rosters.get(host)?;
        (
            r["game"].as_str().unwrap_or(tr("Game running")),
            r["screen"].as_str().unwrap_or_default(),
        )
    };
    (!name.is_empty()).then_some((name, device))
}
pub(in super::super) fn view<'a>(
    app: &'a App,
    d: &Device,
    p: Palette,
) -> Option<Element<'a, Message>> {
    let local = d.kind == Kind::Local;
    let (name, device) = shown(app, d)?;
    let mut words = column![
        text(tr("Now playing").to_uppercase())
            .font(tokens::face(750))
            .size(tokens::TYPE_11)
            .color(p.info),
        title_line(name)
    ]
    .spacing(tokens::LINE * 2.)
    .width(Length::Fill);
    if !device.is_empty() {
        words = words.push(
            text(tr_with("On {device}", &[("device", &device)]))
                .size(tokens::TYPE_12)
                .color(p.muted),
        );
    }
    let mut bar = row![cover(app, p, local), words]
        .align_y(iced::Alignment::Center)
        .spacing(tokens::SPACE_4);
    if local {
        bar = bar.push(hot(
            ui::button::action(
                tr("Close game").into(),
                Some("square"),
                Look::Danger,
                lit(app, CLOSE),
                p,
                Some(press(CLOSE)),
            ),
            CLOSE,
        ));
    }
    Some(
        container(bar)
            .padding([0., tokens::SPACE_4 + tokens::LINE])
            .center_y(HEIGHT)
            .style(move |_| container::Style {
                background: Some(
                    iced::gradient::Linear::new(ui::slant(120.))
                        .add_stop(0., p.accent_soft)
                        .add_stop(0.7, p.surface)
                        .into(),
                ),
                border: Border {
                    radius: tokens::RADIUS_CARD.into(),
                    width: tokens::LINE,
                    color: p.accent.scale_alpha(0.3),
                },
                ..Default::default()
            })
            .into(),
    )
}
