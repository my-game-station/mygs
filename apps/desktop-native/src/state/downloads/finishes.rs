//! One notice per transition. The first successful read establishes history per host.
use super::*;
use crate::i18n::{t, t_with};

pub(super) fn reason(language: Language, job: &Job) -> String {
    typed_reason(language, job).unwrap_or_else(|| t(language, "uninstall.failed"))
}

fn typed_reason(language: Language, job: &Job) -> Option<String> {
    let store = if job.store.is_empty() {
        t(language, "uninstall.itsStore")
    } else {
        crate::state::titles::source_name(&job.store).to_owned()
    };
    let key = match job.last_error_code.as_deref() {
        Some("busy" | "game-running") => "uninstall.running",
        Some("not-installed") => "uninstall.gone",
        Some("uninstall-by-client") => "uninstall.inStore",
        Some("client-required") => "uninstall.needsStore",
        Some("conflict") => "uninstall.storeClosed",
        Some("installation-changed") => "uninstall.changed",
        _ => return None,
    };
    Some(t_with(language, key, &[("store", &store)]))
}

pub fn notice(language: Language, job: &Job) -> Option<(String, bool)> {
    if job.kind != "uninstall" {
        return None;
    }
    let game = job
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    match job.state.as_str() {
        "completed" => {
            let game = game.map_or_else(|| t(language, "notif.game"), str::to_owned);
            let words = t_with(language, "uninstall.done", &[("game", &game)]);
            Some((words, false))
        }
        "failed" if job.last_error_code.as_deref() == Some("not-installed") => Some((
            format!(
                "{}: {}",
                game.unwrap_or_default(),
                t(language, "uninstall.gone")
            ),
            false,
        )),
        "failed" => {
            let mut message = match game {
                Some(game) => t_with(language, "uninstall.failedGame", &[("game", game)]),
                None => t(language, "uninstall.failed"),
            };
            if let Some(detail) = typed_reason(language, job) {
                message.push_str(": ");
                message.push_str(&detail);
            }
            Some((message, true))
        }
        _ => None,
    }
}

#[derive(Clone, Default, Debug)]
pub struct Finishes {
    seen: HashMap<String, HashSet<String>>,
    /// By game: its uninstall, and whether a read that began before it is still out.
    pending: HashMap<String, (String, bool)>,
}
impl Finishes {
    /// `reading`: a read of the host's jobs is out, which cannot know this one.
    pub fn queue(&mut self, game: String, host: &str, id: &str, reading: bool) {
        self.pending.insert(game, (format!("{host}:{id}"), reading));
    }
    /// The games whose uninstall was asked for and is not over.
    pub fn waiting(&self) -> impl Iterator<Item = &str> {
        self.pending.keys().map(String::as_str)
    }
    /// After a read of the host's jobs. An uninstall that is not among them is over too: it was
    /// cleared before anyone saw it finish.
    pub fn observe(&mut self, host: &str, jobs: &[Job]) -> Vec<Job> {
        let mut done = HashSet::new();
        let mut fresh = vec![];
        for j in jobs.iter().filter(|j| {
            j.host() == host && (j.state == "completed" || j.kind == "uninstall" && j.finished())
        }) {
            let key = j.key();
            let asked = self.pending.values().any(|(v, _)| *v == key);
            self.pending.retain(|_, (v, _)| *v != key);
            if done.insert(key.clone())
                && (asked || self.seen.get(host).is_some_and(|seen| !seen.contains(&key)))
            {
                fresh.push(j.clone());
            }
        }
        self.seen.insert(host.into(), done);
        let own = format!("{host}:");
        self.pending.retain(|_, (key, reading)| {
            !key.starts_with(&own)
                || std::mem::take(reading)
                || jobs.iter().any(|job| job.key() == *key)
        });
        fresh
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Language::{Ar, En};
    fn example(code: &str) -> Job {
        Job {
            id: "u1".into(),
            kind: "uninstall".into(),
            title: Some("Steam fixture".into()),
            store: "steam".into(),
            state: "failed".into(),
            last_error_code: Some(code.into()),
            ..Job::default()
        }
    }
    #[test]
    fn uninstall_errors_are_typed_and_have_no_retry() {
        for (code, words) in [
            ("game-running", "Close the game first"),
            ("busy", "Close the game first"),
            ("not-installed", "Already uninstalled"),
            ("uninstall-by-client", "Uninstall it in Steam"),
            ("client-required", "Steam is needed to uninstall this"),
            ("conflict", "Steam closed, try again"),
            ("installation-changed", "Open Steam to remove it"),
            ("unknown", "Couldn't uninstall"),
        ] {
            let job = example(code);
            assert_eq!(reason(En, &job), words);
            assert!(job_actions(&job).toggle.is_none());
        }
        assert_eq!(
            notice(En, &example("uninstall-by-client")),
            Some((
                "Couldn't uninstall Steam fixture: Uninstall it in Steam".into(),
                true
            ))
        );
        assert_eq!(
            notice(En, &example("not-installed")),
            Some(("Steam fixture: Already uninstalled".into(), false))
        );
    }
    #[test]
    fn a_fast_job_may_finish_on_the_first_read_but_history_stays_quiet() {
        let mut f = Finishes::default();
        let mut j = example("busy");
        assert!(f.observe("local", &[j.clone()]).is_empty());
        f.queue("deck:game".into(), "deck", "u1", false);
        j.host_id = Some("deck".into());
        j.state = "completed".into();
        assert_eq!(f.observe("deck", &[j.clone()]).len(), 1);
        assert_eq!(f.waiting().count(), 0);
        assert_eq!(
            notice(En, &j),
            Some(("Steam fixture uninstalled".into(), false))
        );
        let arabic = notice(Ar, &j).unwrap().0;
        assert_eq!(arabic, "أُلغي تثبيت Steam fixture");
        let row = finished_parts(Ar, &example("busy"), 0.);
        assert_eq!(row.detail(), "أغلق اللعبة أولًا");
        assert!(f.observe("deck", &[j]).is_empty());
    }
    #[test]
    fn an_uninstall_that_was_cleared_unseen_no_longer_waits() {
        let mut f = Finishes::default();
        let job = |state: &str| Job {
            host_id: Some("deck".into()),
            state: state.into(),
            ..example("busy")
        };
        f.queue("deck:game".into(), "deck", "u1", true);
        assert!(f.observe("deck", &[]).is_empty());
        assert_eq!(
            f.waiting().count(),
            1,
            "that read began before the uninstall"
        );
        f.observe("deck", &[job("running")]);
        f.observe("local", &[]);
        assert_eq!(f.waiting().count(), 1);
        f.observe("deck", &[]);
        assert_eq!(f.waiting().count(), 0);
    }
}
