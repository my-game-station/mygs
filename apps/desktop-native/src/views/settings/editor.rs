//! Expanded extension fields. Focus names a control inside the active row.
//! Both controller operations and pointer controls feed the same edits.
use super::*;
use crate::i18n::tr;
use crate::state::settings_pages::editor::{Action, CONTROL, Editor, Effect, indices};
use iced::widget::column;
pub const PREFIX: &str = "settings:page:extension-field:";
fn id(s: &str) -> String {
    format!("{CONTROL}{s}")
}
fn msg(a: Action) -> Message {
    Message::Settings(Msg::Edit(a))
}
fn target(app: &mut App, name: &str) -> Task<Message> {
    let k = id(name);
    app.focus.focus(k.clone());
    let reveal = focus_moved(app);
    if name.starts_with("input:") {
        Task::batch([reveal, operation::focus(k)])
    } else {
        reveal
    }
}
pub fn close(app: &mut App) -> bool {
    if let Some(e) = app.settings_page.pages.editor.take() {
        app.focus.focus(pages::key(&e.key));
        return true;
    }
    false
}
fn spec<'a>(app: &'a App, key: &str) -> Option<&'a Value> {
    if key.starts_with(store_panel::PREFIX) {
        return store_panel::find(app, key).map(|(_, _, item)| item);
    }
    app.settings_page
        .pages
        .detail
        .as_ref()?
        .item(key.strip_prefix(pages::PAGE)?)
}

fn write_value(app: &mut App, e: &Editor, v: Value, delay: bool) -> Task<Message> {
    let page = &mut app.settings_page;
    if e.key.starts_with("store:") {
        return store_panel::write(app, e, v, delay);
    }
    let Some(d) = &mut page.pages.detail else {
        return Task::none();
    };
    let Some((i, j)) = indices(&e.key) else {
        return Task::none();
    };
    let Some(section) = d.page["sections"].get_mut(i) else {
        return Task::none();
    };
    let Some(item) = section["items"].get_mut(j).filter(|it| {
        it["id"] == e.spec["id"] && it["disabled_reason"].is_null() && it["remote"] != true
    }) else {
        return Task::none();
    };
    let Some(name) = item["id"].as_str().map(str::to_owned) else {
        return Task::none();
    };
    if item["kind"] != "secret" {
        item["value"] = v.clone();
    }
    let Some(token) = page
        .pages
        .writes
        .queue(&d.id, section, &name, v, &page.saves)
    else {
        return Task::none();
    };
    if delay {
        Task::perform(
            async { tokio::time::sleep(settings::DELAY).await },
            move |_| Message::Settings(Msg::SectionReady(token)),
        )
    } else {
        run(page.pages.writes.ready(token))
    }
}
pub fn update(app: &mut App, action: Action) -> Task<Message> {
    let Some(mut e) = app.settings_page.pages.editor.take() else {
        return Task::none();
    };
    let outcome = e.apply(action.clone());
    let mut task = Task::none();
    let mut done = false;
    let mut next = None;
    match outcome {
        Effect::Write(v) => {
            let delayed =
                matches!(action, Action::Tick(..) | Action::Enter(..)) && e.kind() != "secret";
            task = write_value(app, &e, v, delayed);
            match action {
                Action::Select(_) if e.kind() == "choice" => done = true,
                Action::Done | Action::Reset => done = true,
                Action::DropOption(i) => next = Some(format!("option:{i}")),
                Action::StepOption(i, delta) => {
                    next = i.checked_add_signed(delta).map(|i| format!("option:{i}"));
                }
                Action::Move(i, j) => {
                    next = Some(format!("{}:{j}", if j > i { "up" } else { "down" }))
                }
                Action::Remove(i) => {
                    next = Some(if e.value.get(i).is_some() {
                        format!("input:{i}")
                    } else {
                        "add".into()
                    })
                }
                _ => {}
            }
        }
        Effect::Focus(k) => next = Some(k),
        Effect::Close => done = true,
        Effect::Pick(i) => {
            let mode = if e.spec["pick"] == "file" {
                "open"
            } else {
                "folder"
            };
            let key = e.key.clone();
            let extension = app
                .settings_page
                .pages
                .detail
                .as_ref()
                .map(|d| d.id.clone());
            task = Task::perform(
                bridge::call("app.pick-file", json!({"mode":mode})),
                move |r| Message::Settings(Msg::Picked(extension.clone(), key.clone(), i, r)),
            );
        }
        Effect::None => {}
    }
    if done {
        app.focus.focus(pages::key(&e.key));
    } else {
        app.settings_page.pages.editor = Some(e);
    }
    if let Some(k) = next {
        task = Task::batch([task, target(app, &k)]);
    }
    task
}
pub fn enter(app: &mut App, key: &str) -> Option<Task<Message>> {
    if key == "settings:page:extension-info" {
        app.settings_page.pages.detail.as_mut()?.info = true;
        focus_first(app);
        return Some(Task::none());
    }
    if let Some(control) = key.strip_prefix(CONTROL) {
        let e = app.settings_page.pages.editor.as_ref()?;
        let (kind, i) = control.split_once(':').map_or((control, 0), |(k, n)| {
            (k, n.parse::<usize>().unwrap_or_default())
        });
        let a = match kind {
            "option" => Action::Select(i),
            "add" => Action::Add,
            "up" => Action::Move(i, i.checked_sub(1)?),
            "down" => Action::Move(i, i + 1),
            "remove" => Action::Remove(i),
            "pick" => Action::Pick(i),
            "reset" => Action::Reset,
            "done" => Action::Done,
            "input" => return Some(operation::focus(key.to_owned())),
            "tick" if e.kind() == "range" => {
                return Some(target(app, if i == 0 { "tick:1" } else { "tick:0" }));
            }
            _ => return Some(Task::none()),
        };
        return Some(update(app, a));
    }
    let k = key.strip_prefix(pages::PAGE)?.to_owned();
    let spec = spec(app, key)?;
    if spec["remote"] == true || !spec["disabled_reason"].is_null() {
        return Some(Task::none());
    }
    if spec["kind"] == "info" && spec["copy"] == true {
        return Some(iced::clipboard::write(spec["text"].as_str()?.into()));
    }
    if spec["kind"] == "switch" {
        let e = Editor::new(&k, spec);
        return Some(write_value(app, &e, json!(e.value != true), false));
    }
    if matches!(spec["kind"].as_str(), Some("button" | "info")) {
        return None;
    }
    if app
        .settings_page
        .pages
        .editor
        .as_ref()
        .is_some_and(|e| e.key == k)
    {
        close(app);
        return Some(Task::none());
    }
    let editor = Editor::new(&k, spec);
    let controls = editor.controls();
    let first = if matches!(editor.kind(), "choice" | "colour") && !editor.options().is_empty() {
        format!("option:{}", editor.selected())
    } else {
        controls.first()?.first()?.clone()
    };
    let pick = editor.kind() == "path";
    app.settings_page.pages.editor = Some(editor);
    if pick {
        return Some(update(app, Action::Pick(0)));
    }
    Some(target(app, &first))
}
pub fn step(app: &mut App, dir: Direction) -> Option<Task<Message>> {
    let focused = app.focus.focused.clone()?;
    let delta = match dir {
        Direction::Up | Direction::Left => -1isize,
        _ => 1,
    };
    let horizontal = matches!(dir, Direction::Left | Direction::Right);
    if let Some(key) = focused.strip_prefix(CONTROL) {
        if let (Some(by), Some(i)) = (ui::steps(dir), key.strip_prefix("tick:")) {
            return Some(update(app, Action::Tick(i.parse().ok()?, by.into())));
        }
        let rows = app.settings_page.pages.editor.as_ref()?.controls();
        let (r, c) = rows
            .iter()
            .enumerate()
            .find_map(|(i, row)| row.iter().position(|k| k == key).map(|j| (i, j)))?;
        let next = if horizontal {
            rows[r].get(c.saturating_add_signed(delta))
        } else {
            rows.get(r.saturating_add_signed(delta))
                .and_then(|row| row.get(c.min(row.len() - 1)))
        };
        return Some(next.map_or_else(Task::none, |s| target(app, s)));
    }
    adjust(app, ui::steps(dir)?.into())
}

/// Steps the value of the focused row.
pub(super) fn adjust(app: &mut App, by: i64) -> Option<Task<Message>> {
    let focused = app.focus.focused.clone()?;
    if !(focused.starts_with(PREFIX) || focused.starts_with(store_panel::PREFIX)) {
        return None;
    }
    let k = focused.strip_prefix(pages::PAGE)?;
    let spec = spec(app, &focused)?;
    if spec["remote"] == true || !spec["disabled_reason"].is_null() {
        return Some(Task::none());
    }
    let mut e = Editor::new(k, spec);
    if e.kind() == "switch" {
        return Some(write_value(app, &e, json!(by > 0), false));
    }
    let action = match e.kind() {
        "colour" | "choice" => Action::Select(e.selected().saturating_add_signed(by as isize)),
        "slider" | "number" => Action::Tick(0, by),
        _ => return None,
    };
    Some(match e.apply(action) {
        Effect::Write(v) => write_value(app, &e, v, e.kind() == "slider"),
        _ => Task::none(),
    })
}
pub fn field(app: &App, key: &str) -> Option<crate::osk::Field> {
    let i = key
        .strip_prefix(CONTROL)?
        .strip_prefix("input:")?
        .parse::<usize>()
        .ok()?;
    let e = app.settings_page.pages.editor.as_ref()?;
    let value = if e.kind() == "list" {
        e.value.get(i)?.as_str()?.to_owned()
    } else {
        e.input.clone()
    };
    Some(crate::osk::Field {
        value,
        secure: e.kind() == "secret",
        lines: false,
        input: Box::new(move |v| msg(Action::Enter(i, v))),
        submit: Some(msg(Action::Done)),
    })
}
pub fn edited(app: &mut App, key: String, result: Result<Value, Value>) -> Task<Message> {
    let page = &mut app.settings_page;
    if let Some((store, _)) = key.strip_prefix("store:").and_then(|k| k.split_once(':')) {
        let (error, next) = page.pages.writes.finish_page(
            &key,
            result,
            app.accounts.stores.pages.get_mut(store),
            &page.saves,
        );
        let reload = error.is_some();
        page.extension_error = error;
        return Task::batch([
            run(next),
            if reload {
                store_panel::reload(app)
            } else {
                Task::none()
            },
        ]);
    }
    let (error, next) =
        page.pages
            .writes
            .finish(&key, result, page.pages.detail.as_mut(), &page.saves);
    if error.is_some() {
        mygs_library::log::line("native", "extension settings save failed");
    }
    page.extension_error = error;
    run(next)
}
fn button<'a>(app: &App, name: &str, label: &str, p: Palette) -> Element<'a, Message> {
    let k = id(name);
    hot(
        ui::button::plain(label.into(), None, false, lit(app, &k), p, press(&k)),
        &k,
    )
}
fn closed<'s>(spec: &Value, value: &'s str) -> Option<ui::field::Value<'s>> {
    use ui::field::Value as V;
    Some(match spec["kind"].as_str()? {
        "colour" => V::Colour(value),
        "number" => V::Number(value),
        "range" | "slider" => V::Plain(value),
        "path" => V::Path(value),
        "list" => V::List(value),
        "choice" => V::Choice(value),
        "multi" | "toggle_list" => V::Multi(value),
        "text" | "secret" => V::Text(value),
        _ => return None,
    })
}
/// The closed field of `key`; none when it is no field.
pub(super) fn closed_field<'s>(
    app: &App,
    key: &str,
    value: &'s str,
) -> Option<ui::field::Value<'s>> {
    closed(spec(app, key)?, value)
}
pub fn view<'a>(
    app: &'a App,
    key: &str,
    label: &str,
    value: &str,
    p: Palette,
) -> Option<Element<'a, Message>> {
    let k = key.strip_prefix(pages::PAGE)?;
    let field = closed_field(app, key, value)?;
    let adjust = |delta| Message::Settings(Msg::FieldStep(key.to_owned(), delta));
    let head = hot(
        ui::field::interactive(
            label,
            Default::default(),
            field,
            lit(app, key),
            p,
            press(key),
            Some(&adjust),
        ),
        key,
    );
    let Some(e) = app
        .settings_page
        .pages
        .editor
        .as_ref()
        .filter(|e| e.key == k)
    else {
        return Some(head);
    };
    let binding = e.kind() == "list" && e.spec["entry"] == "binding";
    let mut body = column![].spacing(tokens::SPACE_2);
    let options = e.options();
    for controls in e.controls() {
        let mut line = row![]
            .align_y(iced::Alignment::Center)
            .spacing(tokens::SPACE_2);
        for name in controls {
            let (kind, i) = name.split_once(':').map_or((name.as_str(), 0), |(k, n)| {
                (k, n.parse::<usize>().unwrap_or_default())
            });
            let focus = id(&name);
            let el = match kind {
                "input" => {
                    let v = if e.kind() == "list" {
                        e.value[i].as_str().unwrap_or_default()
                    } else {
                        &e.input
                    };
                    let active = lit(app, &focus);
                    let field = ui::field::input(
                        if e.kind() == "colour" {
                            "#rrggbb"
                        } else {
                            label
                        },
                        v,
                        active,
                        p,
                    )
                    .secure(e.kind() == "secret")
                    .id(focus.clone())
                    .on_input(move |v| msg(Action::Enter(i, v)))
                    .on_submit(msg(Action::Done))
                    .padding(tokens::SPACE_2);
                    let entry = |field| {
                        crate::accessibility::entry(
                            field,
                            if e.kind() == "colour" {
                                tr("Hex colour")
                            } else {
                                label
                            },
                            match e.kind() {
                                "secret" => accesskit::Role::PasswordInput,
                                "number" | "port" | "range" => accesskit::Role::NumberInput,
                                _ => accesskit::Role::TextInput,
                            },
                            Some(v),
                            true,
                        )
                    };
                    if binding {
                        let input = field
                            .font(tokens::FONT_SEMIBOLD)
                            .line_height(iced::Pixels(tokens::SPACE_5))
                            .padding([tokens::SPACE_2 + tokens::LINE, tokens::FIELD_PAD]);
                        hot(entry(input), &focus)
                    } else if e.kind() == "colour" {
                        hot(
                            row![
                                channel_label(tr("Hex"), p),
                                entry(field.width(tokens::AVATAR * 2.))
                            ]
                            .align_y(iced::Alignment::Center)
                            .into(),
                            &focus,
                        )
                    } else {
                        hot(entry(field), &focus)
                    }
                }
                "tick" => {
                    let (min, max) = e.bounds();
                    let (start, end, n, title) = match e.kind() {
                        "colour" => (
                            0,
                            if i == 0 { 360 } else { 100 },
                            e.components()[i].round() as i64,
                            [tr("Hue"), tr("Saturation"), tr("Brightness")][i],
                        ),
                        "range" => (
                            min,
                            max,
                            e.value[i].as_i64().unwrap_or(min),
                            if i == 0 { tr("From") } else { tr("To") },
                        ),
                        _ => (min, max, e.value.as_i64().unwrap_or(min), label),
                    };
                    let step = if e.kind() == "colour" {
                        5
                    } else {
                        e.spec["step"].as_i64().unwrap_or(1).max(1)
                    };
                    let (range, at, by) = (start as f64..=end as f64, n as f64, step as f64);
                    let ask = move |v: f64| msg(Action::Tick(i, (v as i64 - n) / step));
                    let semantic = crate::accessibility::enabled().then(|| {
                        (
                            crate::accessibility::Spec {
                                range: Some((n as f64, start as f64, end as f64, step as f64)),
                                interactive: true,
                                ..crate::accessibility::Spec::new(accesskit::Role::Slider, title)
                            },
                            crate::accessibility::Actions {
                                click: None,
                                increment: (n < end).then(|| msg(Action::Tick(i, 1))),
                                decrement: (n > start).then(|| msg(Action::Tick(i, -1))),
                                set_number: Some(crate::accessibility::NumericAction(
                                    std::sync::Arc::new(move |v| {
                                        let delta = ((v.clamp(start as f64, end as f64)
                                            - n as f64)
                                            / step as f64)
                                            .round();
                                        msg(Action::Tick(i, delta as i64))
                                    }),
                                )),
                            },
                        )
                    });
                    if e.kind() == "colour" {
                        let tracks = channel_tracks(e.components()[0], i, n as f64 / end as f64, p);
                        let active = lit(app, &focus);
                        let high = tokens::SPACE_5 + tokens::SEGMENT_GAP;
                        let control =
                            ui::slider::slider(range, at, by, high, ask, move |_, status| {
                                use iced::widget::slider::{
                                    Handle, HandleShape, Rail, Status, Style,
                                };
                                Style {
                                    rail: Rail {
                                        backgrounds: tracks,
                                        width: tokens::SPACE_2,
                                        border: Border::default().rounded(tokens::RADIUS_ROUND),
                                    },
                                    handle: Handle {
                                        shape: HandleShape::Circle {
                                            radius: if active || !matches!(status, Status::Active) {
                                                tokens::UTILITY_GAP
                                            } else {
                                                tokens::BUTTON_GAP
                                            },
                                        },
                                        background: p.accent.into(),
                                        border_width: tokens::SEGMENT_GAP,
                                        border_color: iced::Color::WHITE,
                                    },
                                }
                            });
                        hot(
                            container(
                                row![
                                    channel_label(title, p),
                                    crate::accessibility::control(control, semantic)
                                ]
                                .align_y(iced::Alignment::Center),
                            )
                            .style(move |_| container::Style {
                                background: active.then_some(p.accent_soft.into()),
                                border: Border::default().rounded(tokens::RADIUS_CONTROL),
                                ..Default::default()
                            })
                            .into(),
                            &focus,
                        )
                    } else {
                        let look = iced::widget::slider::default;
                        let slider = ui::slider::slider(range, at, by, tokens::SPACE_4, ask, look);
                        let row = row![
                            text(title.to_owned()).size(tokens::TYPE_14),
                            crate::accessibility::control(slider, semantic),
                            text(n.to_string()).size(tokens::TYPE_14)
                        ]
                        .spacing(tokens::SPACE_3);
                        hot(
                            container(row)
                                .padding(tokens::SPACE_2)
                                .style(move |_| container::Style {
                                    background: lit(app, &focus).then_some(p.accent_soft.into()),
                                    ..Default::default()
                                })
                                .into(),
                            &id(&name),
                        )
                    }
                }
                "option" => {
                    let (v, s) = &options[i];
                    let checked = *v == e.value
                        || e.value.as_array().is_some_and(|values| values.contains(v));
                    if e.store_orderable() {
                        let end = ui::row::End::value(if checked { tr("On") } else { tr("Off") });
                        let row = ui::row::Row::new(s.clone(), end, lit(app, &focus));
                        let body = row.parts(p, p.fg, p.fg);
                        let body = ui::row::row_button(body, lit(app, &focus), false, p, None);
                        let semantic = crate::accessibility::enabled().then(|| {
                            (
                                crate::accessibility::Spec {
                                    role: accesskit::Role::CheckBox,
                                    checked: Some(checked),
                                    ..crate::accessibility::Spec::button(s.clone(), true)
                                },
                                crate::accessibility::Actions::click(Some(press(&focus))),
                            )
                        });
                        hot(
                            crate::accessibility::control(
                                iced::widget::mouse_area(body)
                                    .on_right_press(msg(Action::HoldOption(i)))
                                    .on_press(msg(Action::BeginOption(i)))
                                    .on_release(msg(Action::DropOption(i)))
                                    .into(),
                                semantic,
                            ),
                            &focus,
                        )
                    } else if e.kind() == "colour" && v.is_null() {
                        let active = lit(app, &focus);
                        let b = crate::accessibility::button(
                            container(
                                text(s.clone())
                                    .font(tokens::face(700))
                                    .size(tokens::TYPE_12),
                            )
                            .center_y(tokens::SPACE_8),
                        )
                        .state(|spec| {
                            spec.role = accesskit::Role::RadioButton;
                            spec.checked = Some(checked);
                        })
                        .on_press(press(&focus))
                        .padding([0., tokens::SPACE_4])
                        .style(move |_, status| {
                            iced::widget::button::Style {
                                text_color: p.fg,
                                background: Some(
                                    if active || status == iced::widget::button::Status::Hovered {
                                        tokens::mix(p.accent, p.surface, tokens::FOCUS_TINT.a)
                                    } else {
                                        p.surface
                                    }
                                    .into(),
                                ),
                                border: Border {
                                    radius: tokens::RADIUS_ROUND.into(),
                                    width: tokens::SEGMENT_GAP,
                                    color: if checked { p.fg } else { p.line },
                                },
                                ..Default::default()
                            }
                        });
                        hot(b.into(), &focus)
                    } else if e.kind() == "colour"
                        && let Some(ink) = v.as_str().and_then(tokens::swatch)
                    {
                        let swatch = container(Space::new())
                            .width(tokens::SPACE_8)
                            .height(tokens::SPACE_8)
                            .style(move |_| container::Style {
                                background: Some(ink.into()),
                                border: Border {
                                    radius: tokens::RADIUS_ROUND.into(),
                                    width: tokens::SEGMENT_GAP,
                                    color: if checked { p.fg } else { p.line },
                                },
                                ..Default::default()
                            });
                        let b = crate::accessibility::button(swatch)
                            .name(|| s.clone())
                            .state(|spec| {
                                spec.role = accesskit::Role::RadioButton;
                                spec.checked = Some(checked);
                            })
                            .on_press(press(&focus))
                            .padding(0)
                            .style(iced::widget::button::text);
                        hot(
                            ui::motion::animate(
                                b,
                                ui::motion::Effect::Shaped(tokens::RADIUS_ROUND, false),
                                lit(app, &focus),
                                true,
                                iced::Color::TRANSPARENT,
                            ),
                            &focus,
                        )
                    } else {
                        hot(
                            ui::button::plain(
                                s.clone(),
                                checked.then_some("check"),
                                false,
                                lit(app, &focus),
                                p,
                                press(&focus),
                            ),
                            &focus,
                        )
                    }
                }
                "up" | "down" | "remove" if binding => {
                    let icon = match kind {
                        "up" => "chevron-up",
                        "down" => "chevron-down",
                        _ => "x",
                    };
                    hot(
                        ui::button::icon(icon, false, lit(app, &focus), p, press(&focus)),
                        &focus,
                    )
                }
                _ => button(
                    app,
                    &name,
                    match kind {
                        "up" => tr("Move up"),
                        "down" => tr("Move down"),
                        "remove" => tr("Remove"),
                        "add" => tr("Add"),
                        "done" => tr("Done"),
                        "reset" => tr("Reset"),
                        _ => tr("Choose"),
                    },
                    p,
                ),
            };
            if binding {
                // Disabled arrows still occupy a slot, but never take focus.
                let last = i + 1 == e.value.as_array().map_or(0, Vec::len);
                if i == 0 && (kind == "down" || last && kind == "remove") {
                    line = line.push(Space::new().width(tokens::SPACE_10));
                }
                if last && kind == "remove" {
                    line = line.push(Space::new().width(tokens::SPACE_10));
                }
            }
            line = line.push(el);
        }
        body = body.push(line);
    }
    if let Some(error) = &e.error {
        body = body.push(ui::dialog::error(Some(error), p));
    }
    let summary = if binding {
        value_from_bindings(spec(app, key)?)
    } else {
        value.into()
    };
    let expanded = if e.kind() == "colour" || binding {
        let title = row![
            text(label.to_owned())
                .font(tokens::face(650))
                .size(if binding {
                    tokens::TYPE_12
                } else {
                    tokens::TYPE_14
                }),
            Space::new().width(Length::Fill),
            text(summary).font(tokens::face(650)).size(tokens::TYPE_14)
        ]
        .align_y(iced::Alignment::Center);
        let title = container(title)
            .center_y(tokens::SPACE_10)
            .padding(iced::Padding {
                top: if binding { tokens::SPACE_3 } else { 0. },
                ..Default::default()
            });
        let button = crate::accessibility::button(title)
            .on_press(press(key))
            .padding(0)
            .width(Length::Fill)
            .style(iced::widget::button::text);
        column![ui::bound(key, button.into()), body]
            .spacing(tokens::SPACE_2)
            .padding(iced::Padding {
                top: 0.,
                left: tokens::SPACE_5,
                right: tokens::SPACE_5,
                bottom: tokens::SPACE_4,
            })
    } else {
        column![
            head,
            container(body).width(Length::Fill).padding(tokens::SPACE_3)
        ]
    };
    // What is inside shows its own focus: a tint over all of it would take the small words.
    let card = container(expanded).style(move |_| container::Style {
        background: Some(p.raised.into()),
        border: Border::default().rounded(tokens::RADIUS_CONTROL),
        ..Default::default()
    });
    Some(card.into())
}

fn value_from_bindings(spec: &Value) -> String {
    let v = crate::state::settings_pages::editor::value(spec);
    match v.as_array().map(Vec::as_slice) {
        Some([entry]) => entry.as_str().unwrap_or_default().into(),
        _ => crate::state::settings_pages::editor::label(spec),
    }
}
fn channel_label<'a>(name: &str, p: Palette) -> Element<'a, Message> {
    text(name.to_owned())
        .color(p.muted)
        .size(tokens::TYPE_12)
        .width(tokens::AVATAR + tokens::BUTTON_HEIGHT)
        .into()
}

// Iced paints the two parts of the track separately. Interpolate
// each part over its own interval so the gradient joins at the thumb.
fn channel_tracks(
    hue: f64,
    index: usize,
    at: f64,
    p: Palette,
) -> (iced::Background, iced::Background) {
    use crate::state::settings_pages::editor::rgb;
    let colour = |fraction: f64| {
        let channels = match index {
            0 => [fraction * 360., 100., 100.],
            1 => [hue, fraction * 100., 100.],
            _ => [hue, 100., fraction * 100.],
        };
        tokens::swatch(&rgb(channels)).unwrap_or(p.accent)
    };
    let segment = |start: f64, end: f64| -> iced::Background {
        if start >= end {
            return colour(start).into();
        }
        let mut track = iced::gradient::Linear::new(iced::Degrees(90.)).add_stop(0., colour(start));
        if index == 0 {
            for stop in 1..6 {
                let f = stop as f64 / 6.;
                if f > start && f < end {
                    track = track.add_stop(((f - start) / (end - start)) as f32, colour(f));
                }
            }
        }
        track.add_stop(1., colour(end)).into()
    };
    (segment(0., at), segment(at, 1.))
}

pub(super) fn navigate_order(app: &mut App, action: &str) -> Option<Task<Message>> {
    let editor = app
        .settings_page
        .pages
        .editor
        .as_ref()
        .filter(|editor| editor.store_orderable())?;
    let index = app
        .focus
        .focused
        .as_deref()
        .and_then(|key| key.strip_prefix(CONTROL))
        .and_then(|key| key.strip_prefix("option:"))
        .and_then(|i| i.parse().ok());
    let command = if editor.holding_option() {
        match action {
            "up" => Action::MoveHeld(index?, -1),
            "down" => Action::MoveHeld(index?, 1),
            "back" | "confirm" | "menu" => Action::PlaceHeld,
            "left" | "right" | "tab" | "reverse-tab" => return Some(Task::none()),
            _ => return None,
        }
    } else if action == "menu" {
        Action::HoldOption(index?)
    } else {
        return None;
    };
    Some(update(app, command))
}

pub(super) fn listen(
    event: iced::Event,
    status: iced::event::Status,
    _: iced::window::Id,
) -> Option<Message> {
    use iced::keyboard::{Event, Key, key::Named};
    match event {
        iced::Event::Keyboard(Event::KeyPressed {
            key: Key::Named(key),
            modifiers,
            ..
        }) if modifiers.alt() => {
            let delta = match key {
                Named::ArrowUp => -1,
                Named::ArrowDown => 1,
                _ => return None,
            };
            Some(Message::Settings(Msg::StoreOrder(delta)))
        }
        iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left))
            if status == iced::event::Status::Ignored =>
        {
            Some(msg(Action::CancelOption))
        }
        _ => None,
    }
}
