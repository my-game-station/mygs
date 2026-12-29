use super::*;
use crate::i18n::{tr, tr_with};
use iced::widget::column;
pub(super) const RESULT_HEIGHT: f32 = 78.;
fn link<'a>(
    app: &App,
    key: String,
    label: String,
    detail: Option<String>,
    palette: Palette,
) -> Element<'a, Message> {
    let mut words = column![].spacing(tokens::SPACE_1 + tokens::SEGMENT_GAP);
    if let Some(detail) = detail {
        words = words.push(text(detail).size(tokens::TYPE_12).color(palette.muted));
    }
    let words = words.push(text(label).font(tokens::TITLE).size(tokens::TYPE_16));
    let focused = lit(app, &key);
    let content = row![
        words,
        Space::new().width(Length::Fill),
        ui::icon("chevron-right", 18., palette.fg)
    ]
    .align_y(iced::Alignment::Center);
    let button = crate::accessibility::button(container(content).center_y(RESULT_HEIGHT))
        .width(Length::Fill)
        .padding([0., tokens::SPACE_5 + tokens::LINE])
        .on_press(press(&key))
        .style(move |_, status| {
            let is = ui::row::Ground::button(status, focused);
            let (background, border) = ui::row::ground(is, palette);
            iced::widget::button::Style {
                background,
                border,
                text_color: palette.fg,
                ..Default::default()
            }
        });
    hot(
        ui::motion::animate(
            button,
            ui::motion::Effect::Row,
            focused,
            true,
            iced::Color::TRANSPARENT,
        ),
        &key,
    )
}

pub(super) fn hit_rows(app: &App, palette: Palette) -> Element<'_, Message> {
    let language = app.language;
    let found = hits(app);
    if found.is_empty() {
        let words = text(i18n::t(language, "search.none"))
            .size(tokens::TYPE_14)
            .color(palette.muted);
        return container(words).padding(tokens::SPACE_1).into();
    }
    found
        .into_iter()
        .enumerate()
        .map(|(i, hit)| {
            let page = category_label(language, hit.category);
            let (label, detail) = if hit.key.is_empty() {
                (page, None)
            } else {
                let label = i18n::setting_text(language, &hit.key, &hit.label);
                (label, Some(format!("{page} / {}", hit.group)))
            };
            link(app, format!("{HIT}{i}"), label, detail, palette)
        })
        .fold(
            column![].spacing(tokens::SPACE_2).padding(tokens::SPACE_1),
            |c, r| c.push(r),
        )
        .into()
}

pub(super) fn subpage_title(page: &settings::SettingsPage) -> Option<String> {
    if page.pages.advanced_sources || page.pages.versions.as_deref() == Some("advanced") {
        return Some(tr("Advanced").into());
    }
    if page.pages.detail.as_ref().is_some_and(|d| d.info) {
        return Some(tr("About").into());
    }
    page.pages.versions.as_deref().map(|kind| match kind {
        "older" => tr("Older tools").into(),
        _ => page
            .pages
            .compat
            .families
            .iter()
            .find(|f| f["kind"] == kind)
            .and_then(|f| f["name"].as_str())
            .map_or_else(
                || match kind {
                    "proton" => tr("Proton versions").into(),
                    _ => tr_with("{name} versions", &[("name", &kind)]),
                },
                |name| tr_with("{name} versions", &[("name", &name)]),
            ),
    })
}

/// The open category's groups (`Sections`), or what the search found.
fn pane<'a>(app: &'a App, category: &'static str, palette: Palette) -> Element<'a, Message> {
    let language = app.language;
    let page = &app.settings_page;
    let side = workspace::side(app.window_size.width);
    if searching(app) {
        let hits = scrollable(container(hit_rows(app, palette)).padding([0., side]));
        return ui::scroll::barred(hits.id(PANE_ID).height(Length::Fill));
    }
    let mut content = column![].padding(iced::Padding {
        top: tokens::SPACE_1,
        left: 6. + side,
        right: 6. + side,
        bottom: tokens::SPACE_6,
    });
    let advanced = || i18n::t(language, "common.advanced");
    let title = subpage_title(page).or_else(|| page.subpage.is_some().then(advanced));
    if let Some(title) = title {
        let ink = tokens::SUBPAGE_INK;
        let back = crate::accessibility::button(
            row![
                ui::icon("arrow-left", tokens::SUBPAGE_ICON, ink),
                text(title)
                    .size(tokens::TYPE_16)
                    .font(tokens::TITLE_SEMIBOLD)
                    .line_height(iced::Pixels(tokens::SECTION_HEIGHT))
                    .shaping(text::Shaping::Advanced)
            ]
            .align_y(iced::Alignment::Center)
            .spacing(tokens::SPACE_2),
        )
        .padding([tokens::SPACE_1, tokens::SPACE_2])
        .style(move |_, state| iced::widget::button::Style {
            text_color: ink,
            background: (state != iced::widget::button::Status::Active)
                .then_some(palette.raised.into()),
            border: iced::Border::default().rounded(tokens::RADIUS_CONTROL),
            ..Default::default()
        })
        .on_press(press(SUBPAGE_BACK));
        content = content
            .push(ui::bound(SUBPAGE_BACK, back.into()))
            .push(Space::new().height(tokens::SPACE_4));
    }
    let sections = page.shown(category, &app.settings);
    let groups = pages::groups(app, category, palette);
    if sections.is_empty() && groups.is_empty() && !page.host_error {
        // Its words come with the first reply.
        let words = i18n::t(language, "common.loading");
        let line = ui::loading::waiting(words.clone(), palette);
        content = content.push(crate::accessibility::status(line, || words));
    }
    for section in sections {
        let mut rows: Vec<Element<'_, Message>> = section
            .rows
            .into_iter()
            .map(|r| setting_row(app, r, palette))
            .collect();
        if page.subpage.is_none() && page.has_advanced(category, &section.id, &app.settings) {
            let key = format!("{ADVANCED}{}", section.id);
            rows.push(workspace::action(
                app,
                &key,
                &i18n::t(language, "common.advanced"),
                palette,
            ));
        }
        if page.subpage.is_some() {
            content = content.push(column(rows).spacing(tokens::SPACE_2));
        } else {
            let title = group_label(language, &section.id);
            content = content.push(workspace::group(&section.id, title, rows, palette));
        }
    }
    if (category == "Extensions"
        || category == "Compatibility" && page.pages.versions.as_deref() == Some("advanced"))
        && let Some(error) = page.extension_error.as_deref()
    {
        content = content.push(ui::dialog::error(Some(error), palette));
    }
    for group in groups {
        content = content.push(group);
    }
    if category == "Game information"
        && let Some(status) = page.pages.pass_line()
    {
        let words = crate::accessibility::enabled().then(|| status.clone());
        let line: Element<'_, Message> = if page.pages.passing() {
            ui::loading::waiting(status, palette)
        } else {
            text(status)
                .size(tokens::TYPE_14)
                .color(palette.muted)
                .into()
        };
        content = content.push(crate::accessibility::status(line, || {
            words.unwrap_or_default()
        }));
    }
    scrollable(content)
        .on_scroll(|v| Message::Settings(Msg::PaneScroll(v.absolute_offset().y)))
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::hidden(),
        ))
        .id(PANE_ID)
        .height(Length::Fill)
        .into()
}

fn depth(app: &App) -> i32 {
    let page = &app.settings_page;
    if page.category.is_none() {
        return 0;
    }
    if let Some(detail) = &page.pages.detail {
        return if detail.info { 3 } else { 2 };
    }
    if page.subpage.is_some() || page.pages.versions.is_some() || page.pages.advanced_sources {
        return 2;
    }
    1
}
pub fn view(app: &App) -> Element<'_, Message> {
    let route = journey::Route {
        home: app.settings_page.category.is_none(),
        category: app.settings_page.category.and_then(|name| {
            settings::CATEGORIES
                .iter()
                .position(|(key, _)| *key == name)
                .map(|i| (i, name))
        }),
        focus: app
            .focus
            .focused
            .as_deref()
            .map(ui::motion::depth::identity),
        enabled: !searching(app) && app.settings_page.pages.detail.is_none(),
    };
    let body = screen(app);
    let body = ui::motion::layer(body, ui::motion::Effect::Drill(depth(app).max(1)));
    ui::motion::layer(body, ui::motion::Effect::Journey(route))
}
fn screen(app: &App) -> Element<'_, Message> {
    let palette = tokens::DARK;
    let Some(category) = app.settings_page.category else {
        return home::view(app, palette);
    };
    let (inset, rail_width, gap, _) = workspace::geometry(app.window_size.width);
    let side = workspace::side(app.window_size.width);
    let mut layout = row![workspace::rail(app, palette, rail_width + gap)];
    if category == "About" && !searching(app) {
        layout = layout.push(Space::new().width(side));
        layout = layout.push(about::view(app, palette));
    } else {
        let pane = pane(app, category, palette);
        layout = layout.push(
            container(journey::part(Key::Fields, palette.fg, pane))
                .width(Length::Fill)
                .clip(true),
        );
        layout = layout.push(Space::new().width(side));
        layout = layout.push(super::context::view(app, palette));
    }
    let mut page = column![].spacing(tokens::SPACE_2);
    if app.settings_page.host_error && category != "About" {
        page = page.push(crate::accessibility::mark(
            container(
                text(tr("Host settings unavailable"))
                    .size(tokens::TYPE_12)
                    .color(palette.danger),
            )
            .padding([0., side])
            .into(),
            || {
                crate::accessibility::Spec::live(
                    accesskit::Role::Alert,
                    tr("Host settings unavailable"),
                    accesskit::Live::Assertive,
                )
            },
        ));
    }
    container(page.push(journey::part(Key::Workspace, palette.fg, layout)))
        .padding(iced::Padding {
            left: inset - side,
            right: inset + tokens::GRID_SCROLLBAR,
            top: tokens::SPACE_6,
            bottom: 0.,
        })
        .height(Length::Fill)
        .into()
}

#[test]
fn hierarchy_motion_uses_drill_only_for_depth_changes() {
    let mut app = App::default();
    assert_eq!(depth(&app), 0);
    app.settings_page
        .choose("Appearance", &serde_json::Value::Null);
    assert_eq!(depth(&app), 1);
    app.settings_page
        .choose("Streaming", &serde_json::Value::Null);
    assert_eq!(depth(&app), 1);
    app.settings_page.subpage = Some("video".into());
    assert_eq!(depth(&app), 2);
    app.settings_page.back();
    assert_eq!(depth(&app), 1);
    app.settings_page.back();
    assert_eq!(depth(&app), 0);
}
