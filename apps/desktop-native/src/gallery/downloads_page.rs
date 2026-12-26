//! Downloads: every state of a row, the queue, and Clear.
use super::*;
use crate::app::Section;
use crate::state::app_update::Step;
use crate::state::recomp_changes::tests::{long_reply, reply};

pub const SCENES: &[Scene] = &[
    Scene("downloads/list", "*mzh", |r| list(r, every())),
    Scene("downloads/app-update", "ash", |r| {
        list(r, vec![one("a", 0, "running", json!({}))]);
        r.app_update(Some(Step::Idle));
        r.focus("downloads:update");
    }),
    Scene("downloads/app-update-empty", "as", |r| {
        list(r, vec![]);
        r.app_update(Some(Step::Idle));
        r.focus("downloads:update");
    }),
    Scene("downloads/app-update-downloading", "as", |r| {
        list(r, vec![one("a", 0, "running", json!({}))]);
        r.app_update(Some(Step::Downloading(Some(42))));
        r.focus("downloads:update");
    }),
    Scene("downloads/app-update-mouse", "a", |r| {
        list(r, vec![one("a", 0, "running", json!({}))]);
        r.app_update(Some(Step::Idle));
        r.send(Message::Input(InputMode::Mouse));
    }),
    Scene("downloads/app-update-downloading-mouse", "a", |r| {
        list(r, vec![one("a", 0, "running", json!({}))]);
        r.app_update(Some(Step::Downloading(Some(42))));
        r.send(Message::Input(InputMode::Mouse));
    }),
    Scene("downloads/app-update-restart", "as", |r| {
        list(r, vec![one("a", 0, "running", json!({}))]);
        r.app_update(Some(Step::Restart(None)));
        r.focus("downloads:update");
    }),
    Scene("downloads/app-update-failed", "as", |r| {
        list(r, vec![one("a", 0, "running", json!({}))]);
        r.app_update(Some(Step::Failed("update-not-allowed".into())));
        r.focus("downloads:update");
    }),
    Scene("downloads/empty", "ash", |r| list(r, vec![])),
    Scene("downloads/reading", "", |r| {
        r.shelf(20);
        r.app.downloads = Default::default();
        r.send(Message::Open(Section::Downloads));
        r.send(Message::Input(InputMode::Controller));
    }),
    Scene("downloads/failed-read", "a", |r| {
        list(r, vec![]);
        let then = Jobs::Listed("local".into());
        let error = Err(json!({"message": "The host did not answer"}));
        r.send(Message::Downloads(downloads::Msg::Reply(then, error)));
    }),
    Scene("downloads/action-failed", "a", |r| {
        list(r, vec![one("a", 0, "running", json!({}))]);
        r.pad("confirm");
        let error = Err(json!({"message": "The store is closed for a moment"}));
        r.send(Message::Downloads(downloads::Msg::Reply(
            Jobs::Acted,
            error,
        )));
    }),
    Scene("downloads/running", "s", |r| {
        list(r, vec![one("a", 0, "running", json!({}))])
    }),
    Scene("downloads/cancel-focus", "h", |r| {
        list(r, vec![one("a", 0, "running", json!({}))]);
        r.pad("right");
    }),
    Scene("downloads/paused", "a", |r| {
        list(r, vec![one("a", 0, "paused_by_user", json!({}))])
    }),
    Scene("downloads/queue", "a", |r| {
        let queued = |i: usize| one(["a", "b", "c", "d"][i], i, "queued", json!({}));
        list(r, (0..4).map(queued).collect());
        r.pads(&["down", "down"]);
    }),
    Scene("downloads/finished", "z", |r| {
        list(
            r,
            vec![
                one("a", 0, "completed", json!({})),
                one("b", 1, "completed", json!({"kind": "update"})),
                one("c", 2, "completed", json!({"kind": "verify"})),
                one("d", 5, "completed", json!({"kind": "repair"})),
                one("e", 6, "cancelled", json!({})),
                one(
                    "f",
                    7,
                    "failed",
                    json!({"status": "Not enough space on this disk"}),
                ),
            ],
        )
    }),
    Scene("downloads/long-and-missing", "as", |r| {
        let title = |job: Value| {
            let mut job = job;
            job["game_id"] = json!("steam:gone");
            job["title"] = json!(LONG);
            job
        };
        list(
            r,
            vec![
                title(one("a", 0, "running", json!({}))),
                title(one(
                    "b",
                    0,
                    "failed",
                    json!({"status": "The store answered with a long sentence \
                about why this download can't go on, and what to do about it on this device."}),
                )),
            ],
        );
    }),
    Scene("downloads/needs-review", "a", |r| {
        review(r, &reply());
    }),
    Scene("downloads/review-question", "ashz", |r| {
        review(r, &long_reply());
        r.pad("confirm");
    }),
    Scene("downloads/review-installed", "as", |r| {
        installed(r, "Fernport");
    }),
    Scene("downloads/review-installed-long-name", "as", |r| {
        installed(
            r,
            "Nothing new will run. Safe to install. Fernport, the complete collection",
        );
    }),
    Scene("downloads/review-question-setup-open", "as", |r| {
        review(r, &long_reply());
        r.pad("confirm");
        open_row(r, 0);
    }),
    Scene("downloads/review-question-settings-open", "as", |r| {
        review(r, &long_reply());
        r.pad("confirm");
        open_row(r, 4);
    }),
    Scene("downloads/clear-question", "ash", |r| {
        list(r, every());
        r.focus("downloads:clear");
        r.pad("confirm");
        r.send(Message::Downloads(downloads::Msg::Reply(
            Jobs::Acted,
            Ok(json!({})),
        )));
    }),
    Scene("downloads/steam-support-retry", "", |r| {
        list(r, vec![]);
        r.app.downloads.runtime = Some(("local:g00".into(), true));
    }),
];

fn one(id: &str, game: usize, state: &str, over: Value) -> Value {
    let mut job = job(id, &format!("g{game:02}"), state, 0.42);
    for (key, value) in over.as_object().into_iter().flatten() {
        job[key] = value.clone();
    }
    job
}

/// A row for every state, on this host.
fn every() -> Vec<Value> {
    vec![
        one("a", 0, "running", json!({})),
        one(
            "b",
            1,
            "running",
            json!({"step": "Signing in to Epic Games",
            "progress": {"fraction": 0.0}}),
        ),
        one(
            "c",
            2,
            "needs_owner",
            json!({"phase": {"state": "needs_owner",
            "fix": "Sign in to GOG again"}}),
        ),
        one("d", 3, "paused_by_user", json!({})),
        one("e", 5, "queued", json!({"kind": "update"})),
        one("f", 6, "queued", json!({"progress": {}})),
        one(
            "g",
            7,
            "waiting_retry",
            json!({"phase": {"state": "waiting_retry",
            "reason": "The network went away", "at": 1}}),
        ),
        json!({"id": "h", "kind": "extension-install", "title": "Fernport 0.7.0", "updated": 1_766_300_000,
            "order": 104, "phase": {"state": "running"}, "status": "Downloading",
            "progress": {"done": 31_457_280, "total": 83_886_080, "fraction": 0.375},
            "payload": {"extension": {"id": "fernport", "name": "Fernport", "version": "0.7.0"}}}),
        json!({"id": "i", "kind": "tool_install", "title": "GE-Proton 10-9", "updated": 1_766_300_000,
            "order": 105, "phase": {"state": "completed"}, "status": "",
            "progress": {"done": 540_000_000, "total": 540_000_000, "fraction": 1.0},
            "payload": {"release": {"kind": "proton"}}}),
        one(
            "j",
            8,
            "failed",
            json!({"status": "Not enough space on this disk"}),
        ),
        one("k", 10, "completed", json!({})),
        one("l", 11, "cancelled", json!({})),
    ]
}

fn list(r: &mut Room, jobs: Vec<Value>) {
    r.shelf(20);
    r.send(Message::Open(Section::Downloads));
    r.send(Message::Input(InputMode::Controller));
    r.jobs(json!(jobs));
    r.pads(&["down"]);
}

/// A recomp whose new release is not what was confirmed.
fn review(r: &mut Room, changed: &Value) {
    review_of(r, changed, "Fernport");
}

/// An update that starts other programs than the installed version.
fn installed(r: &mut Room, name: &str) {
    let mut changed = long_reply();
    changed["changes"]["against"] = json!("installed");
    review_of(r, &changed, name);
    r.pad("confirm");
}

fn review_of(r: &mut Room, changed: &Value, name: &str) {
    list(
        r,
        vec![
            json!({"id": "j", "kind": "extension-install", "title": name,
        "updated": 1_766_300_000, "order": 1, "phase": {"state": "needs_owner", "fix": "raw"}, "status": "",
        "progress": {}, "last_error_code": "recomp-file-changed", "changes": changed["changes"],
        "payload": {"extension": {"id": "fernport", "name": name, "version": "2"}}}),
        ],
    );
    r.focus("job:local:j:review");
}
