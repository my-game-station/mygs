//! Save transfers live on the game page, outside the Downloads list.
use super::*;
use crate::i18n::{later, tr, tr_with};
use crate::state::{downloads::Job, notices::without_paths};

pub(crate) fn current_job<'a>(app: &'a App, game: &Game) -> Option<&'a Job> {
    let jobs = &app.downloads;
    let matching = jobs.local.jobs.iter().chain(&jobs.remote).filter(|j| {
        matches!(j.kind.as_str(), "move" | "cloud_upload")
            && crate::views::downloads::game_of(app, j).is_some_and(|g| g.key() == game.key())
    });
    newest(matching)
}

fn newest<'a>(jobs: impl Iterator<Item = &'a Job> + Clone) -> Option<&'a Job> {
    let latest = |a: &&Job, b: &&Job| {
        a.updated
            .total_cmp(&b.updated)
            .then_with(|| a.order.total_cmp(&b.order))
    };
    jobs.clone()
        .filter(|j| !j.finished())
        .max_by(latest)
        .or_else(|| jobs.max_by(latest).filter(|j| j.state == "failed"))
}

pub(crate) fn buttons(job: &Job) -> Vec<(String, String)> {
    let upload = job.kind == "cloud_upload";
    let mut buttons = vec![];
    let mut add = |key: &str, of_upload: &str, of_move: &str| {
        if job.allows(key) {
            let label = if upload { of_upload } else { of_move };
            buttons.push((format!("job:{}:{key}", job.key()), label.to_owned()))
        }
    };
    match job.state.as_str() {
        "needs_owner" | "failed" | "cancelled" => {
            add("retry", tr("Retry upload"), tr("Retry move"))
        }
        "paused_by_user" => add("resume", tr("Resume upload"), tr("Resume move")),
        _ => {}
    }
    if !job.finished() {
        add("cancel", tr("Cancel upload"), tr("Cancel move"))
    }
    buttons
}

pub(super) fn sync(app: &mut App) {
    let Some(g) = current(app) else { return };
    if app.panel.is_some() || !app.route.modal.is_empty() {
        return;
    }
    let Some(k) = app
        .focus
        .focused
        .as_deref()
        .filter(|k| k.starts_with("job:"))
    else {
        return;
    };
    match super::download::replacement(app, g, k) {
        Some(None) => return,
        Some(Some(next)) => return app.focus.focus(next),
        None => {}
    }
    let actions = current_job(app, g).map(buttons).unwrap_or_default();
    if !actions.iter().any(|(id, _)| id == k) {
        match actions.iter().find(|(id, _)| !id.ends_with(":cancel")) {
            Some((id, _)) => app.focus.focus(id.clone()),
            None => super::focus_next(app),
        }
    }
}

pub(super) fn status(j: &Job) -> String {
    let upload = j.kind == "cloud_upload";
    // One whole text for an upload and one for a move.
    let of = |of_upload, of_move| if upload { of_upload } else { of_move };
    let why = without_paths(&j.status);
    let fix = without_paths(&j.fix);
    match j.state.as_str() {
        "running" if upload => tr("Uploading saves").into(),
        "running" => tr("Moving saves").into(),
        "queued" => of(tr("Save upload queued"), tr("Save move queued")).into(),
        "waiting_retry" => of(tr("Save upload retrying"), tr("Save move retrying")).into(),
        "needs_owner" if !fix.is_empty() => {
            let words = of(later("Save upload: {fix}"), later("Save move: {fix}"));
            tr_with(words, &[("fix", &fix)])
        }
        "needs_owner" => of(tr("Save upload needs you"), tr("Save move needs you")).into(),
        "failed" if !why.is_empty() && why != "Failed" => {
            let words = of(
                later("Save upload failed: {why}"),
                later("Save move failed: {why}"),
            );
            tr_with(words, &[("why", &why)])
        }
        "failed" => of(tr("Save upload failed"), tr("Save move failed")).into(),
        "completed" => of(tr("Save upload done"), tr("Save move done")).into(),
        "cancelled" => of(tr("Save upload cancelled"), tr("Save move cancelled")).into(),
        _ => of(tr("Save upload paused"), tr("Save move paused")).into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn upload_replaces_retry_with_cancel_and_hides_private_paths() {
        let mut j = Job {
            kind: "cloud_upload".into(),
            state: "needs_owner".into(),
            fix: "Check /home/example/file".into(),
            ..Default::default()
        };
        assert_eq!(status(&j), "Save upload needs you");
        assert_eq!(buttons(&j)[0].1, "Retry upload");
        // A paired host that would refuse Retry offers Cancel only.
        j.no_resume = true;
        assert_eq!(buttons(&j).len(), 1);
        assert_eq!(buttons(&j)[0].1, "Cancel upload");
        j.state = "running".into();
        assert_eq!(buttons(&j).len(), 1);
        assert_eq!(buttons(&j)[0].1, "Cancel upload");
        assert_eq!(status(&j), "Uploading saves");
    }
    #[test]
    fn a_new_success_retires_the_failed_move() {
        let j = Job {
            kind: "move".into(),
            state: "failed".into(),
            status: "Storage full".into(),
            ..Default::default()
        };
        assert_eq!(buttons(&j).len(), 1);
        assert_eq!(status(&j), "Save move failed: Storage full");
        let done = Job {
            state: "completed".into(),
            updated: 1.,
            ..j.clone()
        };
        assert!(newest([&j, &done].into_iter()).is_none());
    }
}
