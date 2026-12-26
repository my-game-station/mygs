//! MyGS's own update: when to look for one, what was found and how far it is. The notice, the
//! badge, the row on Downloads and Settings › About all read this one state.
use crate::i18n::{Language, t, t_with};
use mygs_library::version::Version;
use serde_json::{Value, json};

/// After a good answer while MyGS stays open, when it is opened or comes back to the front, and
/// after a failed one, in seconds.
const AGAIN: f64 = 3. * 60. * 60.;
const OPENED: f64 = 30. * 60.;
const RETRY: f64 = 15. * 60.;
/// A version that was told of is told of again after this long.
const REMIND: f64 = 24. * 60. * 60.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppUpdateRef {
    pub version: String,
    pub page: String,
    /// MyGS installs it itself; otherwise its page opens.
    pub in_place: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Step {
    #[default]
    Idle,
    Downloading(Option<u64>),
    Installing,
    /// Installed; with why the last press did not restart MyGS.
    Restart(Option<String>),
    Restarting,
    /// The bridge's code.
    Failed(String),
}

/// How the last check the person asked for ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    UpToDate,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Check,
    Update,
    Page,
    Restart,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub title: String,
    pub line: String,
    pub failed: bool,
    pub bar: Option<f64>,
}

/// A bridge call.
pub type Call = (&'static str, Value);

#[derive(Debug, Default)]
pub struct AppUpdate {
    pub found: Option<AppUpdateRef>,
    pub step: Step,
    pub checking: bool,
    pub answer: Option<Answer>,
    asked: bool,
    /// The last good check and its channel, and the last failed one, in seconds since the epoch.
    good: Option<(f64, String)>,
    failed: Option<f64>,
    channel: String,
    /// The version last told of, and when.
    told: Option<(f64, String)>,
}

fn found(reply: &Value) -> Option<AppUpdateRef> {
    Some(AppUpdateRef {
        version: reply["version"].as_str()?.to_owned(),
        page: reply["page"].as_str()?.to_owned(),
        in_place: reply["inPlace"] == json!(true),
    })
}

/// `at` is less than `wait` ago. A clock that was set back does not hold a check up.
fn within(at: f64, now: f64, wait: f64) -> bool {
    (0. ..wait).contains(&(now - at))
}

impl AppUpdate {
    /// What the last run kept, without a find that is installed by now.
    pub fn restore(&mut self, kept: &Value, installed: &str) {
        if kept["version"] != 1 {
            return;
        }
        let good = kept["checked"].as_f64().zip(kept["channel"].as_str());
        self.good = good.map(|(at, channel)| (at, channel.to_owned()));
        let told = kept["toldAt"].as_f64().zip(kept["told"].as_str());
        self.told = told.map(|(at, version)| (at, version.to_owned()));
        let newer = |f: &AppUpdateRef| Version::parse(&f.version) > Version::parse(installed);
        self.found = found(&kept["found"]).filter(newer);
    }

    /// What the next run needs of this one.
    pub fn kept(&self) -> Option<Value> {
        let (checked, channel) = self.good.as_ref()?;
        let found = self.found.as_ref();
        let told = self.told.as_ref();
        Some(json!({"version": 1, "checked": checked, "channel": channel,
            "toldAt": told.map(|t| t.0), "told": told.map(|t| &t.1),
            "found": found.map(|f| json!({"version": f.version, "page": f.page, "inPlace": f.in_place}))}))
    }

    pub fn busy(&self) -> bool {
        matches!(
            self.step,
            Step::Downloading(_) | Step::Installing | Step::Restarting
        )
    }

    /// The check to make now by itself, if one is due; sooner when MyGS was just `opened`.
    pub fn due(
        &mut self,
        now: f64,
        opened: bool,
        enabled: bool,
        channel: &str,
        playing: bool,
    ) -> Option<Call> {
        let wait = if opened { OPENED } else { AGAIN };
        let good = self.good.as_ref();
        let recent = good.is_some_and(|(at, of)| of == channel && within(*at, now, wait))
            || self.failed.is_some_and(|at| within(at, now, RETRY));
        if recent || !enabled || playing {
            return None;
        }
        self.check(channel)
    }

    /// The check the person asked for: any time, and it says how it ended.
    pub fn ask(&mut self, channel: &str) -> Option<Call> {
        let call = self.check(channel);
        self.asked |= self.checking;
        self.answer = None;
        call
    }

    fn check(&mut self, channel: &str) -> Option<Call> {
        // An update that runs or waits for the restart is not looked for again.
        if self.checking || self.busy() || matches!(self.step, Step::Restart(_)) {
            return None;
        }
        self.checking = true;
        channel.clone_into(&mut self.channel);
        Some(("app.update-check", json!({ "channel": channel })))
    }

    /// The check's reply. True when there is something new to keep.
    pub fn checked(&mut self, now: f64, reply: Result<Value, Value>) -> bool {
        self.checking = false;
        let asked = std::mem::take(&mut self.asked);
        let answer = match reply {
            Ok(reply) => {
                let new = found(&reply);
                // One started while the check was out goes on.
                if !self.busy() && self.found != new {
                    (self.found, self.step) = (new, Step::Idle);
                }
                self.good = Some((now, self.channel.clone()));
                self.failed = None;
                Answer::UpToDate
            }
            Err(_) => {
                self.failed = Some(now);
                Answer::Failed
            }
        };
        if asked {
            self.answer = Some(answer);
        }
        answer == Answer::UpToDate
    }

    /// The notice for a version that was found: once, and again a day later while it waits.
    pub fn notice(
        &mut self,
        language: Language,
        now: f64,
        playing: bool,
    ) -> Option<(String, AppUpdateRef)> {
        let found = self.found.clone().filter(|_| !playing)?;
        let told = self.told.as_ref();
        let told = told.is_some_and(|(at, v)| *v == found.version && within(*at, now, REMIND));
        if self.step != Step::Idle || told {
            return None;
        }
        self.told = Some((now, found.version.clone()));
        Some((self.title(language)?, found))
    }

    pub fn title(&self, language: Language) -> Option<String> {
        let version = &self.found.as_ref()?.version;
        Some(t_with(
            language,
            "notif.appAvailable",
            &[("version", version)],
        ))
    }

    /// What the card on Downloads says: its title, the line under it and whether that is a
    /// failure, and how full its bar is while the update runs.
    pub fn card(&self, language: Language, installed: &str) -> Option<Card> {
        let version = &self.found.as_ref()?.version;
        let of = |key: &str, version: &str| t_with(language, key, &[("version", version)]);
        let (mut line, failed) = self.line(language);
        let title = match self.step {
            Step::Downloading(_) | Step::Installing => of("update.updating", version),
            Step::Restart(_) | Step::Restarting => of("update.ready", version),
            Step::Idle | Step::Failed(_) => self.title(language)?,
        };
        if self.step == Step::Idle {
            line = of("update.have", installed);
        }
        let bar = match self.step {
            Step::Downloading(percent) => Some(percent.unwrap_or(0) as f64 / 100.),
            Step::Installing => Some(1.),
            _ => None,
        };
        Some(Card {
            title,
            line,
            failed,
            bar,
        })
    }

    /// Update now, or Try again.
    pub fn start(&mut self) -> Option<Call> {
        let found = self.found.as_ref()?;
        if self.busy() || matches!(self.step, Step::Restart(_)) {
            return None;
        }
        if !found.in_place {
            return self.page();
        }
        self.step = Step::Downloading(None);
        Some(("app.update-install", json!({"version": found.version})))
    }

    pub fn page(&self) -> Option<Call> {
        let page = &self.found.as_ref()?.page;
        Some(("app.open-url", json!({ "url": page })))
    }

    /// `app.update-status`, read while the update runs.
    pub fn progress(&mut self, status: &Value) {
        if !matches!(self.step, Step::Downloading(_) | Step::Installing) {
            return;
        }
        match status["step"].as_str() {
            Some("download") => self.step = Step::Downloading(status["percent"].as_u64()),
            Some("install") => self.step = Step::Installing,
            _ => {}
        }
    }

    pub fn installed(&mut self, result: Result<(), String>) {
        self.step = match result {
            Ok(()) => Step::Restart(None),
            Err(code) => Step::Failed(code),
        };
    }

    pub fn restart(&mut self, playing: bool) -> Option<Call> {
        if !matches!(self.step, Step::Restart(_)) {
            return None;
        }
        if playing {
            self.step = Step::Restart(Some("update-game-runs".into()));
            return None;
        }
        self.step = Step::Restarting;
        Some(("app.update-restart", json!({})))
    }

    /// The restart was refused, or MyGS is still here after it (`why` is empty then).
    pub fn stayed(&mut self, why: Option<String>) {
        if self.step == Step::Restarting {
            self.step = Step::Restart(why);
        }
    }

    /// What can be pressed, the main one first. One that waits stays, unpressable.
    pub fn acts(&self) -> Vec<Act> {
        match &self.step {
            _ if self.found.is_none() => vec![Act::Check],
            Step::Restart(_) | Step::Restarting => vec![Act::Restart],
            Step::Failed(code) if by_hand(code) => vec![Act::Update, Act::Page],
            _ => vec![Act::Update],
        }
    }

    pub fn waits(&self) -> bool {
        self.busy() || (self.checking && self.found.is_none())
    }

    /// The words on the button of `act`; `about` names the version on it.
    pub fn label(&self, language: Language, act: Act, about: bool) -> String {
        let key = match act {
            Act::Check => "update.check",
            Act::Restart => "update.restart",
            Act::Page => "update.page",
            Act::Update if matches!(self.step, Step::Failed(_)) => "update.tryAgain",
            Act::Update if about => {
                let version = self.found.as_ref().map_or("", |f| &f.version);
                return t_with(language, "update.to", &[("version", version)]);
            }
            Act::Update => "update.now",
        };
        t(language, key)
    }

    /// How far it is, or what went wrong (true), in short words.
    pub fn line(&self, language: Language) -> (String, bool) {
        let failed = |code: &str| (t(language, words(code)), true);
        let plain = |key: &str| (t(language, key), false);
        match (&self.step, self.answer) {
            _ if self.checking && self.asked => plain("update.checking"),
            (Step::Downloading(Some(n)), _) => {
                let n = n.to_string();
                let said = t_with(language, "update.downloading", &[("percent", &n)]);
                (said, false)
            }
            (Step::Downloading(None), _) => plain("update.downloadStarts"),
            (Step::Installing, _) => plain("update.installing"),
            (Step::Failed(code) | Step::Restart(Some(code)), _) => failed(code),
            // A version found since then says more than how that check ended.
            _ if self.found.is_some() => Default::default(),
            (Step::Idle, Some(Answer::UpToDate)) => plain("update.upToDate"),
            (Step::Idle, Some(Answer::Failed)) => (t(language, "update.checkFailed"), true),
            _ => Default::default(),
        }
    }
}

/// Failures that another try will hardly mend: the release's page is offered beside it.
fn by_hand(code: &str) -> bool {
    !matches!(
        code,
        "update-download-failed" | "update-damaged" | "update-save-failed"
    )
}

fn words(code: &str) -> &'static str {
    match code {
        "update-download-failed" => "update.downloadFailed",
        "update-damaged" => "update.damaged",
        "update-save-failed" => "update.saveFailed",
        "update-not-allowed" => "update.notAllowed",
        "update-no-permission" => "update.noPermission",
        "update-install-failed" => "update.installFailed",
        "update-game-runs" => "update.gameRuns",
        "update-downloads-run" => "update.downloadsRun",
        "update-restart-failed" => "update.restartFailed",
        "management-active" => "exit.hostBusy",
        _ => "update.failed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Language::En;

    const HOUR: f64 = 3600.;
    const NOW: f64 = 1_766_000_000.;

    fn newer(version: &str) -> Value {
        json!({"version": version, "page": "https://p", "inPlace": true})
    }
    fn with(version: &str) -> AppUpdate {
        let mut update = AppUpdate::default();
        assert!(update.due(NOW, false, true, "stable", false).is_some());
        assert!(update.checked(NOW, Ok(newer(version))));
        update
    }

    #[test]
    fn checks_three_hours_after_an_answer_and_a_quarter_after_a_failure() {
        let mut update = AppUpdate::default();
        assert_eq!(
            update.due(NOW, false, true, "stable", true),
            None,
            "in play"
        );
        assert_eq!(update.due(NOW, false, false, "stable", false), None, "off");
        let call = update.due(NOW, false, true, "testing", false);
        assert_eq!(
            call,
            Some(("app.update-check", json!({"channel": "testing"})))
        );
        assert_eq!(
            update.due(NOW, false, true, "testing", false),
            None,
            "one is out"
        );
        assert!(!update.checked(NOW, Err(json!("offline"))));
        assert_eq!(
            update.due(NOW + 0.24 * HOUR, false, true, "testing", false),
            None
        );
        let later = NOW + 0.26 * HOUR;
        assert!(update.due(later, false, true, "testing", false).is_some());
        assert!(update.checked(later, Ok(json!({}))));
        assert_eq!(
            update.due(later + 2.9 * HOUR, false, true, "testing", false),
            None
        );
        // Another channel, a clock set back and the time gone by each ask again.
        for (at, channel) in [
            (later + HOUR, "stable"),
            (later - HOUR, "testing"),
            (later + 3.1 * HOUR, "testing"),
        ] {
            let mut next = AppUpdate::default();
            next.restore(&update.kept().unwrap(), "0.30.0");
            assert!(next.due(at, false, true, channel, false).is_some(), "{at}");
        }
        assert_eq!(update.line(En), Default::default(), "no words unasked");
    }

    #[test]
    fn opening_it_looks_again_after_half_an_hour() {
        let mut update = with("0.31.0");
        let soon = NOW + 0.4 * HOUR;
        assert_eq!(update.due(soon, true, true, "stable", false), None);
        let later = NOW + 0.6 * HOUR;
        assert_eq!(
            update.due(later, false, true, "stable", false),
            None,
            "it stayed open"
        );
        assert!(update.due(later, true, true, "stable", false).is_some());
    }

    #[test]
    fn a_version_that_waits_is_told_of_once_a_day_also_over_a_restart() {
        let mut update = with("0.31.0");
        assert!(update.notice(En, NOW, false).is_some());
        for (after, told) in [(1., false), (23.9, false), (24.1, true)] {
            let mut next = AppUpdate::default();
            next.restore(&update.kept().unwrap(), "0.30.0");
            let notice = next.notice(En, NOW + after * HOUR, false);
            assert_eq!(notice.is_some(), told, "{after} hours later");
        }
        update.checked(NOW, Ok(newer("0.32.0")));
        assert!(
            update.notice(En, NOW + 1., false).is_some(),
            "a newer one at once"
        );
    }

    #[test]
    fn the_next_run_knows_the_check_and_a_find_that_is_still_newer() {
        let kept = with("0.31.0").kept().unwrap();
        for (installed, known) in [("0.30.0", true), ("0.31.0", false), ("0.32.0", false)] {
            let mut next = AppUpdate::default();
            next.restore(&kept, installed);
            assert_eq!(next.found.is_some(), known, "{installed}");
            assert_eq!(next.due(NOW + HOUR, false, true, "stable", false), None);
        }
        for broken in [
            json!(null),
            json!({"version": 2}),
            json!({"version": 1, "checked": "x"}),
        ] {
            let mut next = AppUpdate::default();
            next.restore(&broken, "0.30.0");
            assert!(next.found.is_none() && next.due(NOW, false, true, "stable", false).is_some());
        }
    }

    #[test]
    fn one_notice_for_a_version_and_none_in_play() {
        let mut update = with("0.31.0");
        assert_eq!(update.notice(En, NOW, true), None);
        let (words, target) = update.notice(En, NOW, false).unwrap();
        assert_eq!(words, "MyGS 0.31.0 is available");
        assert!(target.in_place);
        update.checked(NOW, Ok(newer("0.31.0")));
        assert_eq!(update.notice(En, NOW, false), None);
        update.checked(NOW, Ok(newer("0.32.0")));
        assert!(update.notice(En, NOW, false).is_some());
        // A failed check forgets nothing; a release that was withdrawn goes.
        update.checked(NOW, Err(json!("offline")));
        assert!(update.found.is_some());
        update.checked(NOW, Ok(json!({})));
        assert!(update.found.is_none());
    }

    #[test]
    fn a_check_that_was_asked_for_says_how_it_ended() {
        let mut update = AppUpdate::default();
        assert_eq!(update.acts(), [Act::Check]);
        for (reply, words) in [
            (Ok(json!({})), "Up to date"),
            (Err(json!("x")), "Could not check for updates"),
        ] {
            assert!(update.ask("stable").is_some());
            assert!(update.waits() && update.ask("stable").is_none());
            assert_eq!(update.line(En).0, "Checking");
            update.checked(NOW, reply);
            assert_eq!(update.line(En).0, words);
        }
        // One that was already out by itself is the asked one from now on.
        assert!(
            update
                .due(NOW + 2. * HOUR, false, true, "x", false)
                .is_some()
        );
        assert!(update.ask("x").is_none());
        update.checked(NOW, Ok(newer("0.31.0")));
        assert_eq!(update.label(En, Act::Update, true), "Update to 0.31.0");
        assert_eq!(update.line(En).0, "");
        // Nor does an old failure stand beside a version found later.
        update.answer = Some(Answer::Failed);
        assert_eq!(update.line(En).0, "");
    }

    #[test]
    fn the_card_says_what_happens_and_fills_its_bar() {
        let mut update = with("0.31.0");
        let mut says = |step: Step| {
            update.step = step;
            let card = update.card(En, "0.30.0").unwrap();
            (card.title, card.line, card.bar)
        };
        let said = |title: &str, line: &str, bar| (title.to_owned(), line.to_owned(), bar);
        let ready = "MyGS 0.31.0 is available";
        assert_eq!(says(Step::Idle), said(ready, "You have 0.30.0", None));
        let runs = "Updating MyGS to 0.31.0";
        assert_eq!(
            says(Step::Downloading(Some(42))),
            said(runs, "Downloading 42%", Some(0.42))
        );
        assert_eq!(says(Step::Installing), said(runs, "Installing", Some(1.)));
        let next = "MyGS 0.31.0 is ready";
        assert_eq!(says(Step::Restart(None)), said(next, "", None));
        let failed = says(Step::Failed("update-damaged".into()));
        assert_eq!(failed, said(ready, "The download is damaged", None));
        assert_eq!(AppUpdate::default().card(En, "0.30.0"), None);
    }

    #[test]
    fn an_update_goes_from_the_press_to_the_restart() {
        let mut update = with("0.31.0");
        assert_eq!(update.label(En, Act::Update, false), "Update now");
        let call = update.start();
        assert_eq!(
            call,
            Some(("app.update-install", json!({"version": "0.31.0"})))
        );
        assert!(update.start().is_none() && update.ask("stable").is_none());
        update.progress(&json!({"step": "download", "percent": 42}));
        assert_eq!(update.line(En).0, "Downloading 42%");
        update.progress(&json!({"step": "install"}));
        assert_eq!(update.line(En).0, "Installing");
        update.installed(Ok(()));
        // A late answer changes nothing.
        update.progress(&json!({"step": "download", "percent": 99}));
        assert_eq!(update.acts(), [Act::Restart]);
        assert_eq!(update.label(En, Act::Restart, false), "Restart to finish");
        assert_eq!(update.restart(true), None);
        assert_eq!(update.line(En), ("A game is running".into(), true));
        assert!(update.restart(false).is_some());
        assert!(update.waits() && update.restart(false).is_none());
        update.stayed(Some("update-downloads-run".into()));
        assert_eq!(update.line(En).0, "Downloads are running");
        assert!(update.restart(false).is_some());
    }

    #[test]
    fn a_failure_says_why_and_offers_another_try_and_the_page_where_it_helps() {
        let mut update = with("0.31.0");
        for (code, words, acts) in [
            (
                "update-download-failed",
                "Could not download the update",
                vec![Act::Update],
            ),
            (
                "update-not-allowed",
                "The update was not allowed",
                vec![Act::Update, Act::Page],
            ),
            (
                "Something new",
                "Could not update",
                vec![Act::Update, Act::Page],
            ),
        ] {
            assert!(update.start().is_some());
            update.installed(Err(code.into()));
            assert_eq!(update.line(En), (words.into(), true));
            assert_eq!(update.acts(), acts);
            assert_eq!(update.label(En, Act::Update, true), "Try again");
        }
    }

    #[test]
    fn an_install_it_does_not_know_gets_the_page() {
        let mut update = with("0.31.0");
        update.found.as_mut().unwrap().in_place = false;
        assert_eq!(
            update.start(),
            Some(("app.open-url", json!({"url": "https://p"})))
        );
        assert_eq!(update.step, Step::Idle);
    }
}
