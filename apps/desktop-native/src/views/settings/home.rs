//! Category list and search toolbar.
use super::*;
use iced::widget::column;
pub(super) fn view(app: &App, p: Palette) -> Element<'_, Message> {
    let title = i18n::t(app.language, "nav.settings");
    let font = ui::display(&title);
    let header = row![
        container(journey::part(
            Key::Title,
            p.fg,
            container(crate::accessibility::mark(
                ui::motion::baseline(
                    text(title)
                        .font(font)
                        .size(tokens::TYPE_28)
                        .line_height(iced::widget::text::LineHeight::Relative(
                            tokens::HOME_HEADER_LINE
                        ))
                        .shaping(iced::widget::text::Shaping::Advanced),
                    -tokens::LINE
                ),
                || crate::accessibility::Spec::heading(1)
            ))
            .padding(iced::Padding::default().left(tokens::SPACE_1))
        ))
        .padding(iced::Padding::default().right(tokens::SPACE_1)),
        Space::new().width(Length::Fill),
        search_box(app, tokens::CONTEXT_PANE_WIDTH, p)
    ]
    .align_y(iced::Alignment::Center);
    let body: Element<'_, Message> = if searching(app) {
        hit_rows(app, p)
    } else {
        let rows = settings::CATEGORIES
            .iter()
            .filter(|(c, _)| settings::category_shown(c, app.library.local_available))
            .map(|(c, label)| {
                let key = format!("{CATEGORY}{c}");
                let focused = lit(app, &key) && app.route.modal.is_empty();
                let card = ui::category::card(
                    c,
                    category_icon(c),
                    category_label(app.language, c),
                    i18n::t(app.language, &format!("{label}.summary")),
                    focused,
                    p,
                    press(&key),
                );
                hot(card, &key)
            });
        column(rows)
            .spacing(tokens::CATEGORY_GAP)
            .padding(tokens::HOME_CARD_INSET)
            .into()
    };
    // The list is wider and higher than its cards by the glow of the focused one.
    let body = container(body).padding(iced::Padding {
        top: tokens::HOME_SEARCH_GAP - tokens::SPACE_2,
        bottom: tokens::SPACE_5,
        left: tokens::SPACE_6,
        right: tokens::SPACE_6,
    });
    let list = scrollable(body)
        .on_scroll(|v| Message::Settings(Msg::HomeScroll(v.absolute_offset().y)))
        .id(PANE_ID)
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::hidden(),
        ))
        .height(Length::Fill);
    container(
        column![container(header).padding([0., tokens::SPACE_6]), list]
            .spacing(tokens::SPACE_2)
            .width(Length::Fill)
            .max_width(tokens::SETTINGS_HOME_WIDTH + 2. * tokens::SPACE_6),
    )
    .padding(iced::Padding {
        top: tokens::SPACE_6,
        right: tokens::GRID_SCROLLBAR,
        ..Default::default()
    })
    .center_x(Length::Fill)
    .height(Length::Fill)
    .into()
}
