//! The section tabs in the middle of the bar, in navigation order, with LB and RB beside them
//! only in controller mode (hidden, they keep their space), the Downloads count, and the light
//! pill behind the open section. A tab is its icon; it says its name while it is open, focused
//! or under the pointer. Where each stands is `shell::bar`'s.
use super::bar;
use crate::app::{App, Message};
use crate::input::InputMode;
use crate::state::navigation::{SECTIONS, Section};
use crate::tokens;
use crate::ui::{self, hints};
use iced::widget::{Space, button, container, mouse_area, row, text};
use iced::{Element, Length};

pub fn view(app: &App) -> Element<'_, Message> {
    let palette = tokens::DARK;
    // With the game panel open, LB and RB change the panel's tabs.
    let pad = app.input.mode != InputMode::Controller || app.panel.is_some();
    let lit = app
        .focused_section()
        .filter(|_| app.input.mode.shows_focus());
    let at = bar::tabs(app);
    let enabled = bar::enabled(app);
    let strength = if enabled { 1. } else { tokens::DISABLED };
    let glyph = |control| -> Element<'_, Message> {
        if at.glyphs {
            hints::glyph(&app.family, control, pad)
        } else {
            Space::new().into()
        }
    };
    // The row has its spacing in its parts: LB stands further off than a tab.
    let beside = if at.glyphs { tokens::SPACE_2 } else { 0. };
    let first =
        container(glyph(hints::Control::PrevTab)).padding(iced::Padding::ZERO.right(beside));
    let tabs = SECTIONS.iter().enumerate().fold(
        row![first].align_y(iced::Alignment::Center),
        |tabs, (i, section)| {
            let key = section.focus_key();
            let open = *section == app.route.section;
            let (_, wide) = at.spans[i];
            let ink = std::rc::Rc::new(std::cell::Cell::new(if open {
                palette.fg
            } else {
                palette.muted
            }));
            let icon_ink = ink.clone();
            let text_ink = ink.clone();
            let mut label = row![ui::motion::layer(
                iced::widget::svg(crate::icons::nav(section.icon()))
                    .width(tokens::NAV_ICON)
                    .height(tokens::NAV_ICON)
                    .opacity(strength)
                    .style(move |_, _| iced::widget::svg::Style {
                        color: Some(icon_ink.get())
                    }),
                ui::motion::Effect::SnapIcon
            )]
            .align_y(iced::Alignment::Center);
            if at.names[i] > 0. {
                let words = text(section.title(app.language))
                    .font(tokens::FONT_BOLD)
                    .shaping(iced::widget::text::Shaping::Advanced)
                    .wrapping(iced::widget::text::Wrapping::None)
                    .line_height(iced::Pixels(tokens::SECTION_HEIGHT))
                    .size(at.size);
                let words = ui::motion::baseline(words, tokens::LINE);
                label = label
                    .push(container(words).padding(iced::Padding::ZERO.left(tokens::BUTTON_GAP)));
            }
            let label = container(label)
                .padding(iced::Padding::ZERO.left(at.pad))
                .width(wide)
                .clip(true)
                .center_y(tokens::CHROME_BUTTON);
            // On the icon's corner, so that it takes no room and no tab moves.
            let count = if *section == Section::Downloads {
                app.downloads_active + usize::from(app.update.found.is_some())
            } else {
                0
            };
            let top = (tokens::CHROME_BUTTON - tokens::NAV_ICON) / 2.;
            let label = ui::badge::on_icon(label, count, at.pad, top, palette);
            let press = enabled.then_some(Message::Open(*section));
            let semantic = crate::accessibility::enabled().then(|| {
                (
                    crate::accessibility::Spec {
                        role: accesskit::Role::Tab,
                        selected: Some(open),
                        ..crate::accessibility::Spec::button(section.title(app.language), enabled)
                    },
                    crate::accessibility::Actions::click(press.clone()),
                )
            });
            let tab = button(label)
                .padding(0)
                .on_press_maybe(press)
                .style(move |_, _| button::Style {
                    text_color: text_ink.get().scale_alpha(strength),
                    ..Default::default()
                });
            let tab = ui::motion::tab(tab, ink, palette, open, lit == Some(*section), enabled);
            let tab = mouse_area(ui::bound(
                &key,
                crate::accessibility::control(tab, semantic),
            ))
            .on_enter(Message::Hover(key.clone()))
            .on_exit(Message::Unhover(key));
            tabs.push(tab)
        },
    );
    let last = container(glyph(hints::Control::NextTab)).padding(iced::Padding::ZERO.left(beside));
    let tabs = ui::motion::layer(
        tabs.push(last).spacing(at.gap),
        ui::motion::Effect::Indicator(1 + app.route.section as usize),
    );
    container(tabs)
        .padding(iced::Padding::ZERO.left(at.left))
        .center_y(tokens::WINDOW_CHROME_HEIGHT)
        .width(Length::Fill)
        .into()
}

#[cfg(test)]
#[path = "top_nav_tests.rs"]
mod tests;
