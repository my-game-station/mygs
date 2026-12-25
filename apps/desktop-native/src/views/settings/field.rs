//! Bind registry messages to the shared field library.
use super::*;
use crate::ui::field::Value as Field;

/// What `setting_row` needs to have the value beside the name, as `ui::row::folds` asks.
pub(super) fn needs(app: &App, row: &Row) -> Option<f32> {
    let label = label_of(app.language, row);
    let display = display_of(app.language, row);
    let blocked = row.blocked.as_ref().map(|b| why(app.language, b));
    let options = vec![""; row.choices.len()];
    let value = match &blocked {
        Some(line) => Field::Plain(line),
        None if boxed(app, row) => Field::Text(&display),
        None => value_of(row, &display, &options),
    };
    value.needs(&label)
}

/// What a blocked row says in the place of its value.
fn why(language: i18n::Language, blocked: &settings::Blocked) -> String {
    let (key, host) = match blocked {
        settings::Blocked::Locked(host) => ("described.doThisOn", host),
        settings::Blocked::Unknown(host) => ("described.openOn", host),
    };
    i18n::t_with(language, key, &[("host", host)])
}

/// Does something at once, and only says its value.
fn acts(row: &Row) -> bool {
    matches!(
        row.key.as_str(),
        "stop-host" | "sound-test" | "host-address"
    )
}

/// Has a text box now.
fn boxed(app: &App, row: &Row) -> bool {
    let expanded = app.settings_page.expanded.as_ref() == Some(&row.key);
    let text = row.typed() && row.kind == Kind::Text;
    !acts(row) && (text || expanded && matches!(row.kind, Kind::Number | Kind::Port))
}

fn value_of<'a>(row: &'a Row, display: &'a str, options: &'a [&'a str]) -> Field<'a> {
    let selected = row.choices.iter().position(|(v, _)| v == &row.value);
    match (row.kind, selected) {
        _ if acts(row) => Field::Plain(display),
        (Kind::Switch, _) => Field::Switch(&row.key, row.value == true),
        _ if !row.editable() => Field::Plain(display),
        (Kind::Choice, Some(at)) if row.segmented() => Field::Segments(options, at),
        (Kind::Choice, _) => Field::Choice(display),
        // Left and Right change it, so it has the arrows.
        (Kind::Number | Kind::Stepper, _) => Field::Number(display),
        _ => Field::Plain(display),
    }
}

/// One registry row (`SettingRow` through `SettingControl`): a switch, a value that steps,
/// a text field, or a read-only value. Its failure sits under it.
pub(super) fn setting_row<'a>(app: &'a App, row: Row, palette: Palette) -> Element<'a, Message> {
    let language = app.language;
    let key = row_key(&row.key);
    let lit = lit(app, &key);
    let label = label_of(language, &row);
    let error = app
        .settings_page
        .errors
        .get(&row.key)
        .cloned()
        .unwrap_or_default();
    let expanded = app.settings_page.expanded.as_ref() == Some(&row.key);
    let drawn: Element<'a, Message> = if let Some(blocked) = &row.blocked {
        ui::locked::row(&label, &why(language, blocked), lit, palette)
    } else if acts(&row) {
        ui::field::interactive(
            &label,
            Default::default(),
            Field::Plain(&row.display()),
            lit,
            palette,
            press(&key),
            None,
        )
    } else if boxed(app, &row) {
        let setting = row.key.clone();
        let shown = app
            .settings_page
            .drafts
            .get(&row.key)
            .cloned()
            .unwrap_or_else(|| row.display());
        let empty = i18n::t(language, "common.notSet");
        let input = ui::field::input(&empty, &shown, false, palette)
            .id(key.clone())
            .on_input(move |v| Message::Settings(Msg::Draft(setting.clone(), v)))
            .on_submit(Message::Settings(Msg::Submit(row.key.clone())));
        ui::field::text_row(
            label,
            input,
            Some(&shown),
            &error,
            row.kind != Kind::Text,
            lit,
            palette,
        )
    } else if row.editable()
        && matches!(
            row.kind,
            Kind::Switch | Kind::Choice | Kind::Number | Kind::Stepper | Kind::Port
        )
    {
        let display = display_of(language, &row);
        let labels: Vec<_> = row
            .choices
            .iter()
            .map(|(v, name)| {
                let id = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
                i18n::setting_text(language, &format!("{}={id}", row.key), name)
            })
            .collect();
        let labels: Vec<_> = labels.iter().map(String::as_str).collect();
        let control = ui::field::interactive(
            &label,
            ui::field::Beside {
                error: &error,
                ..Default::default()
            },
            value_of(&row, &display, &labels),
            lit,
            palette,
            press(&key),
            Some(&|delta| Message::Settings(Msg::Step(row.key.clone(), delta))),
        );
        if expanded && row.kind == Kind::Stepper {
            let setting = row.key.clone();
            ui::field::slider(
                control,
                &label,
                app.settings_page
                    .described
                    .as_ref()
                    .map_or(&[][..], |d| d.stops(&row.key)),
                row.range,
                row.value.as_i64().unwrap_or_default(),
                move |next| Message::Settings(Msg::Slider(setting.clone(), next)),
            )
        } else {
            control
        }
    } else if row.kind == Kind::Switch {
        ui::row::switch_row(
            &key,
            label,
            row.value == true,
            &error,
            lit,
            palette,
            row.editable().then(|| press(&key)),
        )
    } else {
        let end = ui::row::End::value(display_of(language, &row));
        ui::row::Row {
            note: ui::row::failed(&error, palette),
            ..ui::row::Row::new(label, end, lit)
        }
        .view(
            palette,
            (row.editable() && row.pressed().is_some()).then(|| press(&key)),
        )
    };
    let drawn = crate::accessibility::mark(drawn, || crate::accessibility::Spec {
        expanded: Some(expanded),
        ..crate::accessibility::Spec::new(accesskit::Role::GenericContainer, "")
    });
    hot(drawn, &key)
}
