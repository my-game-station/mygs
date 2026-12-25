//! The page of one recomp, emulator or extension: what it is, what its project says about it,
//! Install, and behind it every version and the readme.
use super::front::first_of;
use super::*;
use crate::state::ext_store::{Reading, Written};
use crate::state::markdown::{self, Kind};
use crate::ui::game_card;
use iced::widget::column;

const SCROLL: &str = "extstore-details";
pub(super) const READING: &str = "extstore-reading";
const READ: &str = "extstore:read:";
/// Lines of the newest release's notes; every version has them all.
const NOTES: usize = 6;

/// 4576 as 4,576, and from a hundred thousand on as 213K.
pub(super) fn grouped(n: u64) -> String {
    if n >= 100_000 {
        return format!("{}K", n / 1000);
    }
    let digits = n.to_string();
    match digits.len() {
        ..=3 => digits,
        len => format!("{},{}", &digits[..len - 3], &digits[len - 3..]),
    }
}

/// What is told of the open repository; null until it answers.
fn about<'a>(app: &'a App, item: &Value) -> &'a Value {
    let told = app.store.state.about.get(&string(&item["repository"]));
    told.unwrap_or(&Value::Null)
}

/// What it wrote, as lines.
fn wrote<'a>(app: &'a App, item: &Value) -> Option<&'a Written> {
    app.store.state.written.get(&string(&item["repository"]))
}

fn releases(about: &Value) -> &[Value] {
    about["releases"].as_array().map_or(&[], Vec::as_slice)
}

/// The version an install takes: the newest that is no test version, else the newest.
fn newest(about: &Value) -> Option<(usize, &Value)> {
    let mut all = releases(about).iter().enumerate();
    let first = all.clone().next();
    all.find(|(_, r)| r["prerelease"] != true).or(first)
}

fn date(value: &Value) -> String {
    let date = string(value);
    let day = date.get(..10).unwrap_or(&date).to_owned();
    plain_date(&day).unwrap_or(day)
}

/// The pages behind this one that there is something for.
fn readings(about: &Value) -> Vec<(Reading, &'static str, &'static str, &'static str)> {
    let all = [
        (Reading::Versions, "versions", "clock", "extstore.versions"),
        (Reading::Readme, "readme", "list", "extstore.readme"),
    ];
    let there = |reading: &Reading| match reading {
        Reading::Versions => !releases(about).is_empty(),
        Reading::Readme => about["readme"]
            .as_str()
            .is_some_and(|text| !text.is_empty()),
    };
    all.into_iter().filter(|(r, ..)| there(r)).collect()
}

/// The controls after Install, in reading order.
pub(super) fn keys(app: &App, item: &Value) -> Vec<String> {
    let readings = readings(about(app, item)).into_iter();
    let readings = readings.map(|(_, id, ..)| format!("{READ}{id}"));
    let sources = source_ids(item).into_iter();
    readings
        .chain(sources.map(|(id, _)| format!("{SOURCE}{id}")))
        .collect()
}

pub(super) fn read(app: &mut App, key: &str) -> bool {
    let reading = match key.strip_prefix(READ) {
        Some("versions") => Reading::Versions,
        Some("readme") => Reading::Readme,
        _ => return false,
    };
    app.store.state.reading = Some(reading);
    true
}

pub(super) fn reading_key(reading: Reading) -> String {
    let id = match reading {
        Reading::Versions => "versions",
        Reading::Readme => "readme",
    };
    format!("{READ}{id}")
}

fn words<'a>(words: String, size: f32, ink: iced::Color) -> iced::widget::Text<'a> {
    let side = ui::start(&words);
    text(ui::words(words))
        .size(size)
        .align_x(side)
        .shaping(text::Shaping::Advanced)
        .wrapping(text::Wrapping::WordOrGlyph)
        .color(ink)
}

fn written<'a>(lines: &[markdown::Line], p: Palette) -> Element<'a, Message> {
    let lines = lines.iter().map(|line| match line.kind {
        Kind::Heading => words(line.text.clone(), tokens::TYPE_16, p.fg)
            .font(tokens::FONT_BOLD)
            .into(),
        Kind::Text => words(line.text.clone(), tokens::TYPE_14, p.fg).into(),
        Kind::Item => row![
            words("•".into(), tokens::TYPE_14, p.muted),
            words(line.text.clone(), tokens::TYPE_14, p.fg).width(Length::Fill)
        ]
        .spacing(tokens::SPACE_2)
        .into(),
    });
    column(lines).spacing(tokens::SPACE_2).into()
}

/// The description, and apart from it the sentences that say what it needs.
fn needs(description: &str) -> (String, String) {
    let sentences = description.split_inclusive(". ");
    let (needs, about): (Vec<&str>, Vec<&str>) = sentences.partition(|s| s.starts_with("Needs "));
    let join = |parts: Vec<&str>| parts.concat().trim().to_owned();
    (join(about), join(needs))
}

fn install<'a>(app: &'a App, item: &Value, p: Palette) -> Element<'a, Message> {
    let t = |key: &str| i18n::t(app.language, key);
    let installed = item["installed"] == true;
    let work = state_of(app, item).filter(|_| !installed);
    let again = refused(app, item).is_some() && !app.store.state.source_refused;
    let next = next::of_entry(app, item);
    let label = match (work, next) {
        (Some(state), _) => t(state),
        (_, Some(step)) => step.words(app),
        _ if installed => t("extstore.open"),
        _ if again => t("common.retry"),
        _ => t("extstore.install"),
    };
    let look = if again {
        ui::button::Look::Secondary
    } else {
        ui::button::Look::Primary
    };
    let icon = match work {
        Some(_) => Some("loader-circle"),
        None if installed => next.map(next::Step::icon),
        None => Some("download"),
    };
    // At work it keeps its focus; a press does nothing, the state takes one job at a time.
    let on = lit(app, INSTALL);
    let button = ui::button::action(label, icon, look, on, p, Some(send(INSTALL)));
    ui::found(INSTALL, hot(button, INSTALL))
}

fn refused<'a>(app: &'a App, item: &Value) -> Option<&'a String> {
    let line = app.store.state.line.as_ref();
    let line = line.filter(|(of, _)| item["repository"] == **of);
    line.map(|(_, code)| code)
}

fn head<'a>(app: &'a App, item: &'a Value, p: Palette) -> Element<'a, Message> {
    let filled = |field: &str| Some(string(&item[field])).filter(|v| !v.is_empty());
    let by = filled("publisher");
    let by = by.map(|name| i18n::t_with(app.language, "extstore.by", &[("name", &name)]));
    let kind = string(&item["type"]);
    let kind = KINDS.contains(&kind.as_str());
    let kind = kind.then(|| {
        i18n::t(
            app.language,
            &format!("extstore.type.{}", string(&item["type"])),
        )
    });
    let of: Vec<String> = [filled("game").or(kind), by]
        .into_iter()
        .flatten()
        .collect();
    let platform = filled("origin");
    let platform = platform.map(|name| game_card::platform(&name, true, tokens::SECTION_COUNT, p));
    let features = item["features"].as_array().into_iter().flatten();
    let features = features.filter_map(Value::as_str);
    let features = features.map(|f| game_card::tag(f.to_owned(), p.fg));
    let tags = row![]
        .push(platform)
        .extend(features)
        .spacing(tokens::SPACE_2)
        .align_y(iced::Alignment::Center);
    let icon = entry::picture(
        app.store.art.get(&image(item, "icon")),
        kind_icon(&item["type"]),
        Size::new(tokens::RECOMP_ICON, tokens::RECOMP_ICON),
        p,
    );
    let side = column![
        title(string(&item["name"]), p),
        words(of.join(" · "), tokens::TYPE_14, p.muted),
        tags.wrap().vertical_spacing(tokens::SPACE_2),
    ]
    .spacing(tokens::SPACE_2)
    .width(Length::Fill);
    let head = row![icon, side]
        .spacing(tokens::SPACE_5)
        .align_y(iced::Alignment::Center);
    let action = install(app, item, p);
    let head: Element<'a, Message> = if wide(app) {
        head.push(action).into()
    } else {
        column![head, action].spacing(tokens::SPACE_4).into()
    };
    let refused = refused(app, item).map(|code| {
        let line = i18n::t(app.language, &code_key(code));
        let shown: Element<'a, Message> = words(line.clone(), tokens::TYPE_14, p.danger).into();
        crate::accessibility::alert(shown, || line)
    });
    column![head].push(refused).spacing(tokens::SPACE_3).into()
}

fn wide(app: &App) -> bool {
    app.window_size.width > tokens::NAV_NARROW
}

fn stats<'a>(app: &'a App, item: &Value, p: Palette) -> Option<Element<'a, Message>> {
    let about = about(app, item);
    let newest = newest(about).map(|(_, release)| release);
    let updated = newest.map(|r| date(&r["published_at"]));
    let stars = about["stars"].as_u64().or(item["stars"].as_u64());
    let size = item["size"].as_f64().filter(|size| *size > 0.);
    let facts = [
        ("extstore.version", newest.map(|r| string(&r["tag"]))),
        (
            "extstore.updated",
            updated.or_else(|| Some(date(&item["updated"]))),
        ),
        (
            "extstore.downloads",
            about["downloads"].as_u64().map(grouped),
        ),
        ("extstore.stars", stars.map(grouped)),
        (
            "extstore.size",
            size.map(crate::state::downloads::format_bytes),
        ),
    ];
    let facts = facts.into_iter().filter_map(|(name, value)| {
        let value = value.filter(|value| !value.is_empty())?;
        Some((i18n::t(app.language, name), value))
    });
    let facts: Vec<_> = facts.collect();
    (!facts.is_empty()).then(|| game_card::stats(facts, p))
}

/// Every version with its notes, or the readme.
fn reading<'a>(app: &'a App, item: &Value, reading: Reading, p: Palette) -> Element<'a, Message> {
    let about = about(app, item);
    let Some(wrote) = wrote(app, item) else {
        return Space::new().into();
    };
    match reading {
        Reading::Readme => written(&wrote.readme, p),
        Reading::Versions => column(releases(about).iter().zip(&wrote.notes).map(
            |(release, notes)| {
                let test = release["prerelease"] == true;
                let test = test.then(|| i18n::t(app.language, "extstore.testVersion"));
                let name = [
                    Some(string(&release["tag"])),
                    Some(date(&release["published_at"])),
                    test,
                ];
                let name: Vec<String> = name
                    .into_iter()
                    .flatten()
                    .filter(|n| !n.is_empty())
                    .collect();
                game_card::panel(Some(name.join(" · ")), written(notes, p), p)
            },
        ))
        .spacing(tokens::SPACE_4)
        .into(),
    }
}

pub(super) fn view<'a>(app: &'a App, item: &'a Value, p: Palette) -> Element<'a, Message> {
    let t = |key: &str| i18n::t(app.language, key);
    let inset = geometry(app).inset;
    let state = &app.store.state;
    let about = about(app, item);
    let back = match state.reading {
        Some(_) => string(&item["name"]),
        None => match &state.game {
            Some(game) => first_of(app, game, "game").unwrap_or_default(),
            None if app.store.finding => t("footer.search"),
            None => front::mode_label(app, state.choice().mode),
        },
    };
    let page: Element<'a, Message> = if let Some(of) = state.reading {
        let page = container(reading(app, item, of, p)).max_width(tokens::STORE_TEXT);
        page.into()
    } else {
        let gap = tokens::SPACE_5;
        let description = item["description"].as_str().unwrap_or_default();
        let (said, needs) = needs(description);
        let plain = |line: String| words(line, tokens::TYPE_14, p.fg).into();
        let panel = |key: &str, content| game_card::panel(Some(t(key)), content, p);
        let said = (!said.is_empty()).then(|| panel("extstore.about", plain(said)));
        let news = newest(about).and_then(|(at, release)| {
            let lines = wrote(app, item)?.notes.get(at)?;
            let lines = &lines[..lines.len().min(NOTES)];
            let tag = string(&release["tag"]);
            let title = i18n::t_with(app.language, "extstore.newIn", &[("version", &tag)]);
            (!lines.is_empty()).then(|| game_card::panel(Some(title), written(lines, p), p))
        });
        let needs = (!needs.is_empty()).then(|| panel("extstore.needs", plain(needs)));
        let links = readings(about).into_iter().map(|(_, id, _, name)| {
            let key = format!("{READ}{id}");
            let row =
                ui::row::Row::new(t(name), ui::row::End::opens(String::new()), lit(app, &key));
            ui::found(&key, hot(row.view(p, Some(send(&key))), &key))
        });
        let sources = source_ids(item).into_iter().map(|(id, name)| {
            let key = format!("{SOURCE}{id}");
            let shown = if item["source"] == id {
                t("extstore.shown")
            } else {
                String::new()
            };
            let row = ui::row::Row::new(name, ui::row::End::value(shown), lit(app, &key));
            ui::found(&key, hot(row.view(p, Some(send(&key))), &key))
        });
        let sources: Vec<_> = sources.collect();
        let sources = (!sources.is_empty()).then(|| ui::row::group(t("extstore.from"), sources, p));
        let main = column![].push(said).push(news).spacing(gap);
        let side = column![]
            .push(needs)
            .push(column(links).spacing(tokens::SPACE_2))
            .push(sources)
            .spacing(gap);
        let parts: Element<'a, Message> = if wide(app) {
            row![
                main.width(Length::FillPortion(5)),
                side.width(Length::FillPortion(3))
            ]
            .spacing(gap)
            .into()
        } else {
            column![main, side].spacing(gap).into()
        };
        column![head(app, item, p)]
            .push(stats(app, item, p))
            .push(parts)
            .spacing(gap)
            .into()
    };
    let id = if state.reading.is_some() {
        READING
    } else {
        SCROLL
    };
    let page = container(page).width(Length::Fill).padding(iced::Padding {
        left: inset,
        right: inset,
        top: tokens::SPACE_2,
        bottom: tokens::SPACE_8,
    });
    let page = scrollable(page)
        .id(id)
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::hidden(),
        ))
        .width(Length::Fill)
        .height(Length::Fill);
    let back = ui::button::back(back, p, send(BACK));
    column![
        container(hot(back, BACK))
            .padding([0., inset])
            .center_y(tokens::TOOL_SIZE),
        Space::new().height(tokens::SPACE_4),
        ui::motion::follow(page, app.shown_focus(), true),
    ]
    .into()
}

#[test]
fn a_description_gives_what_it_needs_apart_and_numbers_are_grouped() {
    let (about, need) = needs("Native PC version. Needs your own file. Fast.");
    assert_eq!(
        (&*about, &*need),
        ("Native PC version. Fast.", "Needs your own file.")
    );
    let all = [7, 999, 4576, 99_999, 213_400].map(grouped);
    assert_eq!(all, ["7", "999", "4,576", "99,999", "213K"]);
}
