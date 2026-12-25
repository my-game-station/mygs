//! ContextPane: examples and facts follow focus independently of input mode.
use super::*;
use crate::i18n::{tr, tr_with};
use iced::widget::column;

pub(super) fn view(app: &App, p: Palette) -> Element<'_, Message> {
    let page = &app.settings_page;
    let lang = app.language;
    let t = |id: &str| i18n::t(lang, id);
    let width = workspace::geometry(app.window_size.width).3;
    let category = page.category.unwrap_or_default();
    // While a row's list is open, the row is what the pane is about.
    let key = if app.route.modal.is_empty() {
        &app.focus.focused
    } else {
        &app.route.focus_before
    };
    let key = key.as_deref().unwrap_or_default();
    let id = key.strip_prefix(ROW).unwrap_or_default();
    let mut title = category_label(lang, category);
    let mut body = None;
    let mut example = help::example(id).map(str::to_owned);
    let mut facts = vec![];
    if let Some(mut row) = page.find(id, &app.settings) {
        title = label_of(lang, &row);
        body = row
            .help
            .clone()
            .or_else(|| help::help(id).map(str::to_owned));
        if id == "appearance.reduced_motion" {
            example = Some(t(if row.value == true {
                "context.motionReduced"
            } else {
                "context.motionOn"
            }));
        }
        if !row.read_only {
            row.value = row.default.clone();
            let v = display_of(lang, &row);
            facts.push((
                t("context.default"),
                if v.is_empty() { t("common.notSet") } else { v },
            ));
        }
        if let Some((min, max, _)) = row.range
            && matches!(row.kind, Kind::Stepper | Kind::Number | Kind::Port)
        {
            let unit = match row.unit.as_deref() {
                None => String::new(),
                Some("%") => "%".into(),
                Some(u) => format!(" {u}"),
            };
            facts.push((t("context.range"), format!("{min}–{max}{unit}")));
        }
        // When a change takes effect, as the host serves it.
        let effect = match row.restart {
            Some(mygs_page::Restart::NextLaunch) => Some("context.nextLaunch"),
            Some(mygs_page::Restart::Reconnect) => Some("context.reconnect"),
            Some(mygs_page::Restart::Restart) => Some("context.afterRestart"),
            Some(mygs_page::Restart::Live) => Some("context.live"),
            None => None,
        };
        if let Some(effect) = effect {
            facts.push((t("context.takesEffect"), t(effect)));
        }
    } else if category == "Extensions"
        && let Some(detail) = &page.pages.detail
        && let Some(id) = key.strip_prefix(pages::PAGE).or_else(|| {
            key.starts_with("settings:edit:")
                .then(|| page.pages.editor.as_ref().map(|e| e.key.as_str()))
                .flatten()
        })
        && let Some(line) = page
            .pages
            .visible_blocks(category)
            .into_iter()
            .flat_map(|b| b.lines)
            .find(|line| line.key == id)
    {
        title = line.label;
        let topic = match id {
            "ext:version" => "version.installed".into(),
            "ext:update" | "ext:skip" => "version.update".into(),
            "ext:refresh" => "check-update".into(),
            _ if id.starts_with("meta:") => id.replacen(':', ".", 1),
            _ => String::new(),
        };
        body = help::help(&topic).map(str::to_owned);
        if let Some(item) = detail.item(id) {
            body = item["help"].as_str().map(str::to_owned);
            if !item["default"].is_null() || item["nullable"] == true {
                let mut default = item.clone();
                default["value"] = default["default"].clone();
                facts.push((
                    t("context.default"),
                    crate::state::settings_pages::editor::label(&default),
                ));
            }
            if item["min"].is_number() && item["max"].is_number() {
                facts.push((
                    t("context.range"),
                    format!(
                        "{}–{}{}",
                        item["min"],
                        item["max"],
                        item["unit"].as_str().unwrap_or_default()
                    ),
                ));
            }
            if item["restart"] != false {
                facts.push((t("context.takesEffect"), tr("After game restart").into()));
            }
        }
    } else if page.pages.advanced_sources
        && let Some(id) = key.strip_prefix(pages::PAGE)
        && let Some(line) = page.pages.find(category, id)
    {
        title = t(&line.label);
        body = Some(
            if id.starts_with("src:replace:") {
                tr("Enter new keys for this source.")
            } else if id.starts_with("src:clear:") {
                tr("Remove the saved keys for this source.")
            } else {
                tr("Test the connection to this source.")
            }
            .into(),
        );
    } else if let Some(id) = key.strip_prefix("settings:page:src:on:")
        && let Some(row) = page.pages.find(category, &format!("src:on:{id}"))
    {
        title = row.label;
        body = Some(tr_with(
            "Covers and game details from {name}.",
            &[("name", &title)],
        ));
        facts.push((
            t("context.default"),
            if row.value == "info.needsKey" {
                tr("Off")
            } else {
                tr("On")
            }
            .into(),
        ));
    } else if let Some(id) = key.strip_prefix(pages::PAGE)
        && id.starts_with("folder:")
        && let Some(row) = page.pages.find(category, id)
    {
        title = row.label;
        body = Some(row.value);
    } else if let Some(id) = key.strip_prefix("settings:page:download:") {
        let (label, setting) = match id {
            "proton" => (tr("Proton version"), "compatibility.default_runtime"),
            "steamrt3" => ("Steam Linux Runtime", "compatibility.runtime-status"),
            _ => ("UMU", "compatibility.umu-status"),
        };
        title = label.into();
        body = help::help(setting).map(str::to_owned);
        facts.push((tr("In use").into(), tr("Not installed").into()));
        if id == "proton" {
            facts.push((tr("Used by").into(), tr("No game yet").into()));
        }
    } else {
        match category {
            "Extensions" => {
                body = Some(t("context.extensions"));
            }
            "Downloads" => body = Some(t("context.downloads")),
            _ => {}
        }
    }
    let mut content = column![ui::motion::baseline(
        text(ui::words(title))
            .size(tokens::TYPE_20)
            .font(tokens::face(750))
            .shaping(text::Shaping::Advanced)
            .color(p.fg),
        -tokens::LINE
    )];
    if let Some(body) = body {
        let side = ui::start(&body);
        content = content.push(Space::new().height(tokens::SPACE_4)).push(
            text(ui::words(body))
                .size(tokens::TYPE_16)
                .align_x(side)
                .font(tokens::FONT)
                .line_height(text::LineHeight::Relative(1.65))
                .shaping(text::Shaping::Advanced)
                .color(p.muted),
        );
    }
    if let Some(example) = example {
        let side = ui::start(&example);
        content = content.push(Space::new().height(tokens::SPACE_5)).push(
            text(ui::words(example))
                .font(tokens::FONT)
                .align_x(side)
                .size(tokens::TYPE_14)
                .line_height(text::LineHeight::Relative(1.65))
                .shaping(text::Shaping::Advanced)
                .color(p.muted),
        );
    }
    if !facts.is_empty() {
        content = content.push(Space::new().height(tokens::SPACE_6));
    }
    for (name, value) in facts {
        let word = |v: String| {
            text(v)
                .size(tokens::TYPE_14)
                .line_height(text::LineHeight::Relative(1.5))
                .shaping(text::Shaping::Advanced)
        };
        let pair = row![
            // The boxes stand at the two ends, not the words in them: a mirrored window turns
            // boxes only.
            container(word(name).font(tokens::face(500)).color(p.muted))
                .width(Length::FillPortion(4)),
            container(word(value).font(tokens::face(650)).color(p.fg))
                .align_right(Length::FillPortion(5))
        ]
        .spacing(tokens::TYPE_14)
        .padding([tokens::FIELD_PAD, 0.]);
        content = content
            .push(
                container(Space::new())
                    .height(tokens::LINE)
                    .width(Length::Fill)
                    .style(move |_| container::Style {
                        background: Some(p.hairline.into()),
                        ..Default::default()
                    }),
            )
            .push(pair);
    }
    let copy = scrollable(content.width(width - tokens::SPACE_3))
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::hidden(),
        ))
        .height(Length::Fill);
    column![
        search_box(app, width - tokens::SPACE_2, p),
        journey::part(Key::Help, p.fg, copy)
    ]
    .spacing(tokens::SPACE_6)
    .padding(tokens::SPACE_1)
    .width(width)
    .into()
}
