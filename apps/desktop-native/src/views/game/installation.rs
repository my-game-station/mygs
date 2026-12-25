//! Downloads owns job transitions and notifications. The same host snapshot
//! supplies the installation row and the failure line on the selected game.
use super::*;
use crate::i18n::tr;
pub(super) fn progress<'a>(p: Palette) -> Element<'a, Message> {
    let line = row![
        ui::loading::spinner(tokens::TYPE_16, p.muted, 0.),
        text(tr("Uninstalling"))
            .size(tokens::TYPE_14)
            .color(p.muted)
    ]
    .spacing(tokens::SPACE_2)
    .align_y(iced::Alignment::Center);
    crate::accessibility::status(line, || tr("Uninstalling").into())
}
fn uninstalls(app: &App) -> impl Iterator<Item = (&jobs::Job, String)> {
    let jobs = app.downloads.local.jobs.iter().chain(&app.downloads.remote);
    let jobs = jobs.filter(|job| job.kind == "uninstall");
    jobs.filter_map(|job| Some((job, crate::views::downloads::game_of(app, job)?.key())))
}
pub fn sync(app: &mut App) -> Task<Message> {
    let running = uninstalls(app).filter(|(job, _)| !job.finished());
    let asked = app.downloads.finishes.waiting().map(str::to_owned);
    app.game.uninstalling = running.map(|(_, key)| key).chain(asked).collect();
    let Some(game) = current(app) else {
        return Task::none();
    };
    let key = game.key();
    if app.route.modal.is_empty()
        && app
            .panel
            .as_ref()
            .is_some_and(|p| p.tab == Tab::Maintenance)
    {
        let gone = app.focus.focused.as_deref().is_some_and(|key| {
            let items = layer_items(app).unwrap_or_default().0;
            key.starts_with("panel:act:") && !items.iter().any(|item| item.key == key)
        });
        // An uninstall takes other rows with it, also when it was started elsewhere.
        let mut rows = layout::maintenance_rows(app, game).into_iter();
        if gone && let Some(next) = rows.find(|r| r.id != "uninstall") {
            app.focus.focus(format!("panel:act:{}", next.id))
        }
    }
    let latest = uninstalls(app)
        .filter(|(_, of)| *of == key)
        .map(|(job, _)| job)
        .max_by(|a, b| a.updated.total_cmp(&b.updated));
    let error = latest.filter(|job| job.state == "failed").map(|job| {
        match job.last_error_code.as_deref() {
            Some("uninstall-by-client") => tr("Uninstall it in Steam"),
            _ => tr("Couldn't uninstall"),
        }
    });
    if let Some(word) = error {
        app.game.uninstall_error.insert(key, word.into());
    } else {
        app.game.uninstall_error.remove(&key);
    }
    Task::none()
}
