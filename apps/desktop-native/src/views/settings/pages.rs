//! The groups a Settings page draws itself (`state/settings_pages.rs`): game locations,
//! installed compatibility tools, game information sources and their keys, and extensions.
//! They follow the page's registry groups, on its main page only.
use super::{Msg, hot, lit, press};
use crate::app::{App, Message};
use crate::i18n::{self, tr};
use crate::state::settings_pages::extensions::SOURCE_NAME;
use crate::state::settings_pages::{Kind, Line};
use crate::tokens::{self, Palette};
use crate::ui;
use crate::ui::field::Value;
use iced::widget::{Space, column, container, row, text};
use iced::{Background, Border, Element, Length};

pub const PAGE: &str = "settings:page:";

pub fn key(line: &str) -> String {
    format!("{PAGE}{line}")
}

/// The page's own rows in a pane `width` wide, by group: whether it has a heading, and each
/// row's focus key and height. A row without a key only takes its place.
pub fn rows(app: &App, category: &str, width: f32) -> Vec<(bool, Vec<(String, f32)>)> {
    if app.settings_page.subpage.is_some() {
        return Vec::new();
    }
    super::store_panel::blocks(app, category)
        .into_iter()
        .map(|b| {
            let mut high = 0.;
            let lines = b.lines.iter().map(|l| {
                // It stands beside the update, in one row.
                if l.key != "ext:skip" {
                    high = height(app, l, width);
                }
                let focus = match l.key.as_str() {
                    "ext:none" | "tool:none" => String::new(),
                    "default-runtime" => super::row_key("compatibility.default_runtime"),
                    line => key(line),
                };
                (focus, high)
            });
            (!b.title.is_empty(), lines.collect())
        })
        .collect()
}

/// Wide enough for its words on one line.
const SKIP_WIDTH: f32 = 4. * tokens::SPACE_10;
const DOWNLOAD_HEIGHT: f32 = tokens::VERSION_ACTION;
/// Blink floors this line box to 1/64 px. The next group starts at its bottom edge.
fn none_height() -> f32 {
    (tokens::TYPE_14 * 1.65 * 64.).floor() / 64.
}

/// How high `line_view` draws the line: as `ui::row::height` says, but for the rows that still
/// draw themselves.
fn height(app: &App, line: &Line, width: f32) -> f32 {
    let id = line.key.as_str();
    let page = &app.settings_page;
    let failed = page.pages.errors.contains_key(id);
    let label = i18n::t(app.language, &line.label);
    if super::ext_sources::row_key(&key(id)).is_some() {
        return tokens::SOURCE_ROW_HEIGHT;
    }
    if super::runtime::versions(page)
        && let Some(height) = super::runtime::height(id)
    {
        return height;
    }
    if id == "ext:none" {
        return none_height();
    }
    if id.starts_with("download:") {
        return DOWNLOAD_HEIGHT;
    }
    if ["pause:", "resume:", "cancel:"]
        .iter()
        .any(|k| id.starts_with(k))
    {
        return tokens::ROW_HEIGHT;
    }
    if id == "ext:update" {
        let room = width - SKIP_WIDTH - tokens::SPACE_2;
        let from = channel(app, line);
        let needs = || Value::Plain(&from).needs(&line.label);
        return ui::row::height(ui::row::folds(room, needs), !unread(app).is_empty());
    }
    if id == "extension-info" || leads(id) && !failed {
        return tokens::ROW_HEIGHT;
    }
    if id == "default-runtime"
        && let Some(row) = page.find("compatibility.default_runtime", &app.settings)
    {
        return ui::row::height(
            ui::row::folds(width, || super::field::needs(app, &row)),
            false,
        );
    }
    if line.enabled
        && let Some(field) = super::editor::closed_field(app, &key(id), &line.value)
    {
        return ui::row::height(ui::row::folds(width, || field.needs(&label)), false);
    }
    let place = place(line);
    let words = words(app, line);
    let value = match place {
        Some(value) => Some(value),
        None if matches!(line.kind, Kind::Action | Kind::Info) && words != LEADS_ON => {
            Some(Value::Plain(&words))
        }
        None => None,
    };
    let noted = failed || place.is_none() && !line.help.is_empty();
    ui::row::height(ui::row::folds(width, || value?.needs(&label)), noted)
}

/// The value of a location or a folder.
fn place(line: &Line) -> Option<Value<'_>> {
    // The folder's own name tells more than where its path begins; the help pane has all.
    let tail = line.value.rsplit('/').find(|part| !part.is_empty());
    match line.key.as_str() {
        "loc:to" => Some(Value::Choice(&line.value)),
        k if k.starts_with("folder:") => Some(Value::Path(tail.unwrap_or(&line.value))),
        k if k.starts_with("loc:") || k.starts_with("copy:") => Some(Value::Plain(&line.value)),
        _ => None,
    }
}

/// The value of a line that is no field. A source's name is not ours to translate.
fn words(app: &App, line: &Line) -> String {
    match line.key.as_str() {
        SOURCE_NAME => line.value.clone(),
        "ext:version" => super::versions::marked(app, line.value.clone()),
        _ => i18n::t(app.language, &line.value),
    }
}

/// The value of a line that opens something.
const LEADS_ON: &str = "›";

/// A line that only leads on, to a page or a window.
fn leads(line: &str) -> bool {
    line.starts_with("versions:")
        || matches!(
            line,
            "loc:add"
                | "src:advanced"
                | "tools:advanced"
                | "ext:store"
                | "ext:add"
                | "ext:check"
                | "ext:scan"
                | "xsrc:add"
        )
}

/// Where an update comes from, as its row says it: the followed channel's name, and beside a test
/// release only when the channel carries it.
fn channel(app: &App, line: &Line) -> String {
    let detail = app.settings_page.pages.detail.as_ref();
    if detail.is_some_and(|d| d.reading) {
        return i18n::t(app.language, "extstore.checking");
    }
    let releases = detail.map(|d| &d.releases);
    let named = releases.and_then(|r| {
        let channels = r["channels"].as_array()?;
        channels.iter().find(|c| c["id"] == r["channel"])?["name"].as_str()
    });
    let channel = named.unwrap_or(&line.value);
    let carried = releases.is_some_and(|r| r["update"]["channel"] == r["channel"]);
    match releases.and_then(|r| super::versions::mark(app, &r["update"])) {
        Some(mark) if carried => format!("{channel} · {mark}"),
        Some(mark) => mark,
        None => channel.to_owned(),
    }
}

/// Why the update could not be read.
fn unread(app: &App) -> String {
    let detail = app.settings_page.pages.detail.as_ref();
    let code = detail.and_then(|d| d.unread.as_deref());
    code.map_or_else(String::new, |code| {
        i18n::t(app.language, &crate::state::ext_store::code_key(code))
    })
}

fn line_view<'a>(app: &'a App, line: Line, palette: Palette) -> Element<'a, Message> {
    if line.key == "ext:update" {
        let update = key(&line.key);
        let skip = key("ext:skip");
        let unread = unread(app);
        let primary = hot(
            ui::field::interactive(
                &line.label,
                ui::field::Beside {
                    error: &unread,
                    ..Default::default()
                },
                Value::Plain(&channel(app, &line)),
                lit(app, &update),
                palette,
                press(&update),
                None,
            ),
            &update,
        );
        let secondary = hot(
            ui::button::sized(
                tr("Skip this version").into(),
                None,
                ui::button::Look::Secondary,
                lit(app, &skip),
                palette,
                Some(press(&skip)),
                Some(SKIP_WIDTH),
            ),
            &skip,
        );
        return row![container(primary).width(Length::Fill), secondary]
            .spacing(tokens::SPACE_2)
            .align_y(iced::Alignment::Center)
            .into();
    }
    if line.key == "extension-info" {
        return super::workspace::action(app, &key(&line.key), "About", palette);
    }
    if line.key == "default-runtime"
        && let Some(row) = app
            .settings_page
            .find("compatibility.default_runtime", &app.settings)
    {
        return super::setting_row(app, row, palette);
    }
    if let Some(view) = super::store_panel::readonly_view(app, &line.key, palette) {
        return view;
    }
    if let Some(view) = super::ext_sources::row(app, &line, palette) {
        return view;
    }
    if let Some(view) = super::runtime::version_row(app, &line, palette) {
        return view;
    }
    if let Some(view) = super::runtime::job(app, &line, palette) {
        return view;
    }
    let language = app.language;
    let focus = key(&line.key);
    let lit = lit(app, &focus);
    let label = i18n::t(language, &line.label);
    if line.enabled
        && let Some(view) = super::editor::view(app, &focus, &label, &line.value, palette)
    {
        return view;
    }
    let help = i18n::t(language, &line.help);
    let failed = app.settings_page.pages.errors.contains_key(&line.key);
    let on_press = (line.enabled && line.kind != Kind::Info).then(|| press(&focus));
    if !failed && leads(&line.key) {
        return super::workspace::action(app, &focus, &label, palette);
    }
    if let Some(value) = place(&line) {
        let beside = ui::field::Beside {
            error: if failed { &help } else { "" },
            ..Default::default()
        };
        let mut ink = palette;
        if !line.enabled && line.key.starts_with("loc:rm:") {
            ink.surface = tokens::mix(palette.bg, palette.surface, 0.45);
            ink.fg = tokens::mix(palette.bg, palette.fg, 0.5);
        }
        return hot(
            ui::field::interactive(&label, beside, value, lit, ink, press(&focus), None),
            &focus,
        );
    }
    if let Kind::Switch(on) = line.kind
        && let Some(id) = line.key.strip_prefix("src:on:")
        && !failed
    {
        return super::sources::source(app, &line, on, id, palette);
    }
    if line.key == "ext:none" {
        return container(
            text(label)
                .size(tokens::TYPE_14)
                .font(tokens::FONT)
                .color(palette.muted)
                .line_height(iced::Pixels(none_height())),
        )
        .width(Length::Fill)
        .into();
    }
    if line.key.starts_with("download:") {
        let words = column![
            text(label)
                .font(tokens::face(650))
                .size(tokens::TYPE_14)
                .line_height(iced::Pixels(tokens::FIELD_LINE))
                .shaping(text::Shaping::Advanced),
            ui::motion::baseline(
                text(help)
                    .size(tokens::TYPE_12)
                    .font(tokens::FONT)
                    .line_height(iced::Pixels(tokens::SPACE_4))
                    .shaping(text::Shaping::Advanced)
                    .wrapping(text::Wrapping::None)
                    .color(palette.muted),
                tokens::LINE
            )
        ]
        .spacing(tokens::SPACE_1);
        let action = if let Some(activate) = on_press {
            let word = text(tr("Download"))
                .size(tokens::TYPE_14)
                .font(tokens::FONT_BOLD)
                .shaping(text::Shaping::Advanced);
            let body = row![
                ui::icon("download", tokens::TYPE_16, palette.fg),
                ui::motion::baseline(word, tokens::LINE)
            ]
            .align_y(iced::Alignment::Center)
            .spacing(tokens::SPACE_2);
            let button = crate::accessibility::button(container(body).center_y(tokens::SPACE_10))
                .padding([0., tokens::SPACE_4 + tokens::LINE])
                .on_press(activate)
                .style(move |_, status| iced::widget::button::Style {
                    background: Some(
                        if status == iced::widget::button::Status::Active {
                            palette.raised
                        } else {
                            palette.accent_soft
                        }
                        .into(),
                    ),
                    text_color: palette.fg,
                    border: Border {
                        width: tokens::LINE,
                        color: tokens::SECONDARY_BORDER,
                        radius: tokens::RADIUS_CONTROL.into(),
                    },
                    ..Default::default()
                });
            ui::motion::animate(
                button,
                ui::motion::Effect::Control,
                lit,
                true,
                iced::Color::TRANSPARENT,
            )
        } else {
            Space::new().into()
        };
        let content = row![
            words.width(Length::Fill),
            ui::motion::baseline(
                text(line.value.clone())
                    .font(tokens::face(650))
                    .size(tokens::TYPE_14)
                    .shaping(text::Shaping::Advanced)
                    .color(palette.fg),
                tokens::LINE
            ),
            action
        ]
        .spacing(tokens::SPACE_4)
        .align_y(iced::Alignment::Center);
        return hot(
            container(content)
                .padding(iced::Padding {
                    left: tokens::SPACE_5 + tokens::LINE,
                    right: tokens::FIELD_PAD,
                    ..Default::default()
                })
                .center_y(DOWNLOAD_HEIGHT)
                .style(move |_| ui::row::plain(ui::row::Ground::focus(lit), palette))
                .into(),
            &focus,
        );
    }
    let drawn = match line.kind {
        Kind::Switch(on) => ui::row::switch_row(
            &focus,
            label,
            on,
            if failed { &help } else { "" },
            lit,
            palette,
            on_press,
        ),
        Kind::Secret => {
            let setting = line.key.clone();
            let typed = app
                .settings_page
                .pages
                .secrets
                .0
                .get(&line.key)
                .cloned()
                .unwrap_or_default();
            // `secure`: the field draws dots, never the key.
            let mut field =
                ui::field::input(&i18n::t(language, &line.value), &typed, false, palette)
                    .id(focus.clone())
                    .secure(true)
                    .width(tokens::TEXT_FIELD_WIDTH)
                    .padding([tokens::SPACE_1, tokens::SPACE_2]);
            if line.enabled {
                field = field
                    .on_input(move |v| Message::Settings(Msg::Secret(setting.clone(), v)))
                    .on_submit(Message::Settings(Msg::SubmitSecret(line.key.clone())));
            }
            let ink = if failed {
                palette.danger
            } else {
                palette.muted
            };
            let field = crate::accessibility::entry(
                field,
                &label,
                accesskit::Role::PasswordInput,
                None,
                line.enabled,
            );
            let note = text(help.clone()).size(tokens::TYPE_12).color(ink);
            let note = if failed {
                crate::accessibility::alert(note, || help)
            } else {
                note.into()
            };
            let words = column![text(label).size(tokens::TYPE_14).color(palette.fg), note,];
            container(
                row![words, Space::new().width(Length::Fill), field]
                    .align_y(iced::Alignment::Center),
            )
            .height(tokens::ROW_HEIGHT)
            .center_y(tokens::ROW_HEIGHT)
            .padding([tokens::SPACE_2, tokens::SPACE_3])
            .style(move |_| container::Style {
                background: lit.then_some(Background::Color(tokens::FOCUS_TINT)),
                border: Border {
                    radius: tokens::RADIUS_CONTROL.into(),
                    ..Default::default()
                },
                ..Default::default()
            })
            .into()
        }
        Kind::Action | Kind::Info => {
            let value = words(app, &line);
            let end = if value == LEADS_ON {
                ui::row::End::opens("")
            } else {
                ui::row::End::value(value)
            };
            let mut row = ui::row::Row::new(label, end, lit);
            row.note = if failed {
                ui::row::failed(&help, palette)
            } else {
                (!help.is_empty()).then(|| ui::row::note(help, palette.muted))
            };
            row.view(palette, on_press)
        }
    };
    hot(drawn, &focus)
}

/// The page's own groups, drawn like its registry groups.
pub fn groups<'a>(app: &'a App, category: &str, palette: Palette) -> Vec<Element<'a, Message>> {
    if app.settings_page.subpage.is_some() {
        return Vec::new();
    }
    super::store_panel::blocks(app, category)
        .into_iter()
        .map(|block| {
            let rows: Vec<_> = block
                .lines
                .into_iter()
                .filter(|l| !l.key.starts_with("cancel:") && l.key != "ext:skip")
                .filter(|l| super::ext_sources::row_key(&key(&l.key)) != Some(true))
                .map(|l| line_view(app, l, palette))
                .collect();
            let title = i18n::t(app.language, &block.title);
            if category == "Extensions"
                && app.settings_page.pages.detail.is_some()
                && !title.is_empty()
            {
                super::workspace::group(&title.to_lowercase(), title, rows, palette)
            } else if matches!(
                block.title.as_str(),
                "downloads.locations" | "downloads.gameFolders" | "downloads.setupCopies"
            ) {
                super::workspace::group("folder", title, rows, palette)
            } else {
                ui::row::group(title, rows, palette)
            }
        })
        .collect()
}
