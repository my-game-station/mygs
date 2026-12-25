//! Installed extension versions and the inspection step of Add extension.
use super::dialogs::{CANCEL, FIRST, OK};
use super::*;
use crate::i18n::{tr, tr_with};
use crate::state::dialogs::{Choice, answers, choice};
use crate::state::ext_store::{RELEASE_CHANGED, install_request, refusal};
use crate::ui::button::Look;
use crate::views::window::{List, Part, Press, Sheet, Value as Shown};
pub const INSTALLED: &str = "settings:page:ext:version";
pub const ADD: &str = "settings:page:ext:add";
/// The question about an update that had to be read first.
pub(super) const UPDATE: &str = "settings:page:ext:update";
const CHANNEL: &str = "settings:versions:channel";
const CHOOSE: &str = "settings:versions:choose:";
const TAG: &str = "settings:versions:tag:";
const CONSENT: &str = "settings:versions:consent";
fn entries(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}
/// A channel's release to choose: the one the host names, else the first listed. The host can
/// name one of the default channel there, which the channel's own list does not show.
fn newest<'a>(list: &'a Value, channel: &str) -> Option<&'a Value> {
    let named = entries(&list["channels"]).find(|c| c["id"] == channel);
    let named = named.and_then(|c| c["newest"]["tag"].as_str());
    let own = || {
        entries(&list["releases"])
            .filter(|r| r["channel"] == channel && r["installable"] == true && r["tag"].is_string())
    };
    own()
        .find(|r| r["tag"].as_str() == named)
        .or_else(|| own().next())
}
/// "Test release", for what the host marks as one; any other value has no mark.
pub(super) fn mark(app: &App, release: &Value) -> Option<String> {
    (release["prerelease"] == true).then(|| i18n::t(app.language, "ext.testRelease"))
}
/// A version and what is said about it, as one line.
fn line(app: &App, version: &str, about: &[&str]) -> String {
    let mut words = Vec::new();
    if !version.is_empty() {
        words.push(i18n::isolated(app.language, version.to_owned()));
    }
    let about = about.iter().filter(|w| !w.is_empty());
    words.extend(about.map(|w| (*w).to_owned()));
    words.join(" · ")
}
/// The Version row's words with the mark behind the installed version. A check knows it before
/// the list of extensions is read again.
pub(super) fn marked(app: &App, value: String) -> String {
    let pages = &app.settings_page.pages;
    let shown = || {
        let detail = pages.detail.as_ref()?;
        let mut listed = pages.extensions.iter().flatten();
        let listed = listed.find(|e| e["id"] == detail.id)?;
        let version = listed["version"].as_str()?;
        let rest = value.strip_prefix(version)?;
        let checked = &detail.releases["installed"];
        let known = checked["prerelease"].is_boolean();
        let mark = mark(app, if known { checked } else { listed })?;
        Some(line(app, version, &[&mark]) + rest)
    };
    shown().unwrap_or(value)
}
/// What the host read for the release this window is about. Without its `agreed`, or while
/// another version is selected than the one read, there is nothing to install.
fn read(app: &App) -> Option<&Value> {
    let page = &app.settings_page;
    let selected = page.tag.as_deref();
    let summary = page.inspected.as_ref()?;
    let about = selected.is_none_or(|tag| summary["tag"] == tag);
    (about && !summary["agreed"].is_null()).then_some(summary)
}
/// What an open question names: the release that was read, and only until then the list's
/// entry, which can be older.
fn named<'a>(app: &'a App, list: &'a Value, tag: &str) -> Option<&'a Value> {
    read(app).or_else(|| entries(&list["releases"]).find(|r| r["tag"] == tag))
}
/// Reads a release `of` an address or an installed extension, with a tag or the host's own
/// choice; also a test release, since this app marks it.
pub(super) fn inspect(app: &mut App, mut of: Value) -> Task<Message> {
    of["hostId"] = json!("local");
    of["testReleases"] = json!(true);
    dialogs::request(app, "extensions.inspect", of)
}
/// Selects another version. It is read before it can be agreed to, unless it is the one the
/// window already read; an answer for an earlier pick is dropped.
fn pick(app: &mut App, add: bool, tag: String) -> Option<Task<Message>> {
    let page = &mut app.settings_page;
    let mut of = if add {
        json!({"url": page.inspected.as_ref()?["url"]})
    } else {
        json!({"id": page.pages.detail.as_ref()?.id})
    };
    of["tag"] = json!(tag);
    page.tag = Some(tag);
    page.allow_code = false;
    page.dialog_error = None;
    page.dialog_epoch += 1;
    page.dialog_busy = false;
    if !add {
        dialogs::focus_first(app, CANCEL);
    }
    Some(if read(app).is_some() {
        Task::none()
    } else {
        inspect(app, of)
    })
}
/// The host's answer for a picked version; the list stays the one the window has.
fn picked(app: &mut App, reply: &Value) {
    let page = &mut app.settings_page;
    let mut summary = reply["summary"].clone();
    if summary["agreed"].is_null() || page.tag.as_deref() != summary["tag"].as_str() {
        page.dialog_error = Some(tr("Could not read the add-on.").into());
        return;
    }
    if let Some(first) = &page.inspected {
        summary["url"] = first["url"].clone();
    }
    page.inspected = Some(summary);
    app.settings_page.offered = Some(recomp_changes::now(app));
}
/// The one place that builds what this window sends: what was read, as it came.
fn to_send(app: &App, add: bool) -> Option<(&'static str, Value)> {
    let summary = read(app)?;
    let page = &app.settings_page;
    let Some(tag) = &page.tag else {
        return Some(("extensions.install", install_request(summary)));
    };
    let mut payload = json!({"hostId": "local", "confirmRunsAsUser": true, "tag": tag,
        "agreed": summary["agreed"]});
    if !add {
        payload["id"] = json!(page.pages.detail.as_ref()?.id);
    } else {
        payload["url"] = summary["url"].clone();
        if !page.channel.is_empty() {
            payload["channel"] = json!(page.channel);
        }
    }
    Some(("extensions.install_release", payload))
}
/// The confirmation is about another release than the one confirmed before: it says so and
/// opens on Cancel.
pub(super) fn changed(app: &mut App) {
    let key = crate::state::ext_store::code_key(RELEASE_CHANGED);
    app.settings_page.dialog_error = Some(i18n::t(app.language, &key).into());
    dialogs::focus_first(app, CANCEL);
}
/// Reads a changed release again for a new confirmation; nothing installs by itself.
pub(super) fn check_again(app: &mut App, name: &str, url: &str, asked: &Value) -> Task<Message> {
    dialogs::open(app, ADD, CANCEL);
    let page = &mut app.settings_page;
    // The address to go on with, should the check fail.
    page.pages.secrets.0.insert(FIRST.into(), url.into());
    page.inspected = Some(json!({"name": name, "tag": asked["tag"], "channel": asked["channel"]}));
    changed(app);
    let mut of = json!({"url": url});
    if asked["tag"].is_string() {
        of["tag"] = asked["tag"].clone();
    }
    inspect(app, of)
}
/// The host refused an install because its release changed.
pub(super) fn release_changed(app: &mut App, r: &Result<Value, Value>) -> Option<Task<Message>> {
    if refusal(r)? != RELEASE_CHANGED || app.route.modal != dialogs::MODAL {
        return None;
    }
    let (name, payload) = app.settings_page.installing.take()?;
    Some(check_again(
        app,
        &name,
        payload["url"].as_str()?,
        &Value::Null,
    ))
}
/// A new check that failed leaves the address to try, not the release that is gone. True when
/// there was one. A picked version that could not be read keeps the window and its list.
pub(super) fn not_inspected(app: &mut App) -> bool {
    if app.settings_page.tag.is_some() {
        return false;
    }
    let again = app.settings_page.inspected.take().is_some();
    if again {
        dialogs::focus_first(app, CANCEL);
    }
    again
}
pub fn inspected(app: &mut App, reply: &Value) {
    if app.settings_page.tag.is_some() {
        return picked(app, reply);
    }
    let asked = app.settings_page.inspected.clone().unwrap_or_default();
    let again = not_inspected(app);
    let summary = &reply["summary"];
    let page = &mut app.settings_page;
    if let Some(id) = summary["id"].as_str()
        && let Some(store) = app.accounts.stores.entry(id)
    {
        page.connect_error = Some(tr_with(
            "{name} is built into MyGS",
            &[("name", &store.name)],
        ));
        return;
    }
    if !summary["url"].is_string() || summary["agreed"].is_null() {
        page.dialog_error = Some(tr("Could not read the add-on.").into());
        return;
    }
    let list = if reply["releases"].is_array() {
        reply
    } else {
        reply.get("releases").unwrap_or(&summary["releases"])
    };
    page.inspected = Some(summary.clone());
    page.release_list = list.clone();
    if asked["tag"].is_string() && page.release_list.is_object() {
        // Kept with the opening release, for the way back to it.
        page.release_list["asked"] = asked.clone();
    }
    page.dialog_error = None;
    page.connect_error = None;
    select(app, &asked);
    if again {
        changed(app);
    }
}
/// Selects what the open window was inspected for. `asked` holds the tag and channel a changed
/// install asked for, if it did.
fn select(app: &mut App, asked: &Value) {
    let page = &mut app.settings_page;
    let list = &page.release_list;
    let tag = page.inspected.as_ref().and_then(|s| s["tag"].as_str());
    let default = entries(&list["channels"])
        .find(|c| c["default"] == true)
        .or_else(|| entries(&list["channels"]).next())
        .and_then(|c| c["id"].as_str())
        .unwrap_or_default();
    let any = entries(&list["channels"])
        .filter_map(|c| c["id"].as_str())
        .any(|id| newest(list, id).is_some());
    let mut channel = if any { default } else { "" };
    let mut selected = None;
    // The window is about the release that was inspected, never another one. It is selected in
    // the list when it stands there. With nothing to install in the default channel it installs
    // as shown, and the default channel stays the one followed.
    let listed = entries(&list["releases"])
        .find(|r| tag.is_some_and(|tag| r["tag"] == tag) && r["installable"] == true)
        .and_then(|r| r["channel"].as_str());
    if asked["tag"].is_string() {
        // Only by its tag: the address alone can lead to another release.
        let chosen = asked["channel"].as_str();
        let chosen = chosen.filter(|id| entries(&list["channels"]).any(|c| c["id"] == *id));
        channel = chosen.or(listed).unwrap_or_default();
        selected = tag;
    } else if newest(list, default).is_some()
        && let Some(listed) = listed
    {
        channel = listed;
        selected = tag;
    }
    let (channel, selected) = (channel.to_owned(), selected.map(str::to_owned));
    page.channel = channel;
    page.tag = selected;
    // Someone else's code: it opens on the way back.
    dialogs::focus_first(app, CANCEL);
}
fn selected(app: &App, add: bool) -> Option<&Value> {
    let page = &app.settings_page;
    if add {
        Some(&page.release_list)
    } else {
        Some(&page.pages.detail.as_ref()?.releases)
    }
}
/// The channels to choose from, by key and name; the last one says whether it has a release.
fn channels(app: &App, add: bool) -> Vec<(String, String, bool)> {
    let Some(list) = selected(app, add) else {
        return vec![];
    };
    let entry = |c: &Value| {
        let (id, name) = (c["id"].as_str()?, c["name"].as_str()?);
        let works = newest(list, id).is_some();
        let name = if works {
            name.into()
        } else {
            format!("{name} · {}", tr("No releases yet"))
        };
        Some((format!("{CHOOSE}{id}"), name, works))
    };
    entries(&list["channels"]).filter_map(entry).collect()
}
/// The rows of the window that can be opened, chosen or switched.
fn rows(app: &App, add: bool) -> Vec<Part> {
    let page = &app.settings_page;
    let Some(list) = selected(app, add) else {
        return vec![];
    };
    // A question about one version has none.
    if !add && page.tag.is_some() {
        return vec![];
    }
    let channel = if add {
        page.channel.as_str()
    } else {
        list["channel"].as_str().unwrap_or_default()
    };
    let mut rows = Vec::new();
    if let Some(c) = entries(&list["channels"]).find(|c| c["id"] == channel) {
        let label = if add {
            tr("Channel")
        } else {
            tr("Follow updates from")
        };
        let name = Shown::List(c["name"].as_str().unwrap_or_default().into());
        rows.push(Part::row(CHANNEL, label, name));
    }
    for release in entries(&list["releases"]) {
        if add && release["channel"] != channel {
            continue;
        }
        let (Some(tag), Some(version)) = (release["tag"].as_str(), release["version"].as_str())
        else {
            continue;
        };
        let selected = add && page.tag.as_deref() == Some(tag);
        let shown = read(app).filter(|_| selected).unwrap_or(release);
        let version = shown["version"].as_str().unwrap_or(version);
        let installed = !add && list["installed"]["version"] == version;
        let state = if installed {
            tr("Installed")
        } else if selected {
            tr("Selected")
        } else {
            release["channel"].as_str().unwrap_or_default()
        };
        let test = mark(app, shown).unwrap_or_default();
        rows.push(Part::Button {
            key: format!("{TAG}{tag}"),
            label: line(app, version, &[state, &test]),
            icon: None,
            look: Look::Secondary,
            press: if !installed && release["installable"] == true {
                Press::Takes
            } else {
                Press::Never
            },
        });
    }
    // While a release is read there is nothing to consent to.
    if add && read(app).is_some() {
        let words = i18n::t(app.language, "ext.runsAsYou");
        rows.push(Part::row(CONSENT, words, Shown::Switch(page.allow_code)));
    }
    rows
}
/// The version with this row can be chosen.
fn offered(app: &App, add: bool, row: &str) -> bool {
    rows(app, add)
        .iter()
        .any(|part| matches!(part, Part::Button { key, press: Press::Takes, .. } if key == row))
}
/// What the window shows, once the address of Add extension was read.
pub(super) fn sheet(app: &App, source: &str) -> Option<Sheet> {
    if !matches!(source, INSTALLED | ADD | UPDATE) {
        return None;
    }
    let add = source == ADD;
    let page = &app.settings_page;
    if add && page.inspected.is_none() {
        return None;
    }
    let list = selected(app, add)?;
    let rows = rows(app, add);
    let asks = add || page.tag.is_some();
    let mut lines = vec![];
    let title = if add {
        let summary = page.inspected.as_ref()?;
        // A chosen version is named by its row, when the list has one for it.
        let row = page.tag.as_ref().map(|tag| format!("{TAG}{tag}"));
        let named =
            |part: &Part| matches!(part, Part::Button { key, .. } if Some(key) == row.as_ref());
        if read(app).is_some() && !rows.iter().any(named) {
            let version = summary["version"].as_str().unwrap_or_default();
            lines.push(line(
                app,
                version,
                &[&mark(app, summary).unwrap_or_default()],
            ));
        }
        let name = summary["name"].as_str().unwrap_or_default();
        tr_with("Install {name}?", &[("name", &name)])
    } else {
        let d = page.pages.detail.as_ref()?;
        let mut listed = page.pages.extensions.iter().flatten();
        let name = listed.find(|e| e["id"] == d.id);
        let name = name.and_then(|e| e["name"].as_str()).unwrap_or_default();
        if let Some(tag) = &page.tag {
            let shown = named(app, list, tag);
            lines.extend(shown.and_then(|r| mark(app, r)));
            // Only the list knows the order; a release that left it has no place there.
            let at = |key: &str, value: &Value| {
                entries(&list["releases"]).position(|r| r[key] == *value)
            };
            let installed = at("version", &list["installed"]["version"]);
            let place = at("tag", &json!(tag)).zip(installed);
            if place.is_some_and(|(n, i)| n > i) {
                lines.push(tr("Older than the installed version").into());
            }
            match shown.and_then(|r| r["version"].as_str()) {
                Some(version) => {
                    let version = i18n::isolated(app.language, version.to_owned());
                    tr_with(
                        "Install {name} {version}?",
                        &[("name", &name), ("version", &version)],
                    )
                }
                None => tr_with("Install {name}?", &[("name", &name)]),
            }
        } else {
            tr_with("{name} versions", &[("name", &name)])
        }
    };
    if page.dialog_busy && read(app).is_none() {
        lines.push(i18n::t(app.language, "extstore.checking"));
    }
    // What a recomp starts is part of what the owner confirms.
    if let Some(programs) = read(app).and_then(|s| s["method"]["programs"].as_array()) {
        let programs: Vec<_> = programs.iter().filter_map(Value::as_str).collect();
        let programs = programs.join(", ");
        lines.push(i18n::t_with(
            app.language,
            "ext.runs",
            &[("programs", &programs)],
        ));
    }
    lines.retain(|line| !line.is_empty());
    if source == INSTALLED && asks && read(app).is_some_and(|s| !s["method"]["programs"].is_array())
    {
        // Where it said that it is checking: the answers below stay in their place.
        lines.push("\u{a0}".into());
    }
    let back = if asks { tr("Cancel") } else { tr("Close") };
    let mut answers = answers(choice(CANCEL, back), None, None);
    // It comes once the version was read and agreed to, and stays grey until it is chosen.
    if asks {
        answers.push(Choice {
            comes: read(app).is_none() || page.dialog_busy || add && !page.allow_code,
            ..choice(OK, tr("Install"))
        });
    }
    Some(Sheet {
        title,
        body: lines.into_iter().map(Part::Status).chain(rows).collect(),
        error: page.dialog_error.as_deref().map(str::to_owned),
        answers,
        close: Some(dialogs::DISMISS),
        list: page.choose_channel.then(|| List {
            of: CHANNEL,
            name: tr("Channel").into(),
            chosen: format!(
                "{CHOOSE}{}",
                if add {
                    page.channel.as_str()
                } else {
                    list["channel"].as_str().unwrap_or_default()
                }
            ),
            options: channels(app, add),
        }),
        ..Default::default()
    })
}
pub fn back(app: &mut App) -> bool {
    if app.route.modal != dialogs::MODAL {
        return false;
    }
    if app.settings_page.choose_channel {
        app.settings_page.choose_channel = false;
        app.focus.focus(CHANNEL);
        return true;
    }
    let reading = read(app).is_none();
    // The opening release has no row to pick it again: Cancel leads back to it first.
    let page = &mut app.settings_page;
    let opening = &page.release_list["summary"];
    let selectable = entries(&page.release_list["releases"]).any(|r| {
        r["tag"] == opening["tag"] && r["installable"] == true && r["channel"].is_string()
    });
    if app.route.focus_before.as_deref() == Some(ADD)
        && page.tag.as_deref().is_some_and(|tag| opening["tag"] != tag)
        && !opening["agreed"].is_null()
        && !selectable
        && (reading || !page.dialog_busy)
    {
        page.inspected = Some(opening.clone());
        page.allow_code = false;
        page.dialog_error = None;
        page.dialog_epoch += 1;
        page.dialog_busy = false;
        let asked = page.release_list["asked"].clone();
        select(app, &asked);
        return true;
    }
    if app.route.focus_before.as_deref() == Some(INSTALLED)
        && let Some(tag) = app.settings_page.tag.take()
    {
        let page = &mut app.settings_page;
        page.inspected = None;
        page.dialog_error = None;
        if reading {
            // Its answer comes too late for the next pick.
            page.dialog_epoch += 1;
            page.dialog_busy = false;
        }
        dialogs::focus_first(app, &format!("{TAG}{tag}"));
        return true;
    }
    false
}
pub fn activate(app: &mut App, source: &str, key: &str) -> Option<Task<Message>> {
    if !matches!(source, INSTALLED | ADD | UPDATE) {
        return None;
    }
    if key == CANCEL {
        return back(app).then(Task::none);
    }
    let add = source == ADD;
    // While a version is read another one can be picked; nothing else answers.
    let choosing = key == CHANNEL || key.starts_with(CHOOSE) || key.starts_with(TAG);
    if app.settings_page.dialog_busy && !(add && choosing && read(app).is_none()) {
        return Some(Task::none());
    }
    if add && app.settings_page.inspected.is_none() {
        return None;
    }
    if key == CHANNEL {
        app.settings_page.choose_channel = true;
        if let Some(list) = sheet(app, source).and_then(|sheet| sheet.list) {
            let free = list.options.into_iter().filter(|o| o.2).map(|o| o.0);
            let free: Vec<_> = free.collect();
            // On the one it has: a second press changes nothing.
            let on = free.iter().find(|key| **key == list.chosen);
            if let Some(key) = on.or(free.first()) {
                app.focus.focus(key.clone());
            }
        }
    } else if key == CONSENT && add {
        app.settings_page.allow_code = !app.settings_page.allow_code;
    } else if let Some(id) = key.strip_prefix(CHOOSE) {
        let tag = newest(selected(app, add)?, id)?
            .get("tag")?
            .as_str()?
            .to_owned();
        app.settings_page.choose_channel = false;
        app.focus.focus(CHANNEL);
        if add {
            app.settings_page.channel = id.into();
            return pick(app, add, tag);
        } else {
            return Some(run(app
                .settings_page
                .pages
                .press("Extensions", &format!("channel:{id}"))));
        }
    } else if let Some(tag) = key.strip_prefix(TAG) {
        if !offered(app, add, key) {
            return Some(Task::none());
        }
        return pick(app, add, tag.into());
    } else if key == OK {
        if add && !app.settings_page.allow_code {
            return Some(Task::none());
        }
        let Some((op, payload)) = to_send(app, add) else {
            return Some(Task::none());
        };
        if op == "extensions.install" {
            if app.store.open {
                return Some(crate::views::store::install(app, payload));
            }
            let name = read(app)?["name"].as_str().unwrap_or_default().to_owned();
            return Some(recomp_changes::install(app, name, payload));
        }
        return Some(dialogs::request(app, op, payload));
    }
    Some(Task::none())
}
/// An update that had to be read is asked about once it was, unless the owner went on.
pub(super) fn sync(app: &mut App) {
    let source = app.route.focus_before.as_deref();
    if app.route.modal == dialogs::MODAL
        && matches!(source, Some(INSTALLED | UPDATE))
        && app.settings_page.pages.detail.is_none()
    {
        // The extension went while its window was open.
        dialogs::close(app);
    }
    let detail = app.settings_page.pages.detail.as_ref();
    let offers = detail.is_some_and(|d| d.update().is_some() && installing(app, &d.id).is_none());
    let since = app.settings_page.update_since;
    app.settings_page.update_since =
        (offers && on_page(app)).then(|| since.unwrap_or_else(|| recomp_changes::now(app)));
    let page = &mut app.settings_page;
    if page.pages.editor.is_none()
        && let Some(detail) = page.pages.detail.as_mut().filter(|d| d.stale)
    {
        detail.stale = false;
        page.pending_order.extend(detail.read());
    }
    let detail = page.pages.detail.as_mut();
    let Some(summary) = detail.and_then(|d| d.asks.take()) else {
        return;
    };
    let here = on_page(app) && app.settings_page.category == Some("Extensions");
    if !here || !app.route.modal.is_empty() {
        return;
    }
    dialogs::open(app, UPDATE, CANCEL);
    app.settings_page.tag = summary["tag"].as_str().map(str::to_owned);
    app.settings_page.inspected = Some(summary);
    app.settings_page.offered = Some(recomp_changes::now(app));
}
pub(super) fn installing(app: &App, id: &str) -> Option<String> {
    app.downloads
        .jobs()
        .into_iter()
        .filter(|j| !j.finished() && j.payload["extension"]["id"] == id)
        .find_map(|job| crate::state::downloads::extension_job(&job).map(|(_, version)| version))
}
pub(super) fn on_releases(app: &mut App) {
    if app.settings_page.category != Some("Extensions")
        || !app.route.modal.is_empty()
        || !on_page(app)
    {
        return;
    }
    let Some(d) = app.settings_page.pages.detail.as_ref() else {
        return;
    };
    let update = d.update().is_some() && installing(app, &d.id).is_none();
    match app.focus.focused.as_deref() {
        Some(INSTALLED) if update => app.focus.focus(UPDATE),
        Some("settings:page:ext:skip" | "settings:page:ext:update") if !update => {
            app.focus.focus(INSTALLED)
        }
        _ => {}
    }
}
#[cfg(test)]
#[path = "versions_tests.rs"]
mod tests;
#[test]
fn inspect_requires_explicit_consent_and_tracks_the_newest_release_per_channel() {
    let mut app = App::default();
    let list = json!({"summary":{"url":"https://example.invalid/repo","commit":"rev","tag":"s","name":"Fixture","agreed":{"for":"s"}},"channels":[{"id":"stable","name":"Stable","default":true},{"id":"testing","name":"Testing"},{"id":"empty","name":"Empty"}],"releases":[{"tag":"b","version":"2","channel":"testing","installable":true},{"tag":"s","version":"1","channel":"stable","installable":true}]});
    inspected(&mut app, &list);
    assert_eq!(app.settings_page.tag.as_deref(), Some("s"));
    let _ = activate(&mut app, ADD, OK);
    assert!(!app.settings_page.dialog_busy);
    let _ = activate(&mut app, ADD, CHANNEL);
    assert!(
        channels(&app, true)
            .iter()
            .any(|o| o.0.ends_with("empty") && !o.2)
    );
    let _ = activate(&mut app, ADD, "settings:versions:choose:testing");
    assert_eq!(app.settings_page.tag.as_deref(), Some("b"));
    let answer = json!({"summary":{"tag":"b","agreed":{"for":"b"}}});
    app.settings_page.dialog_busy = false;
    inspected(&mut app, &answer);
    // The list opens on the channel it has, not on the first one.
    let _ = activate(&mut app, ADD, CHANNEL);
    let on = app.focus.focused.as_deref();
    assert_eq!(on, Some("settings:versions:choose:testing"));
    app.settings_page.choose_channel = false;
    let _ = activate(&mut app, ADD, CONSENT);
    let _ = activate(&mut app, ADD, OK);
    assert!(app.settings_page.dialog_busy);
}
