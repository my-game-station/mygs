//! About owns the action rows. The library owns the forms opened by those rows.
use super::*;
use crate::i18n::{later, tr};
use crate::{state::add_game::Mode, views::library};
use iced::widget::column;
pub(super) fn modes(game: &Game) -> Vec<Mode> {
    if game.host_id != "local" {
        return vec![];
    }
    let mut list = vec![Mode::Identify, Mode::Art];
    if game.source.eq_ignore_ascii_case("local") {
        list.push(Mode::Edit)
    }
    list
}
fn sections(panel: &Panel, game: &Game, host: &str) -> Vec<game_panel::AboutSection> {
    let mut groups = game_panel::about(game, host);
    let platform = if !game.raw["extension"].is_null() {
        game.source_name()
    } else if game.host_id != "local" {
        ""
    } else if panel.native {
        "Linux"
    } else {
        tr("Windows, through Proton")
    };
    if !platform.is_empty() {
        let rows = &mut groups[0].rows;
        let index = if rows.get(1).is_some_and(|r| r.0 == later("Version")) {
            2
        } else {
            1
        };
        rows.insert(index, (later("Platform"), platform.to_owned()));
    }
    if let Some(location) = panel.progress["location"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        groups.push(game_panel::AboutSection {
            title: tr("Saves"),
            rows: vec![(later("Location"), location.into())],
        });
    }
    groups
}
pub(super) fn view<'a>(
    app: &'a App,
    game: &Game,
    panel: &Panel,
    p: Palette,
) -> Element<'a, Message> {
    let cover = app.covers.art.get(&game.key());
    let w = tokens::SPACE_8 * 2.;
    let art: Element<'a, Message> = if let Some(Art::Image(h)) = cover
        && let Some(handle) = thumbnail(h)
    {
        container(image(handle).width(w).height(w * 1.5))
            .style(move |_| container::Style {
                border: Border {
                    radius: tokens::art_corner(w, w * 1.5).into(),
                    ..Default::default()
                },
                ..Default::default()
            })
            .into()
    } else {
        ui::cover::cover(cover, &game.title, w, p)
    };
    let host = app.library.host_name(&game.host_id);
    let logo = || icons::mark(app, game, tokens::TYPE_16);
    let caption = |s: String| {
        text(s)
            .size(tokens::TYPE_12)
            .font(tokens::FONT_BOLD)
            .line_height(iced::Pixels(tokens::TYPE_20))
            .color(p.muted)
    };
    let online = game.online;
    let dot = container(Space::new())
        .width(tokens::STATUS_GAP)
        .height(tokens::STATUS_GAP)
        .style(move |_| container::Style {
            background: Some(if online { p.ok } else { p.muted }.into()),
            border: Border {
                radius: tokens::RADIUS_ROUND.into(),
                ..Default::default()
            },
            ..Default::default()
        });
    let header = column![
        text(game.title.clone())
            .size(tokens::TYPE_20)
            .font(tokens::face(800))
            .line_height(iced::Pixels(tokens::SPACE_6))
            .color(p.fg),
        row![
            logo(),
            caption(game.source_name().into()),
            container(dot).padding(iced::Padding {
                left: tokens::SPACE_2,
                ..Default::default()
            }),
            caption(host.clone())
        ]
        .spacing(tokens::SPACE_2)
        .align_y(iced::Alignment::Center)
    ]
    .spacing(tokens::SPACE_2);
    let mut body = column![
        row![art, header]
            .spacing(tokens::SPACE_4)
            .align_y(iced::Alignment::Center),
        Space::new().height(tokens::SPACE_4)
    ]
    .padding([tokens::SPACE_2, tokens::SPACE_1]);
    let mut actions = column![].spacing(tokens::SPACE_2);
    for mode in modes(game) {
        let k = mode.key();
        let row = ui::field::field(
            mode.heading(),
            ui::field::Value::List(""),
            lit(app, k),
            p,
            Message::Library(library::Msg::Edit(mode)),
        );
        actions = actions.push(hot(row, k));
    }
    if game.host_id != "local" {
        let k = "panel:shortcut";
        actions = actions.push(hot(
            ui::field::field(
                tr("Create shortcut"),
                ui::field::Value::Plain(""),
                lit(app, k),
                p,
                press_msg(k),
            ),
            k,
        ));
    }
    body = body.push(actions);
    for section in sections(panel, game, &host) {
        body = body
            .push(Space::new().height(tokens::SPACE_5))
            .push(
                text(section.title.to_uppercase())
                    .size(tokens::TYPE_11)
                    .font(tokens::face(800))
                    .line_height(iced::Pixels(tokens::TYPE_16 - tokens::LINE))
                    .color(p.muted),
            )
            .push(Space::new().height(tokens::SPACE_2));
        for (label, value) in section.rows {
            let mut cell = row![]
                .align_y(iced::Alignment::Center)
                .spacing(tokens::SPACE_2);
            if label == later("Store") {
                cell = cell.push(logo())
            }
            let words = |v: String| {
                text(v)
                    .size(tokens::TYPE_14)
                    .line_height(iced::Pixels(tokens::FIELD_LINE))
            };
            cell = cell.push(words(value).color(p.fg));
            body = body
                .push(
                    row![
                        words(tr(label).into())
                            .width(tokens::TYPE_28 * 5.)
                            .color(p.muted),
                        cell
                    ]
                    .spacing(tokens::SPACE_4)
                    .padding([tokens::SPACE_2, 0.]),
                )
                .push(
                    container(Space::new())
                        .height(tokens::LINE)
                        .width(Length::Fill)
                        .style(move |_| container::Style {
                            background: Some(p.fg.scale_alpha(0.07).into()),
                            ..Default::default()
                        }),
                )
        }
    }
    if let Some(description) = game.raw["info"]["summary"].as_str() {
        body = body.push(
            text(description.to_string())
                .size(tokens::TYPE_14)
                .color(p.fg),
        )
    }
    body.into()
}

// Clip the artwork before scaling. The software renderer paints image corners
// outside the rounded container when only the container has a radius.
fn thumbnail(h: &image::Handle) -> Option<image::Handle> {
    type Thumb = (image::Handle, image::Handle);
    thread_local! {static THUMB:std::cell::RefCell<Option<Thumb>>=const{std::cell::RefCell::new(None)};}
    THUMB.with_borrow_mut(|cache| {
        if let Some((key, thumb)) = cache
            && key == h
        {
            return Some(thumb.clone());
        }
        let mut pixels = hero::decode(Some(h))?
            .resize_to_fill(128, 192, ::image::imageops::FilterType::Triangle)
            .into_rgba8();
        let r = tokens::art_corner(128., 192.);
        for (x, y, c) in pixels.enumerate_pixels_mut() {
            let dx = (r - x.min(127 - x) as f32 - 0.5).max(0.);
            let dy = (r - y.min(191 - y) as f32 - 0.5).max(0.);
            c[3] = (c[3] as f32 * (r + 0.5 - dx.hypot(dy)).clamp(0., 1.)) as u8;
        }
        let thumb = image::Handle::from_rgba(128, 192, pixels.into_raw());
        *cache = Some((h.clone(), thumb.clone()));
        Some(thumb)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_edit_actions_and_about_facts_follow_the_copy() {
        let mut game = Game {
            title: "G".into(),
            source: "local".into(),
            id: "g".into(),
            host_id: "local".into(),
            online: true,
            raw: json!({"source_id":"title"}),
        };
        let (mut panel, _) = Panel::open(&game, &Value::Null);
        panel.progress = json!({"location":"home"});
        let groups = sections(&panel, &game, "This host");
        assert_eq!(
            groups[0].rows[1],
            ("Platform", "Windows, through Proton".into())
        );
        assert_eq!(groups[2].rows[0], ("Location", "home".into()));
        assert_eq!(modes(&game), [Mode::Identify, Mode::Art, Mode::Edit]);
        game.source = "store".into();
        assert_eq!(modes(&game), [Mode::Identify, Mode::Art]);
        game.host_id = "peer".into();
        assert!(modes(&game).is_empty());
    }
}
