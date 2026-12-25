//! AddGameArt.svelte. The image rows and their path pickers are separate
//! navigation groups. Up from Save enters the current logo.
use super::*;
use crate::state::add_game::{Form, KINDS};
use iced::widget::{Space, button, column, image};

pub(super) fn navigate(app: &mut App, key: &str, action: &str) -> Option<Task<Message>> {
    let f = &app.library.add;
    let entry = |i: usize| {
        let index = f.art[i]
            .iter()
            .position(|id| Some(id) == f.chosen[i].as_ref())
            .unwrap_or(if i == 2 { f.art[i].len() } else { 0 });
        if f.art[i].is_empty() && i != 2 {
            format!("file-{i}")
        } else {
            format!("art-{i}-{index}")
        }
    };
    let target = if key == "add-next" && action == "up" {
        entry(2)
    } else if let Some(i) = key
        .strip_prefix("file-")
        .and_then(|s| s.parse::<usize>().ok())
    {
        match action {
            "up" => entry(i),
            "down" if i < 2 => format!("file-{}", i + 1),
            "down" => "add-next".into(),
            _ => return None,
        }
    } else if let Some((i, j)) = key.strip_prefix("art-").and_then(|s| s.split_once('-')) {
        let i = i.parse::<usize>().ok()?;
        let j = j.parse::<usize>().ok()?;
        let n = f.art[i].len();
        match action {
            "up" if i > 0 => entry(i - 1),
            "down" if i == 2 => "add-next".into(),
            "down" => format!("file-{i}"),
            "left" if j == 0 && i == 2 => format!("art-2-{n}"),
            "left" if j < n && j > 0 => format!("art-{i}-{}", j - 1),
            "right" if i == 2 && j == n && n > 0 => "art-2-0".to_owned(),
            "right" if j + 1 < n => format!("art-{i}-{}", j + 1),
            "left" | "right" | "up" => return Some(Task::none()),
            _ => return None,
        }
    } else {
        return None;
    };
    app.focus.focus(target);
    Some(Task::none())
}
fn dimensions(width: f32, kind: usize) -> (usize, f32, f32) {
    let cols = if kind == 0 { 6 } else { 3 };
    let w = (tokens::DIALOG_WIDE.min(width)
        - tokens::DIALOG_PAD * 2.
        - tokens::SPACE_2 * (cols - 1) as f32)
        / cols as f32;
    (
        cols,
        w,
        w * if kind == 0 {
            1. / tokens::TILE_ASPECT
        } else {
            9. / 16.
        },
    )
}

fn tile<'a>(app: &App, f: &Form, i: usize, j: usize, w: f32, h: f32) -> Element<'a, Message> {
    let p = tokens::DARK;
    let key = format!("art-{i}-{j}");
    let id = f.art[i].get(j);
    let selected = f.files[i].is_empty() && f.chosen[i].as_ref() == id;
    let focused = lit(app, &key);
    let gap = if i == 2 {
        tokens::UTILITY_GAP
    } else {
        tokens::SEGMENT_GAP
    };
    let corner = tokens::art_corner(w, h);
    let content: Element<'a, Message> = match id {
        None => text("No logo")
            .size(tokens::TYPE_14)
            .font(tokens::face(700))
            .color(p.muted)
            .into(),
        Some(id) => match app.covers.offered.get(&format!("{}:{id}", KINDS[i])) {
            Some(Art::Image(img)) => image(img.clone())
                .width(w - 2. * gap)
                .height(h - 2. * gap)
                .content_fit(if i == 2 {
                    iced::ContentFit::Contain
                } else {
                    iced::ContentFit::Cover
                })
                .border_radius((corner - gap).max(0.))
                .into(),
            Some(art) => ambient::picture(art, w - 2. * gap, h - 2. * gap),
            None => Space::new().into(),
        },
    };
    let content = ui::motion::layer(content, ui::motion::Effect::Artwork);
    let item = crate::accessibility::button(container(content).center_x(w).center_y(h))
        .name(|| {
            if id.is_none() {
                "No logo".into()
            } else {
                format!("{} option {}", ["Cover", "Backdrop", "Logo"][i], j + 1)
            }
        })
        .state(|spec| {
            spec.role = accesskit::Role::RadioButton;
            spec.checked = Some(selected);
        })
        .padding(0)
        .on_press(add::click(&key))
        .style(move |_, _| button::Style {
            background: Some(p.raised.into()),
            border: iced::Border {
                color: if selected {
                    p.accent
                } else {
                    iced::Color::TRANSPARENT
                },
                width: tokens::SEGMENT_GAP,
                radius: corner.into(),
            },
            ..Default::default()
        });
    ui::found(
        &key,
        ui::motion::animate(
            item,
            ui::motion::Effect::Shaped(corner, false),
            focused,
            true,
            p.raised,
        ),
    )
}
pub(super) fn view<'a>(app: &'a App, f: &'a Form) -> Element<'a, Message> {
    let p = tokens::DARK;
    let mut body = column![].spacing(tokens::SPACE_3);
    if f.busy {
        body = body.push(text("Finding art").size(tokens::TYPE_12))
    }
    for (i, title) in ["Covers", "Backgrounds", "Logos"].into_iter().enumerate() {
        body = body.push(
            container(
                text(title)
                    .size(tokens::TYPE_12)
                    .line_height(iced::Pixels(tokens::TYPE_16))
                    .font(tokens::face(700))
                    .color(p.muted),
            )
            .padding(iced::Padding {
                top: if i == 0 {
                    tokens::SPACE_2
                } else {
                    tokens::SPACE_4
                },
                ..Default::default()
            }),
        );
        let (cols, w, h) = dimensions(app.window_size.width, i);
        let n = f.art[i].len();
        let ids: Vec<_> = (i == 2).then_some(n).into_iter().chain(0..n).collect();
        for chunk in ids.chunks(cols) {
            body = body
                .push(row(chunk.iter().map(|&j| tile(app, f, i, j, w, h))).spacing(tokens::SPACE_2))
        }
        let file = if f.files[i].is_empty() {
            "None".into()
        } else {
            f.files[i].clone()
        };
        body = body.push(steps::setting(
            app,
            &format!("file-{i}"),
            "Use my own image",
            file,
        ));
    }
    body.into()
}
