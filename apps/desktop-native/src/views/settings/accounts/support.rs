//! Support downloads belong to the current sign-in. The host keeps the job
//! if Back dismisses this prompt, but its completion cannot restart sign-in.
use super::*;
use crate::i18n::{later, tr, tr_with};
use crate::state::launch::Failure;
use serde_json::json;
pub(super) const DOWNLOAD: &str = "accounts:download";
#[derive(Default)]
pub(super) struct Support {
    pub revision: u64,
    store: String,
    downloading: bool,
    pending: bool,
    job: Option<String>,
    progress: Option<f64>,
}
impl Support {
    fn payload(&self) -> Value {
        let mut payload =
            json!({"store":self.store,"hostId":"local","kind":"add_store","reason":"sign-in"});
        if let Some(job) = &self.job {
            payload["job"] = json!(job);
        }
        payload
    }
}
pub(super) fn available() -> Task<Message> {
    Task::perform(bridge::call("stores.available", json!({})), |r| {
        Message::Accounts(Msg::Available(r))
    })
}
pub(super) fn views(app: &App) -> Vec<stores::AccountView> {
    let a = &app.accounts;
    let mut views = a.stores.account_views();
    for view in &mut views {
        let Some(info) = a.available.iter().find(|v| v["id"] == view.store) else {
            continue;
        };
        let content = info["content"].as_str().unwrap_or_default();
        if matches!(content, "missing" | "failed")
            && a.stores
                .accounts
                .get(&view.store)
                .is_some_and(|v| v["state"] == "unavailable")
        {
            view.connect_disabled = a.stores.loading
                || a.stores.busy.contains(&view.store)
                || a.signing_in.as_ref() == Some(&view.store);
        }
        if a.stores.error(&view.store).is_empty() {
            view.problem = match content {
                "downloading" => info["progress"]
                    .as_f64()
                    .filter(|p| *p > 0. && *p < 1.)
                    .map_or_else(
                        || tr("Downloading").into(),
                        |p| tr_with("Downloading {n}%", &[("n", &((100. * p).round()))]),
                    ),
                "missing" => String::new(),
                "failed" => tr("Download failed").into(),
                _ => continue,
            };
            view.problem_detail.clear();
        }
    }
    views
}
pub(super) fn required(app: &mut App, then: &Then, r: &Result<Value, Value>) -> bool {
    let (Then::Step(store, revision), Err(error)) = (then, r) else {
        return false;
    };
    if app.accounts.stores.revision() != *revision
        || app.route.modal != SIGN_IN
        || Failure::from_error(error).code.as_deref() != Some("store-support-required")
    {
        return false;
    }
    let Some(sign) = app
        .accounts
        .stores
        .sign_in
        .as_mut()
        .filter(|s| s.store == *store)
    else {
        return false;
    };
    sign.busy = false;
    sign.error.clear();
    app.accounts.support = Some(Support {
        revision: *revision,
        store: store.clone(),
        ..Default::default()
    });
    app.focus.focus(DOWNLOAD);
    true
}
pub(super) fn step(app: &mut App, start: bool) -> Task<Message> {
    let Some(s) = app.accounts.support.as_mut() else {
        return Task::none();
    };
    if s.pending || s.downloading == start {
        return Task::none();
    }
    s.downloading = true;
    s.pending = true;
    let revision = s.revision;
    app.focus.focus(sign_in::CANCEL);
    Task::perform(bridge::call("setup.step", s.payload()), move |r| {
        Message::Accounts(Msg::Support(revision, r))
    })
}
pub(super) fn reply(app: &mut App, revision: u64, result: Result<Value, Value>) -> Task<Message> {
    let Some(s) = app
        .accounts
        .support
        .as_mut()
        .filter(|s| s.revision == revision)
    else {
        return Task::none();
    };
    s.pending = false;
    match result {
        Ok(v) if v["done"] == true => {
            let store = s.store.clone();
            app.accounts.support = None;
            Task::batch([begin(app, &store), available()])
        }
        Ok(v) => {
            if let Some(job) = v["job"].as_str() {
                s.job = Some(job.into());
            }
            s.progress = v["progress"].as_f64();
            available()
        }
        Err(error) => {
            let f = Failure::from_error(&error);
            app.accounts.support = None;
            if let Some(sign) = app.accounts.stores.sign_in.as_mut()
                && f.code.as_deref() != Some("store-support-failed")
            {
                sign.error = f.message;
            }
            mygs_library::log::line("native", "store support download failed");
            Task::batch([sign_in::settle(app), available()])
        }
    }
}
pub(super) fn polling(app: &App) -> bool {
    app.accounts.support.as_ref().is_some_and(|s| s.downloading)
        || (app.accounts.open
            && app
                .accounts
                .available
                .iter()
                .any(|s| s["content"] == "downloading"))
}
pub(super) fn sheet(app: &App) -> Option<Sheet> {
    let s = app.accounts.support.as_ref()?;
    let entry = app.accounts.stores.entry(&s.store)?;
    let named = |words| tr_with(words, &[("name", &entry.name)]);
    let mut body = vec![Part::Picture(Picture::Logo(
        entry.logo().into(),
        entry.name.clone(),
    ))];
    let cancel = choice(sign_in::CANCEL, tr("Cancel"));
    let mut download = choice(DOWNLOAD, tr("Download"));
    let answers = if s.downloading {
        let words = named(later("Downloading {name} support"));
        body.push(Part::Progress(s.progress, words));
        download.locked = true;
        let mut answers = answers(cancel, None, None);
        answers.push(download);
        answers
    } else {
        answers(cancel, None, Some(download))
    };
    Some(Sheet {
        title: named(later("Download {name} support?")),
        body,
        answers,
        hold: if s.downloading {
            Hold::Loses
        } else {
            Hold::Free
        },
        ..Default::default()
    })
}

#[test]
fn missing_support_requires_consent_and_resumes_only_the_current_attempt() {
    let mut app = tests::app();
    let store = "test";
    let _ = update(
        &mut app,
        Msg::Available(Ok(
            json!({"stores":[{"id":store,"content":"downloading","progress":0.25}]}),
        )),
    );
    assert_eq!(views(&app)[0].problem, "Downloading 25%");
    let _ = begin(&mut app, store);
    let rev = app.accounts.stores.revision();
    let _ = update(
        &mut app,
        Msg::Reply(
            Then::Step(store.into(), rev),
            Err(json!({"code":"store-support-required"})),
        ),
    );
    assert_eq!(app.focus.focused.as_deref(), Some(DOWNLOAD));
    assert!(!app.accounts.support.as_ref().unwrap().downloading);
    let _ = confirm(&mut app, DOWNLOAD);
    let _ = reply(
        &mut app,
        rev,
        Ok(json!({"done":false,"job":"fixture","progress":0.5})),
    );
    assert_eq!(
        app.accounts.support.as_ref().unwrap().payload(),
        json!({"store":store,"hostId":"local","kind":"add_store","reason":"sign-in","job":"fixture"})
    );
    let _ = reply(&mut app, rev, Ok(json!({"done":true})));
    assert!(app.accounts.support.is_none());
    assert!(app.accounts.stores.revision() > rev);
    let current = app.accounts.stores.revision();
    let _ = reply(&mut app, rev, Ok(json!({"done":true})));
    assert_eq!(app.accounts.stores.revision(), current);
}
