//! Title-bar activity: the games that download now (state/activity.ts).
use super::{Job, job_category};
use crate::i18n::tr_with;

pub fn activity(jobs: &[Job]) -> Option<String> {
    let mut count = 0;
    let mut title = None;
    let mut bytes = 0.;
    let mut total = 0.;
    let mut shares = 0.;
    let mut measured = 0;
    for job in jobs
        .iter()
        .filter(|j| j.state == "running" && j.kind == "download" && job_category(j) == "downloads")
    {
        count += 1;
        title = job.title.as_deref().filter(|name| !name.is_empty());
        if let (Some(done), Some(size)) = (job.progress.done, job.progress.total)
            && size > 0.
        {
            bytes += done;
            total += size;
        } else if let Some(f) = job.progress.fraction {
            shares += f;
            measured += 1;
        }
    }
    if count == 0 {
        return None;
    }
    let share = match (total > 0., measured > 0) {
        (true, false) => Some(bytes / total),
        (false, true) => Some(shares / f64::from(measured)),
        _ => None,
    };
    let percent = share.map(|f| (f * 100.).floor());
    let game = title.filter(|_| count == 1);
    Some(match (game, percent) {
        (Some(game), Some(n)) => {
            tr_with("Downloading {game} · {n}%", &[("game", &game), ("n", &n)])
        }
        (Some(game), None) => tr_with("Downloading {game}", &[("game", &game)]),
        (None, Some(percent)) => crate::i18n::count_with(
            count,
            "Downloading 1 game · {percent}%",
            "Downloading {n} games · {percent}%",
            &[("percent", &percent)],
        ),
        (None, None) => crate::i18n::count(count, "Downloading 1 game", "Downloading {n} games"),
    })
}

#[test]
fn aggregate_only_active_downloads_and_do_not_mix_units() {
    let mut a = Job {
        kind: "download".into(),
        state: "running".into(),
        title: Some("Fixture".into()),
        ..Default::default()
    };
    assert_eq!(
        activity(&[a.clone()]).as_deref(),
        Some("Downloading Fixture")
    );
    a.progress.fraction = Some(0.333);
    let mut b = a.clone();
    b.state = "queued".into();
    assert_eq!(
        activity(&[a.clone(), b.clone()]).as_deref(),
        Some("Downloading Fixture · 33%"),
        "one waits in the queue"
    );
    let mut tool = a.clone();
    tool.kind = "extension-install".into();
    assert_eq!(activity(&[tool.clone(), b.clone()]), None);
    assert_eq!(
        activity(&[a.clone(), tool]).as_deref(),
        Some("Downloading Fixture · 33%")
    );
    b.state = "running".into();
    b.progress.done = Some(1.);
    b.progress.total = Some(5.);
    assert_eq!(
        activity(&[a.clone(), b.clone()]).as_deref(),
        Some("Downloading 2 games")
    );
    a.state = "completed".into();
    assert_eq!(
        activity(&[a, b]).as_deref(),
        Some("Downloading Fixture · 20%")
    );
}
