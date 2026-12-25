mod resize;
mod tilt;
use super::*;
use crate::i18n::{tr, tr_with};
use crate::state::game_page::Tone;
use crate::ui::motion::depth::{self, Slot};
use iced::widget::column;

/// The buttons with the line under them: what a question says comes into view with its answers.
pub(crate) const BUTTONS: &str = "game:buttons";

pub(crate) fn hero_button<'a>(app: &'a App, hero: &Hero, palette: Palette) -> Element<'a, Message> {
    let key = hero.key();
    let lit = lit(app, &key)
        || (app.focus.focused.as_deref() == Some(key.as_str())
            && app.panel.is_none()
            && !app.input.hovering(&key));
    let on = |enabled: bool| enabled.then(|| press_msg(&key));
    // The Downloads row's own action, as the save-job buttons run theirs.
    let job = |key: &str| {
        (!app.game.busy && app.downloads.acting == 0)
            .then(|| Message::Downloads(crate::views::downloads::Msg::Press(key.to_owned())))
    };
    let large = |label: String, icon: Option<&str>, look, lit, palette, on| {
        ui::button::Action {
            large: true,
            look,
            width: None,
        }
        .view(label, icon, lit, palette, on)
    };
    let button = match hero {
        Hero::Play {
            label,
            enabled,
            loading,
        } => {
            let icon = if *loading { "loader-circle" } else { "play" };
            // Beside Rebuild, which comes first.
            let second = !loading
                && current(app).is_some_and(|g| {
                    !g.running() && crate::state::game_page::setup_action(g).is_some()
                });
            large(
                (*label).into(),
                Some(icon),
                if second {
                    Look::Secondary
                } else {
                    Look::Primary
                },
                lit,
                palette,
                on(*enabled),
            )
        }
        Hero::Cancel => large(
            tr("Cancel").into(),
            None,
            Look::Secondary,
            lit,
            palette,
            on(!app.game.busy),
        ),
        Hero::Choice(_, label, primary) => {
            let look = if *primary {
                Look::Primary
            } else {
                Look::Secondary
            };
            large(label.clone(), None, look, lit, palette, on(!app.game.busy))
        }
        Hero::Download { enabled } => large(
            tr("Download").into(),
            Some("download"),
            Look::Primary,
            lit,
            palette,
            on(*enabled),
        ),
        Hero::Needs(label) => large(
            label.clone(),
            Some("circle-alert"),
            Look::Primary,
            lit,
            palette,
            None,
        ),
        Hero::Choose => large(
            crate::i18n::t(app.language, "game.choose"),
            Some("folder"),
            Look::Primary,
            lit,
            palette,
            on(!app.game.choosing),
        ),
        Hero::Setup(action) => {
            let label = if *action == "build" {
                "game.setup"
            } else {
                "game.rebuild"
            };
            large(
                crate::i18n::t(app.language, label),
                Some("wrench"),
                Look::Primary,
                lit,
                palette,
                on(!app.game.choosing),
            )
        }
        Hero::SetupOptions => large(
            crate::i18n::t(app.language, "game.setupOptions"),
            Some("sliders-horizontal"),
            Look::Secondary,
            lit,
            palette,
            on(true),
        ),
        Hero::Job {
            action, primary, ..
        } => {
            let (label, icon) = toggle_words(action);
            let look = if *primary {
                Look::Primary
            } else {
                Look::Secondary
            };
            large(label.into(), Some(icon), look, lit, palette, job(&key))
        }
        Hero::JobCancel(_) => large(
            tr("Cancel").into(),
            Some("x"),
            Look::Secondary,
            lit,
            palette,
            job(&key),
        ),
        Hero::Variants(count) => large(
            tr_with("Variants {n}", &[("n", &count)]),
            Some("layers"),
            Look::Secondary,
            lit,
            palette,
            on(!app.game.busy),
        ),
        Hero::CloseGame { enabled } => large(
            tr("Close game").into(),
            Some("x"),
            Look::Danger,
            lit,
            palette,
            on(*enabled),
        ),
        Hero::More => large(
            tr("More").into(),
            Some("more-horizontal"),
            Look::Secondary,
            lit,
            palette,
            on(!app.game.busy),
        ),
        Hero::Favorite => {
            let favorite = current(app)
                .and_then(|g| title_of(app, &g.key()))
                .is_some_and(|t| app.library.marked(&t, Mark::Favorite));
            favorite_button(favorite, lit, palette, press_msg(&key))
        }
    };
    let button = if matches!(hero, Hero::Play { .. }) {
        depth::mark(Slot::Play, button)
    } else {
        button
    };
    hot(button, &key)
}

pub(crate) fn favorite_button<'a>(
    favorite: bool,
    lit: bool,
    palette: Palette,
    press: Message,
) -> Element<'a, Message> {
    let ink = if favorite {
        palette.favorite
    } else {
        palette.fg
    };
    crate::input::grow(
        crate::accessibility::button(
            container(if favorite {
                ui::glyph(crate::icons::favorite(), tokens::SECTION_HEIGHT, ink)
            } else {
                ui::icon("heart", tokens::SECTION_HEIGHT, ink)
            })
            .center(tokens::BUTTON_LARGE_HEIGHT),
        )
        .name(|| {
            if favorite {
                tr("Remove from Favorites").into()
            } else {
                tr("Add to Favorites").into()
            }
        })
        .state(|spec| spec.checked = Some(favorite))
        .padding(0)
        .on_press(press)
        .style(move |_, status| iced::widget::button::Style {
            background: Some(Background::Color(
                if status == iced::widget::button::Status::Pressed {
                    palette.accent.scale_alpha(0.35)
                } else if status == iced::widget::button::Status::Hovered {
                    tokens::SECONDARY_HOVER
                } else {
                    palette.raised
                },
            )),
            border: Border {
                radius: tokens::RADIUS_CONTROL.into(),
                ..Default::default()
            },
            ..Default::default()
        }),
        lit,
    )
}

/// The page itself (`GameDetail`): Back, the hero (title, facts, actions, step bar), the
/// play record; the panel or the Variants sheet slides over it.
pub fn view(app: &App) -> Element<'_, Message> {
    let palette = tokens::DARK;
    let Some(game) = current(app) else {
        return Space::new().into();
    };
    let count = variants(app, &game.key()).len();
    let mut hero_buttons = row![]
        .spacing(tokens::SPACE_3)
        .align_y(iced::Alignment::Center);
    for hero in super::download::heroes(app, game, count) {
        if hero == Hero::More
            && let Some(job) = save_jobs::current_job(app, game)
        {
            for (key, label) in save_jobs::buttons(job) {
                let icon = if key.ends_with(":cancel") {
                    "x"
                } else {
                    "rotate-cw"
                };
                let msg = Message::Downloads(crate::views::downloads::Msg::Press(key.clone()));
                hero_buttons = hero_buttons.push(hot(
                    ui::button::Action {
                        look: Look::Secondary,
                        width: None,
                        large: true,
                    }
                    .view(
                        label,
                        Some(icon),
                        lit(app, &key),
                        palette,
                        Some(msg),
                    ),
                    &key,
                ));
            }
        }
        if hero == Hero::More
            && let Some(item) = source_button(app, game)
        {
            let key = "game:source";
            hero_buttons = hero_buttons.push(icons::with_icon(
                app,
                &item["icon"],
                hot(
                    ui::button::Action {
                        look: Look::Secondary,
                        width: None,
                        large: true,
                    }
                    .view(
                        item["label"].as_str().unwrap_or_default().into(),
                        None,
                        lit(app, key),
                        palette,
                        (!app.game.busy).then(|| press_msg(key)),
                    ),
                    key,
                ),
            ));
        }
        hero_buttons = hero_buttons.push(hero_button(app, &hero, palette));
    }
    let name = title_of(app, &game.key())
        .map(|t| {
            let shown = t
                .variants
                .iter()
                .position(|&i| app.library.games[i].key() == game.key());
            titles::title_name(
                &app.library.games,
                &t,
                shown.map_or(t.first, |p| t.variants[p]),
            )
        })
        .unwrap_or_else(|| game.title.clone());
    let p = palette;
    let art = app.covers.art.get(&game.key());
    let dot = container(Space::new())
        .width(tokens::STATUS_GAP)
        .height(tokens::STATUS_GAP)
        .style(move |_| container::Style {
            background: Some(if game.online { p.ok } else { p.muted }.into()),
            border: Border {
                radius: tokens::RADIUS_ROUND.into(),
                ..Default::default()
            },
            ..Default::default()
        });
    let caption = |s: String| {
        text(s)
            .font(tokens::face(750))
            .size(tokens::TYPE_12)
            .color(p.muted)
    };
    let origin = row![
        icons::mark(app, game, tokens::SWATCH),
        caption(game.source_name().to_owned()),
        container(dot).padding(iced::Padding {
            left: tokens::SPACE_2 + tokens::LINE * 2.,
            ..Default::default()
        }),
        caption(app.library.host_name(&game.host_id))
    ]
    .align_y(iced::Alignment::Center)
    .spacing(tokens::SPACE_2);
    let listed = super::download::listed(app, game);
    let mut facts = row![]
        .spacing(tokens::SPACE_4)
        .align_y(iced::Alignment::Center);
    // The download's own status replaces Not installed. A start tells its own steps, and the
    // line keeps its height meanwhile.
    let own = !game.online || game.installed() || listed.is_none();
    if let Some(chip) = status(app, game, p).filter(|_| own) {
        facts = facts.push(chip);
    }
    let line = Space::new().height(if own { tokens::SECTION_HEIGHT } else { 0. });
    if game.host_id == "local" && game.raw["update_available"] == true {
        facts = facts.push(chip(tr("Update available").into(), "arrow-up", p.info))
    }
    let mut details = vec![];
    if let Some(serial) = game.text("serial") {
        details.push(serial.to_owned())
    }
    if let Some(v) = version(&game.raw["version"]) {
        details.push(tr_with("Version {v}", &[("v", &v)]))
    }
    if let Some(job) = save_jobs::current_job(app, game) {
        details.push(save_jobs::status(job))
    }
    for v in details {
        facts = facts.push(text(v).size(tokens::TYPE_12).color(p.muted))
    }
    let width = app.window_size.width;
    let margin = ((width - tokens::SPACE_5) * 0.043).clamp(tokens::SPACE_4, tokens::PAGE_MAX_INSET);
    let card_width = (width - margin * 2. - tokens::SPACE_5)
        .round()
        .clamp(1., 4096.) as u32;
    let words = text(ui::words(name.clone()))
        .font(tokens::GAME_FONT)
        .align_x(ui::start(&name))
        .size(tokens::TYPE_28)
        .line_height(iced::Pixels(tokens::TYPE_28 * 1.15))
        .color(p.fg);
    // The Shelf's own size, so that a logo stays as it is when its page opens.
    let logo_width = (card_width as f32 * 0.5).min(tokens::HERO_LOGO_WIDTH);
    let logo_height = tokens::HERO_LOGO_HEIGHT;
    let mut copy = column![
        origin,
        Space::new().height(tokens::TYPE_14),
        ui::motion::layer(
            crate::views::library::logo::heading(app, game, name, logo_width, logo_height, words),
            ui::motion::Effect::Sharp
        ),
        Space::new().height(tokens::TYPE_14),
        row![line, facts].align_y(iced::Alignment::Center)
    ]
    .width(Length::Fill);
    // One input to choose: its help sits under the label.
    if let [input] = crate::state::game_page::inputs_to_choose(game, listed).as_slice()
        && let Some(help) = input["help"].as_str()
    {
        copy = copy
            .push(Space::new().height(tokens::SPACE_2))
            .push(text(help.to_owned()).size(tokens::TYPE_14).color(p.muted));
    }
    if let Some(refused) = app.game.refused.get(&game.key()) {
        // The host's own words are no catalogue key and stay as they are.
        let line = crate::i18n::t(app.language, &refused.words);
        copy = copy
            .push(Space::new().height(tokens::SPACE_2))
            .push(crate::accessibility::alert(
                text(line.clone()).size(tokens::TYPE_14).color(p.danger),
                || line,
            ));
    }
    if let Some(status) = super::download::status(app, game, p) {
        copy = copy.push(Space::new().height(tokens::SPACE_4)).push(status);
    }
    if let Some(status) = setup::status(app, p) {
        copy = copy.push(Space::new().height(tokens::SPACE_4)).push(status);
    }
    if let Some(line) = app.game.uninstall_error.get(&game.key()) {
        copy = copy
            .push(Space::new().height(tokens::SPACE_4))
            .push(crate::accessibility::alert(
                text(line.clone()).size(tokens::TYPE_14).color(p.danger),
                || line.clone(),
            ));
    }
    let mut buttons = column![ui::motion::layer(
        hero_buttons.wrap().vertical_spacing(tokens::SPACE_3),
        ui::motion::Effect::Places(&app.game.button_places),
    )];
    let starts = launches(app, game);
    if starts {
        buttons = buttons.push(play_status(app, game, p))
    } else if let Some(line) = question(app, game, p) {
        buttons = buttons.push(line)
    }
    copy = copy
        .push(Space::new().height(tokens::SPACE_6 + tokens::LINE))
        .push(container(buttons).id(BUTTONS));
    // What a start tells hangs below, in the card's lower margin: the text is centred without
    // it, so the button stays under the finger that pressed it. A question has its own buttons.
    let asks = app.game.launch.as_ref().is_some_and(|l| l.choice.is_some());
    let hangs = if starts && !asks {
        tokens::PLAY_STATUS_HEIGHT
    } else {
        0.
    };
    let copy = container(copy).padding(iced::Padding::ZERO.bottom(-hangs));
    // A downloading game's page is in colour (`GameHero.svelte` `dimmed`).
    let dimmed = !game.online || (!game.installed() && listed.is_none());
    let (shade, portrait, unshadowed) = backdrop(art, p, dimmed, card_width);
    let mut content = row![copy]
        .align_y(iced::Alignment::Center)
        .spacing(tokens::SPACE_8 + 3. * tokens::LINE);
    if width > 550. {
        let (w, h) = if width <= 800. {
            (110., 147.)
        } else if width <= 1100. {
            (135., 180.)
        } else if width >= 1550. {
            (195., 260.)
        } else {
            (160., 213.)
        };
        // `.detail-cover.icon-art` is square.
        let h = if matches!(art, Some(Art::Icon(_))) {
            w
        } else {
            h
        };
        let source = match art {
            Some(Art::Image(_) | Art::Icon(_)) => portrait,
            None => Some(fallback(dimmed)),
            Some(Art::Svg(_)) => None,
        };
        // The stand-in ground is already grey when dimmed.
        let turned = source.and_then(|s| tilt::cover(&s, w, h, dimmed && art.is_some()));
        let cover: Element<'_, Message> = match turned {
            Some(turned) => {
                // The layout box stays the cover's; the turned corners and shadow spill out.
                let turned = ui::spill(turned, iced::Size::new(w, h), tilt::PAD);
                if art.is_none() {
                    stack![
                        turned,
                        container(ui::icon(
                            "gamepad-2",
                            tokens::SPACE_12 + tokens::TYPE_28,
                            if dimmed {
                                tokens::DARK.muted
                            } else {
                                tokens::DARK.fg
                            }
                        ))
                        .center_x(w)
                        .center_y(h)
                    ]
                    .into()
                } else {
                    turned
                }
            }
            None => container(ui::cover::cover(art, &game.title, w, p))
                .height(h)
                .clip(true)
                .into(),
        };
        let cover = if let Some(art) = art
            && let Some(title) = title_of(app, &game.key())
        {
            depth::mark(
                Slot::Frame {
                    key: depth::identity(&title.key),
                    art,
                    focused: false,
                    dim: dimmed,
                },
                cover,
            )
        } else {
            cover
        };
        content = content.push(ui::motion::layer(cover, ui::motion::Effect::Sharp))
    }

    let height = 300.;
    let background = |h| {
        image(h)
            .width(Length::Fill)
            .height(Length::Fill)
            .content_fit(ContentFit::Fill)
            .border_radius(tokens::RADIUS_CARD)
    };
    // At least 300 tall; a logo and a download grow it (`min-height` with padding).
    // A Fill child of a shrinking row is capped at the 300 and clipped the hero buttons.
    let body = row![
        Space::new().height(height),
        container(content)
            .padding([tokens::SPACE_8, 0.])
            .width(Length::Fill)
    ]
    .align_y(iced::Alignment::Center);
    let hero = stack![
        container(body)
            .width(Length::Fill)
            .padding([
                0.,
                if width > 1100. {
                    39.
                } else {
                    tokens::TYPE_28 + tokens::LINE
                }
            ])
            .style(move |_| container::Style {
                border: Border {
                    width: tokens::LINE,
                    radius: tokens::RADIUS_CARD.into(),
                    color: p.fg.scale_alpha(0.09)
                },
                ..Default::default()
            })
    ]
    .push_under(depth::mark(Slot::Bare, background(unshadowed)))
    .push_under(depth::mark(Slot::Shadowed, background(shade)));
    let back = hot(
        ui::button::text_back(
            app.route.section.title(app.language),
            p,
            press_msg("game:back"),
        ),
        "game:back",
    );
    let mut page = column![container(back).center_y(36.), hero].spacing(tokens::SPACE_4);
    if game.running()
        && let Some(r) = app.game.roster.get(&game.key())
    {
        page = page.push(
            container(roster::view(app, game, r, p))
                .padding(iced::Padding::default().top(tokens::SPACE_1)),
        )
    }
    if let Some(error) = &app.game.page_error {
        page = page.push(crate::accessibility::alert(
            text(error.clone()).size(tokens::TYPE_14).color(p.danger),
            || error.clone(),
        ))
    }
    for section in app.game.source["sections"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["surface"] == "banner")
    {
        for item in game_panel::fields::items(section)
            .filter(|i| game_panel::fields::visible(&app.game.source, i))
        {
            if item["kind"] == "cards" {
                page = page.push(group(
                    section["title"].as_str().unwrap_or_default().into(),
                    vec![panel::cards(app, item, card_width as f32, p)],
                    p,
                ))
            } else if item["kind"] == "info" {
                page = page.push(
                    text(game_panel::fields::display(item))
                        .size(tokens::TYPE_14)
                        .color(p.fg),
                )
            }
        }
    }
    if let Some(summary) = game.raw["info"]["summary"].as_str() {
        page = page.push(text(summary.to_owned()).size(tokens::TYPE_14).color(p.fg))
    }
    if let Some(record) = record_group(app, game, p) {
        page = page.push(record)
    }

    let anchor = match app.game.picker.as_ref().map(|v| v.key.as_str()) {
        Some("record:rating") => Some(("record:rating", &app.game.rating_anchor)),
        Some("record:status") => Some(("record:status", &app.game.status_anchor)),
        _ => None,
    };
    let page = scrollable(depth::mark(
        Slot::Body {
            left: margin,
            right: margin + tokens::SPACE_5,
            bottom: tokens::SPACE_12 - tokens::SPACE_5,
        },
        page.padding(iced::Padding {
            left: margin,
            right: margin + tokens::SPACE_5,
            top: tokens::SPACE_8,
            // Main reserves 66 px in addition to the 42 px content inset.
            // The native footer already occupies 60 px.
            bottom: tokens::SPACE_12,
        }),
    ));
    let page = ui::scroll::barred(page.id("game-page").height(Length::Fill));
    let focused = app.shown_focus().map(|key| match key.as_str() {
        answer if answer.starts_with("game:choice:") => BUTTONS.to_owned(),
        _ => key,
    });
    ui::motion::layer(
        ui::motion::follow(page, focused, true),
        ui::motion::Effect::ChoicePage(anchor),
    )
}

/// The game's status, in its colour.
pub(crate) fn status<'a>(app: &App, game: &Game, p: Palette) -> Option<Element<'a, Message>> {
    let (words, icon, tone) = app.game.status(game)?;
    let ink = match tone {
        Tone::Good => p.ok,
        Tone::Warning => p.warn,
        Tone::Muted => p.muted,
    };
    Some(chip(words, icon, ink))
}

/// The words and the icon of a download's toggle.
pub(crate) fn toggle_words(action: &str) -> (&'static str, &'static str) {
    match action {
        "pause" => (tr("Pause"), "pause"),
        "resume" => (tr("Resume"), "play"),
        _ => (tr("Retry"), "rotate-cw"),
    }
}

pub(crate) fn chip<'a>(label: String, icon: &str, ink: iced::Color) -> Element<'a, Message> {
    container(
        row![
            ui::icon(icon, tokens::TYPE_14, ink),
            text(label)
                .font(tokens::FONT_BOLD)
                .size(tokens::TYPE_12)
                .line_height(iced::Pixels(tokens::SPACE_4))
                .color(ink)
        ]
        .align_y(iced::Alignment::Center)
        .spacing(tokens::BUTTON_PLAIN_PAD),
    )
    .padding(if icon == "circle-check" {
        iced::Padding::ZERO
            .left(tokens::SPACE_2)
            .right(tokens::UTILITY_GAP)
    } else {
        iced::Padding::ZERO
            .left(tokens::BUTTON_GAP)
            .right(tokens::BUTTON_GAP)
    })
    .center_y(tokens::SECTION_HEIGHT)
    .style(move |_| container::Style {
        background: Some(ink.scale_alpha(0.14).into()),
        border: Border {
            radius: tokens::RADIUS_ROUND.into(),
            ..Default::default()
        },
        ..Default::default()
    })
    .into()
}

fn version(value: &Value) -> Option<String> {
    let s = match value {
        Value::String(s) => s.trim().to_owned(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    (s.encode_utf16().count() <= 16
        && (s.contains('.')
            || s.strip_prefix('v')
                .is_some_and(|t| t.starts_with(|c: char| c.is_ascii_digit()))))
    .then_some(s)
}

pub(super) fn launcher_path(path: &str) -> String {
    let s = if let Some(tail) = path
        .strip_prefix("/home/")
        .filter(|t| !t.is_empty() && !t.starts_with('/'))
    {
        format!("~{}", tail.find('/').map_or("", |i| &tail[i..]))
    } else {
        path.into()
    };
    let n = s.chars().count();
    if n <= 60 {
        return s;
    }
    format!(
        "{}…{}",
        s.chars().take(30).collect::<String>(),
        s.chars().skip(n - 29).collect::<String>()
    )
}

// Blur the crop once per cover. A small raster keeps the blur independent of window size.
pub(super) fn decode(handle: Option<&image::Handle>) -> Option<::image::DynamicImage> {
    use ::image::{DynamicImage, RgbaImage};
    match handle {
        Some(image::Handle::Bytes(_, b)) => ::image::load_from_memory(b).ok(),
        Some(image::Handle::Rgba {
            pixels,
            width,
            height,
            ..
        }) => RgbaImage::from_raw(*width, *height, pixels.to_vec()).map(DynamicImage::ImageRgba8),
        _ => None,
    }
}
// .cover-fallback uses a farthest-corner ellipse at 60% 10%.
// Keep the gradient on the rotated cover, independently of the hero crop.
fn fallback(dimmed: bool) -> image::Handle {
    static TILE: std::sync::OnceLock<image::Handle> = std::sync::OnceLock::new();
    static DIM: std::sync::OnceLock<image::Handle> = std::sync::OnceLock::new();
    let tile = if dimmed { &DIM } else { &TILE };
    tile.get_or_init(|| {
        let [r, g, b, _] = tokens::FALLBACK_START.into_rgba8();
        let [rr, gg, bb, _] = tokens::FALLBACK_END.into_rgba8();
        let raster = ::image::RgbaImage::from_fn(320, 426, |x, y| {
            let u = (x as f32 + 0.5) / 320.;
            let v = (y as f32 + 0.5) / 426.;
            let t = (((u - 0.6) / 0.6).hypot((v - 0.1) / 0.9) * std::f32::consts::FRAC_1_SQRT_2
                / 0.75)
                .min(1.);
            let blend = |a: u8, b: u8| (a as f32 * (1. - t) + b as f32 * t).round() as u8;
            let mut rgba = [blend(r, rr), blend(g, gg), blend(b, bb), 255];
            if dimmed {
                dim_portrait(&mut rgba);
            }
            ::image::Rgba(rgba)
        });
        image::Handle::from_rgba(320, 426, raster.into_raw())
    })
    .clone()
}

fn dim_portrait(c: &mut [u8; 4]) {
    let gray = (c[0] as f32 * 0.213 + c[1] as f32 * 0.715 + c[2] as f32 * 0.072) * 0.75;
    c[..3].fill(gray as u8);
}
const HERO_HEIGHT: u32 = 300;
fn backdrop(
    art: Option<&Art>,
    p: Palette,
    dim: bool,
    width: u32,
) -> (image::Handle, Option<image::Handle>, image::Handle) {
    use ::image::{RgbaImage, imageops::FilterType};
    type Cache = (
        Option<image::Handle>,
        bool,
        bool,
        bool,
        iced::Color,
        u32,
        (image::Handle, Option<image::Handle>, image::Handle),
    );
    thread_local! {static CACHE:std::cell::RefCell<Option<Cache>>=const{std::cell::RefCell::new(None)};}
    let icon = matches!(art, Some(Art::Icon(_)));
    let rtl = ui::rtl();
    let handle = match art {
        Some(Art::Image(h) | Art::Icon(h)) => Some(h),
        _ => None,
    };
    CACHE.with_borrow_mut(|cache| {
        if let Some((old, square, d, mirrored, bg, w, out)) = cache
            && old.as_ref() == handle
            && *square == icon
            && *d == dim
            && *mirrored == rtl
            && *bg == p.bg
            && *w == width
        {
            return out.clone();
        }
        let img = decode(handle);
        let portrait = img.as_ref().map(|v| {
            let height = if icon { 320 } else { 426 };
            let pixels = if icon {
                // .detail-cover.icon-art contains the icon on an opaque square.
                let mut tile = RgbaImage::from_pixel(320, 320, ::image::Rgba([20, 37, 65, 255]));
                let scaled = v.resize(320, 320, FilterType::Triangle).into_rgba8();
                ::image::imageops::overlay(
                    &mut tile,
                    &scaled,
                    ((320 - scaled.width()) / 2).into(),
                    ((320 - scaled.height()) / 2).into(),
                );
                tile
            } else {
                crate::art_fit::fit(&v.to_rgba8(), 320, height)
            };
            image::Handle::from_rgba(320, height, pixels.into_raw())
        });
        let crop = img.map(|img| {
            let scaled = img.resize_to_fill(192, 50, FilterType::Triangle).blur(4.7);
            if dim {
                scaled.grayscale().brighten(-30)
            } else {
                scaled
            }
            .into_rgba8()
        });
        let mut raster = RgbaImage::new(192, 50);
        for (x, y, pixel) in raster.enumerate_pixels_mut() {
            let u = x as f32 / 191.;
            // The shade lies under the words, on the side where a line starts.
            let u = if rtl { 1. - u } else { u };
            let v = y as f32 / 49.;
            let shade = if u < 0.4 {
                0.97 - u * 0.125
            } else if u < 0.68 {
                0.92 - (u - 0.4) * 1.5
            } else {
                0.5 - (u - 0.68) * 0.25 / 0.32
            };
            let r = (((u - 0.85) / 0.85).hypot((v - 0.2) / 0.8) * std::f32::consts::FRAC_1_SQRT_2)
                .min(1.);
            let c = crop
                .as_ref()
                .map(|img| img.get_pixel(x, y).0)
                .unwrap_or_default();
            let a = c[3] as f32 / 255.;
            let luma = 0.213 * c[0] as f32 + 0.715 * c[1] as f32 + 0.072 * c[2] as f32;
            for (i, bg) in [p.bg.r, p.bg.g, p.bg.b].into_iter().enumerate() {
                let base = [29., 39., 53.][i];
                let ground = base
                    + if r < 0.5 {
                        (1. - 2. * r) * [18., 27., 44.][i]
                    } else {
                        (2. * r - 1.) * [-4., -6., -10.][i]
                    };
                let fg = (c[i] as f32 * 1.2 - luma * 0.2).clamp(0., 255.);
                pixel[i] =
                    (255. * bg * shade + (1. - shade) * (a * fg + (1. - a) * ground)).round() as u8;
            }
            pixel[3] = 255
        }
        // The cover draws its own turned shadow (`tilt`), so both backgrounds are the same.
        let mut full = resize::shade(&raster, width, HERO_HEIGHT);
        let mut bare = full.clone();
        let radius = tokens::RADIUS_CARD;
        for y in 0..(radius.ceil() as u32).min(HERO_HEIGHT) {
            for x in 0..(radius.ceil() as u32).min(width) {
                let edge = (x as f32 + 0.5 - radius).min(0.);
                let top = (y as f32 + 0.5 - radius).min(0.);
                if edge.hypot(top) > radius {
                    for (x, y) in [
                        (x, y),
                        (width - 1 - x, y),
                        (x, HERO_HEIGHT - 1 - y),
                        (width - 1 - x, HERO_HEIGHT - 1 - y),
                    ] {
                        bare.get_pixel_mut(x, y)[3] = 0;
                        full.get_pixel_mut(x, y)[3] = 0;
                    }
                }
            }
        }
        let out = (
            image::Handle::from_rgba(width, 300, full.into_raw()),
            portrait,
            image::Handle::from_rgba(width, 300, bare.into_raw()),
        );
        *cache = Some((handle.cloned(), icon, dim, rtl, p.bg, width, out.clone()));
        out
    })
}

pub(crate) fn source_button<'a>(app: &'a App, game: &Game) -> Option<&'a Value> {
    let page = &app.game.source;
    page["sections"]
        .as_array()?
        .iter()
        .filter(|s| s["surface"] == "hero")
        .flat_map(game_panel::fields::items)
        .find(|item| {
            item["kind"] == "button"
                && item["confirm"].is_null()
                && item["danger"] != true
                && game_panel::fields::enabled(&game.host_id, game.running(), item)
                && game_panel::fields::visible(page, item)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fallback_matches_cover_stops_and_dims_without_changing_the_cached_original() {
        let normal = fallback(false);
        let cover = decode(Some(&normal)).unwrap().into_rgba8();
        assert_eq!(
            cover.get_pixel(192, 42).0,
            tokens::FALLBACK_START.into_rgba8()
        );
        assert_eq!(cover.get_pixel(0, 425).0, tokens::FALLBACK_END.into_rgba8());
        let gray = decode(Some(&fallback(true))).unwrap().into_rgba8();
        let [r, g, b, a] = gray.get_pixel(192, 42).0;
        assert_eq!([r, r, r, 255], [r, g, b, a]);
        assert!(g < cover.get_pixel(192, 42)[1]);
        assert_eq!(normal, fallback(false));
    }
    #[test]
    fn icon_uses_square_tile_and_supplies_the_backdrop() {
        let pixel = image::Handle::from_rgba(2, 1, vec![255, 0, 0, 255, 255, 0, 0, 255]);
        let art = Art::Icon(pixel.clone());
        let (shade, tile, _) = backdrop(Some(&art), tokens::DARK, false, 1100);
        let tile = decode(tile.as_ref()).unwrap().into_rgba8();
        assert_eq!(tile.dimensions(), (320, 320));
        assert_eq!(tile.get_pixel(160, 30).0, [20, 37, 65, 255]);
        assert_eq!(tile.get_pixel(160, 160).0, [255, 0, 0, 255]);
        let bg = decode(Some(&shade)).unwrap().into_rgba8();
        assert!(bg.get_pixel(900, 150)[0] > 100);
        let (_, portrait, _) = backdrop(Some(&Art::Image(pixel)), tokens::DARK, false, 1100);
        assert_eq!(decode(portrait.as_ref()).unwrap().height(), 426);
    }
    #[test]
    fn the_shade_lies_under_the_words_in_both_directions() {
        use crate::i18n::{Language, open};
        let art = Art::Image(image::Handle::from_rgba(1, 1, vec![255; 4]));
        let ends = |language| {
            open(language);
            let (shade, ..) = backdrop(Some(&art), tokens::DARK, false, 1100);
            let shade = decode(Some(&shade)).unwrap().into_rgba8();
            [40, 1059].map(|x| shade.get_pixel(x, 150)[0])
        };
        let [start, end] = ends(Language::En);
        assert!(start < 40 && end > 150, "{start} {end}");
        assert_eq!(ends(Language::Ar), [end, start]);
    }
    #[test]
    fn short_dotted_and_prefixed_versions() {
        for v in ["1.2", "v2.0.3", "1.0.0.12", "v2", "1.23456789012345"] {
            assert_eq!(version(&json!(v)).as_deref(), Some(v))
        }
    }
    #[test]
    fn drops_build_ids_long_and_unmarked_versions() {
        for v in [
            Value::Null,
            json!(26217002),
            json!(""),
            json!("26217002"),
            json!("2026_12_08"),
            json!("a0b1c2d3"),
            json!("version"),
            json!("1.234567890123456"),
            json!("v1234567890123456"),
        ] {
            assert!(version(&v).is_none())
        }
    }
    #[test]
    fn launcher_paths_shorten_the_home_and_keep_both_ends() {
        assert_eq!(launcher_path("/home/player/Games/g"), "~/Games/g");
        let long = launcher_path(&format!("/games/{}/game.exe", "x".repeat(80)));
        assert_eq!(long.chars().count(), 60);
        assert!(long.starts_with("/games/") && long.ends_with("/game.exe"));
    }
}
