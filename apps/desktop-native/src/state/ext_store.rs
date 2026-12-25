//! The extension Store (`extensions.store.*`, bridge/API.md "Extension store and sources"):
//! the host's merged listing, the details of one item and its install hand-over. The host
//! decides what lists, which source's details show and whether an entry installs; this
//! keeps its replies and the requests they lead to.
use super::markdown;
use super::recomp_changes::Changes;
use super::store_catalog::{Catalog, Choice};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// The types this app has a word for, as `item.type` names them.
pub const KINDS: [&str; 4] = ["emulator", "launcher", "store", "recomp"];

/// Images asked for at once, as the Library's covers.
const IMAGES_AT_ONCE: usize = 4;

/// How often the listing is read again while the host is `refreshing`.
pub const POLL: Duration = Duration::from_secs(3);

/// The release is no longer the one that was shown: it is read again, and only the owner
/// installs it.
pub const RELEASE_CHANGED: &str = "release-changed";

/// The stable codes the Store and Sources word (catalogue `extstore.error.<code>`).
const CODES: [&str; 33] = [
    "extension-id-taken",
    "extension-manifest-missing",
    "host-busy",
    "install-host-unsupported",
    "key-changed",
    "recomp-file-changed",
    "recomp-file-missing",
    "recomp-folder-taken",
    "recomp-rollback-unsupported",
    "recomp-files-kept",
    "release-archive-unsafe",
    RELEASE_CHANGED,
    "release-checksum-mismatch",
    "release-checksum-missing",
    "release-missing",
    "release-package-missing",
    "source-built-in",
    "source-exists",
    "source-format-unsupported",
    "source-has-installed",
    "source-index-invalid",
    "source-not-built-in",
    "source-rollback",
    "source-signature-invalid",
    "source-state-invalid",
    "source-unknown",
    "source-unreachable",
    "source-url-invalid",
    "source-url-mismatch",
    "store-id-mismatch",
    "store-id-reserved",
    "store-source-unavailable",
    "update-required",
];

pub fn known(code: &str) -> bool {
    CODES.contains(&code)
}

/// The catalogue key for a reply's code; a code this app does not know reads as a failure.
pub fn code_key(code: &str) -> String {
    let code = if known(code) { code } else { "other" };
    format!("extstore.error.{code}")
}

/// A refusal's code: `{ok:false, code}`, a typed `error.code`, or a bridge error's code.
pub fn refusal(result: &Result<Value, Value>) -> Option<String> {
    let v = match result {
        Ok(v) if v["ok"] == false => v,
        Ok(_) => return None,
        Err(e) => e,
    };
    let code = v["code"].as_str().or_else(|| v["error"]["code"].as_str());
    Some(code.unwrap_or("other").to_owned())
}

/// The install of the inspected release. `agreed` is the host's own word for exactly what it
/// read: it goes back as it came, and nothing here looks into it.
pub fn install_request(summary: &Value) -> Value {
    json!({
        "hostId": "local",
        "confirmRunsAsUser": true,
        "url": summary["url"],
        "agreed": summary["agreed"],
    })
}

/// One picture: its repository, which one (`icon`, `logo`, `cover`, `hero`), and the source
/// whose entry names it.
pub type Image = (String, &'static str, String);

pub fn image(item: &Value, which: &'static str) -> Image {
    (text(&item["repository"]), which, text(&item["source"]))
}

/// Whether the host has this picture. An older host says nothing: it may have an icon and a
/// logo, and knows no other.
pub fn has(item: &Value, which: &str) -> bool {
    item[which]
        .as_bool()
        .unwrap_or(matches!(which, "icon" | "logo"))
}

#[derive(Clone, Debug, PartialEq)]
pub enum Then {
    Listed,
    Chose(String),
    Inspected(String),
    Installed(String),
    /// What a repository says about itself.
    About(String),
    /// What is told of a game, by its key in the catalogue.
    Story(String),
}

/// What a repository wrote, read once when it comes.
#[derive(Clone, Debug, Default)]
pub struct Written {
    /// Of each release, in the order they are told.
    pub notes: Vec<Vec<markdown::Line>>,
    pub readme: Vec<markdown::Line>,
}

impl Written {
    fn read(about: &Value) -> Self {
        let lines = |text: &Value| markdown::lines(text.as_str().unwrap_or_default());
        let releases = about["releases"].as_array().into_iter().flatten();
        Self {
            notes: releases.map(|release| lines(&release["notes"])).collect(),
            readme: lines(&about["readme"]),
        }
    }
}

/// A recomp's page has two more behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reading {
    Versions,
    Readme,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub op: &'static str,
    pub payload: Value,
    pub then: Then,
}

/// What a reply leads to.
#[derive(Clone, Debug, PartialEq)]
pub enum Next {
    Nothing,
    Send(Request),
    /// The inspect reply: the install confirmation takes it from here.
    Install(Value),
    /// The release differs from what was confirmed: the request that was refused, and how.
    Ask(Value, Changes),
}

/// What runs on an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Busy {
    Choosing,
    Checking,
    Installing,
}

#[derive(Clone, Debug, Default)]
pub struct Store {
    pub items: Option<Vec<Value>>,
    /// The listing's refusal code.
    pub failed: Option<String>,
    /// The host is still checking its sources; the listing is read again until it is done.
    pub refreshing: bool,
    listing: bool,
    /// What is searched and chosen. `show` changes it.
    choice: Choice,
    /// The listing as that leaves it.
    pub catalog: Catalog,
    /// The game whose page shows, by its key in the catalogue.
    pub game: Option<String>,
    /// The repository whose page shows, and what of it is read.
    pub open: Option<String>,
    pub reading: Option<Reading>,
    /// `extensions.store.about` by repository, and `identity.about` by game. A request that runs
    /// or failed has null.
    pub about: HashMap<String, Value>,
    pub story: HashMap<String, Value>,
    pub written: HashMap<String, Written>,
    /// The last refusal on an item, by repository and code.
    pub line: Option<(String, String)>,
    /// It is about a change of source, which Install does not repeat.
    pub source_refused: bool,
    /// `store` from the inspect reply, passed to `extensions.install` as it came.
    pub entry: Option<Value>,
    pub busy: HashMap<String, Busy>,
    /// The install requests that run, by repository.
    installs: HashMap<String, Value>,
    asked: HashSet<Image>,
    loading: usize,
    /// Extensions whose icons a page beside the Store shows, by id.
    pub named: Vec<String>,
}

impl Store {
    /// Reads the listing, one read at a time.
    pub fn list(&mut self) -> Option<Request> {
        if std::mem::replace(&mut self.listing, true) {
            return None;
        }
        Some(Request {
            op: "extensions.store.list",
            payload: json!({}),
            then: Then::Listed,
        })
    }

    /// Entering the Store: a fresh search, and pictures that failed may load again.
    pub fn enter(&mut self, loaded: impl Fn(&Image) -> bool) -> Option<Request> {
        self.show(|choice| *choice = Choice::default());
        self.game = None;
        self.open = None;
        self.reading = None;
        self.about.retain(|_, told| !told.is_null());
        self.story.retain(|_, told| !told.is_null());
        self.line = None;
        self.failed = None;
        self.asked.retain(loaded);
        self.list()
    }

    /// Nothing to show yet: the first read, or a first run whose sources are still read.
    pub fn waiting(&self) -> bool {
        self.failed.is_none()
            && self
                .items
                .as_ref()
                .is_none_or(|i| i.is_empty() && self.refreshing)
    }

    pub fn choice(&self) -> &Choice {
        &self.choice
    }

    /// Changes what is searched and chosen, and with it the catalogue.
    // shortcut: `extensions.store.list` takes no query or filter, so the screen narrows what
    // the host sent; move both to the host if it gains them.
    pub fn show(&mut self, change: impl FnOnce(&mut Choice)) {
        change(&mut self.choice);
        let items = self.items.as_deref().unwrap_or_default();
        self.catalog.arrange(items, &self.choice);
    }

    /// The entry at this place of the listing.
    pub fn at(&self, place: usize) -> &Value {
        self.items
            .as_ref()
            .and_then(|items| items.get(place))
            .unwrap_or(&Value::Null)
    }

    /// The entries for the game whose page shows.
    pub fn game_entries(&self) -> &[usize] {
        self.game.as_ref().map_or(&[], |key| self.catalog.of(key))
    }

    /// What the open page still needs: what the repository says about itself, or what is told
    /// of the game. Asked once.
    pub fn tell(&mut self) -> Option<Request> {
        if let Some(repository) = self.open.clone() {
            if self.about.contains_key(&repository) {
                return None;
            }
            self.about.insert(repository.clone(), Value::Null);
            return Some(Request {
                op: "extensions.store.about",
                payload: json!({"repository": repository}),
                then: Then::About(repository),
            });
        }
        let game = self.game.clone()?;
        if self.story.contains_key(&game) {
            return None;
        }
        let item = self.at(*self.catalog.of(&game).first()?);
        let mut payload = json!({"name": item["game"]});
        if item["year"].is_u64() {
            payload["year"] = item["year"].clone();
        }
        self.story.insert(game.clone(), Value::Null);
        Some(Request {
            op: "identity.about",
            payload,
            then: Then::Story(game),
        })
    }

    pub fn item(&self, repository: &str) -> Option<&Value> {
        self.items
            .iter()
            .flatten()
            .find(|i| i["repository"] == repository)
    }

    pub fn details(&self) -> Option<&Value> {
        self.item(self.open.as_deref()?)
    }

    /// The next pictures to ask for: the named icons, then what the page `wants`, in its order.
    pub fn images(&mut self, wants: Vec<Image>) -> Vec<Image> {
        let named = self.items.iter().flatten();
        let named = named.filter(|i| self.named.iter().any(|id| i["id"] == *id));
        let named: Vec<Image> = named.map(|i| image(i, "icon")).collect();
        let mut next = Vec::new();
        for key in named.into_iter().chain(wants) {
            if self.loading == IMAGES_AT_ONCE {
                break;
            }
            if self.asked.insert(key.clone()) {
                self.loading += 1;
                next.push(key);
            }
        }
        next
    }

    /// Pictures that were let go may be asked for again.
    pub fn forget(&mut self, gone: impl Fn(&Image) -> bool) {
        self.asked.retain(|key| !gone(key));
    }

    /// A picture came or failed; either way the next may go.
    pub fn image_done(&mut self) {
        self.loading = self.loading.saturating_sub(1);
    }

    /// The details' source choice; only a source the item lists is sent.
    pub fn choose(&mut self, source: &str) -> Option<Request> {
        let item = self.details()?;
        let repository = text(&item["repository"]);
        let listed = item["sources"]
            .as_array()
            .is_some_and(|s| s.iter().any(|s| s["id"] == source));
        if !listed || item["source"] == source {
            return None;
        }
        self.start(
            repository.clone(),
            Busy::Choosing,
            Request {
                op: "extensions.store.choose",
                payload: json!({"repository": repository, "source": source}),
                then: Then::Chose(repository),
            },
        )
    }

    /// Install on the open item: inspect first, never install here.
    pub fn inspect(&mut self) -> Option<Request> {
        let item = self.item(self.open.as_ref()?);
        let item = item.filter(|i| i["installed"] != true)?;
        let repository = text(&item["repository"]);
        self.start(
            repository.clone(),
            Busy::Checking,
            Request {
                op: "extensions.store.inspect",
                payload: json!({"repository": repository, "testReleases": true}),
                then: Then::Inspected(repository),
            },
        )
    }

    /// The confirmed install of the inspected entry.
    pub fn install(&mut self, mut payload: Value) -> Option<Request> {
        payload["store"] = self.entry.take()?;
        self.send_install(payload)
    }

    /// An install of a Store entry, also one asked again with the owner's yes.
    pub fn send_install(&mut self, payload: Value) -> Option<Request> {
        let repository = text(&payload["store"]["repository"]);
        let request = Request {
            op: "extensions.install",
            payload: payload.clone(),
            then: Then::Installed(repository.clone()),
        };
        let request = self.start(repository.clone(), Busy::Installing, request)?;
        self.installs.insert(repository, payload);
        Some(request)
    }

    /// Test support: the install that runs for a repository, as it was sent.
    #[cfg(test)]
    pub fn sent_install(&self, repository: &str) -> Option<&Value> {
        self.installs.get(repository)
    }

    fn start(&mut self, repository: String, busy: Busy, request: Request) -> Option<Request> {
        if self.busy.contains_key(&repository) {
            return None;
        }
        self.line = None;
        self.busy.insert(repository, busy);
        Some(request)
    }

    pub fn reply(&mut self, then: Then, result: Result<Value, Value>) -> Next {
        let refused = refusal(&result);
        // Extras of a page: it stands without them, so a refusal says nothing.
        let told = result.as_ref().ok().filter(|_| refused.is_none());
        match &then {
            Then::About(key) => {
                if let Some(told) = told {
                    self.written.insert(key.clone(), Written::read(told));
                    self.about.insert(key.clone(), told.clone());
                }
                return Next::Nothing;
            }
            Then::Story(key) => {
                self.story
                    .extend(told.map(|told| (key.clone(), told.clone())));
                return Next::Nothing;
            }
            _ => {}
        }
        let (Then::Chose(repository) | Then::Inspected(repository) | Then::Installed(repository)) =
            &then
        else {
            self.listing = false;
            let reply = result.unwrap_or_default();
            self.refreshing = refused.is_none() && reply["refreshing"] == true;
            self.failed = refused;
            if self.failed.is_none() {
                let items = reply["items"].as_array().cloned().unwrap_or_default();
                self.catalog.read(&items, &self.choice);
                self.items = Some(items);
                if self.game_entries().is_empty() {
                    self.game = None;
                }
                if self.details().is_none() {
                    self.open = None;
                }
            }
            return Next::Nothing;
        };
        self.busy.remove(repository);
        self.source_refused = refused.is_some() && matches!(then, Then::Chose(_));
        let install = match then {
            Then::Installed(_) => self.installs.remove(repository),
            _ => None,
        };
        if let Some(code) = refused {
            // The confirmation comes again with what is there now; this line says why.
            if code == RELEASE_CHANGED
                && install.is_some()
                && self.open.as_ref() == Some(repository)
                && let Some(request) = self.inspect()
            {
                self.line = Some((repository.clone(), code));
                return Next::Send(request);
            }
            // Asked only over the details it was started from.
            if let (Some(payload), Ok(reply)) = (install, &result)
                && self.open.as_ref() == Some(repository)
                && let Some(changes) = Changes::read(&reply["changes"])
            {
                return Next::Ask(payload, changes);
            }
            self.line = Some((repository.clone(), code));
            return Next::Nothing;
        }
        if matches!(then, Then::Inspected(_)) {
            // Back left these details while the host was reading the repository.
            if self.open.as_ref() != Some(repository) {
                return Next::Nothing;
            }
            let reply = result.unwrap_or_default();
            self.entry = Some(reply["store"].clone());
            return Next::Install(reply);
        }
        self.list().map_or(Next::Nothing, Next::Send)
    }
}

pub fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(repository: &str, name: &str, kind: &str) -> Value {
        json!({"repository":repository,"id":name,"name":name,"publisher":"Pub","type":kind,
               "game":null,"origin":null,"source":"s1","source_name":"One",
               "sources":[{"id":"s1","name":"One"},{"id":"s2","name":"Two"}],"installed":false})
    }

    fn listed(items: Vec<Value>) -> Store {
        let mut s = Store::default();
        s.list().unwrap();
        s.reply(Then::Listed, Ok(json!({"ok":true,"items":items})));
        s
    }

    #[test]
    fn a_first_run_waits_while_refreshing_and_stops_when_it_is_done() {
        let mut s = Store::default();
        assert!(s.waiting());
        assert!(s.list().is_some());
        assert!(s.list().is_none(), "one read at a time");
        s.reply(
            Then::Listed,
            Ok(json!({"ok":true,"items":[],"refreshing":true})),
        );
        assert!(s.waiting() && s.refreshing);
        s.list().unwrap();
        s.reply(Then::Listed, Ok(json!({"ok":true,"items":[]})));
        assert!(
            !s.waiting() && !s.refreshing,
            "an older host sends no field"
        );
        s.list().unwrap();
        s.reply(Then::Listed, Err(json!("no host")));
        assert_eq!(s.failed.as_deref(), Some("other"));
        assert!(!s.refreshing);
    }

    #[test]
    fn pictures_load_a_few_at_a_time_from_the_visible_row_and_once_each() {
        let mut s = listed(vec![item("h/a/x", "N", "recomp")]);
        let wants = |from: usize| -> Vec<Image> {
            let place = (from..30).chain(0..from);
            place
                .map(|i| (format!("h/a/{i}"), "cover", "s1".into()))
                .collect()
        };
        let first = s.images(wants(9));
        assert_eq!(first.len(), IMAGES_AT_ONCE);
        assert_eq!(first[0].0, "h/a/9");
        assert!(s.images(wants(0)).is_empty(), "the rest wait");
        let mut seen: HashSet<Image> = first.into_iter().collect();
        while s.loading > 0 {
            s.image_done();
            for key in s.images(wants(0)) {
                assert!(seen.insert(key), "asked twice");
            }
        }
        assert_eq!(seen.len(), 30);
        // One that was let go comes again when it is wanted.
        s.forget(|key| key.0 == "h/a/3");
        assert_eq!(s.images(wants(0))[0].0, "h/a/3");
        // The icon of an extension that another page shows goes first.
        s.image_done();
        s.named = vec!["N".into()];
        let icon = ("h/a/x".to_owned(), "icon", "s1".to_owned());
        assert_eq!(s.images(vec![]), [icon]);
    }

    #[test]
    fn a_picture_is_asked_for_only_where_there_is_one() {
        let mut one = item("h/a/x", "N", "recomp");
        assert!(has(&one, "icon") && has(&one, "logo"), "an older host");
        assert!(!has(&one, "cover") && !has(&one, "hero"));
        one["icon"] = json!(false);
        one["cover"] = json!(true);
        assert!(!has(&one, "icon") && has(&one, "cover"));
    }

    #[test]
    fn source_choice_sends_only_listed_sources_then_lists_again() {
        let mut s = listed(vec![item("h/a/e", "Emu", "emulator")]);
        s.open = Some("h/a/e".into());
        assert!(s.choose("s1").is_none(), "already shown");
        assert!(s.choose("elsewhere").is_none());
        let sent = s.choose("s2").unwrap();
        assert_eq!(sent.op, "extensions.store.choose");
        assert_eq!(sent.payload, json!({"repository":"h/a/e","source":"s2"}));
        let Next::Send(next) = s.reply(sent.then, Ok(json!({"ok":true}))) else {
            panic!()
        };
        assert_eq!(next.op, "extensions.store.list");
    }

    #[test]
    fn install_inspects_then_installs_with_the_store_entry_and_words_refusals() {
        let mut s = listed(vec![item("h/a/e", "Emu", "emulator")]);
        s.open = Some("h/a/e".into());
        let sent = s.inspect().unwrap();
        assert_eq!(sent.op, "extensions.store.inspect");
        let asked = json!({"repository": "h/a/e", "testReleases": true});
        assert_eq!(sent.payload, asked);
        assert!(s.inspect().is_none(), "one at a time");
        let entry = json!({"source":"s1","repository":"h/a/e"});
        let reply = json!({"ok":true,"summary":{},"url":"https://h/a/e","store":entry});
        assert_eq!(s.reply(sent.then, Ok(reply.clone())), Next::Install(reply));
        let sent = s
            .install(json!({"url":"https://h/a/e","commit":"c"}))
            .unwrap();
        assert_eq!(sent.op, "extensions.install");
        assert_eq!(sent.payload["store"], entry);
        assert_eq!(s.busy["h/a/e"], Busy::Installing);
        let typed = json!({"ok":false,"message":"raw","error":{"code":"extension-id-taken"}});
        s.reply(sent.then, Ok(typed));
        assert_eq!(s.line, Some(("h/a/e".into(), "extension-id-taken".into())));
        assert!(s.busy.is_empty());
        assert_eq!(code_key("new-code"), "extstore.error.other");
        // Back during the read: no confirmation opens over another screen.
        let sent = s.inspect().unwrap();
        s.open = None;
        assert_eq!(s.reply(sent.then, Ok(json!({"ok":true}))), Next::Nothing);
        s.open = Some("h/a/e".into());
        let sent = s.inspect().unwrap();
        let reply = json!({"ok":true,"store":entry});
        assert_eq!(s.reply(sent.then, Ok(reply.clone())), Next::Install(reply));
    }

    #[test]
    fn a_page_is_told_of_once_and_a_refusal_leaves_it_without() {
        let mut game = item("h/a/e", "Emu", "recomp");
        (game["game"], game["year"]) = (json!("Star Quest"), json!(1998));
        let mut s = listed(vec![game]);
        assert_eq!(s.tell(), None);
        s.game = Some("star quest".into());
        let sent = s.tell().unwrap();
        let asked = json!({"name": "Star Quest", "year": 1998});
        assert_eq!((sent.op, sent.payload), ("identity.about", asked));
        assert_eq!(s.tell(), None, "once");
        s.reply(sent.then, Ok(json!({"ok": false, "code": "other"})));
        assert!(s.story["star quest"].is_null() && s.line.is_none());
        s.open = Some("h/a/e".into());
        let sent = s.tell().unwrap();
        assert_eq!(sent.op, "extensions.store.about");
        s.reply(sent.then, Ok(json!({"ok": true, "stars": 3})));
        assert_eq!(s.about["h/a/e"]["stars"], 3);
        // The Store opened again asks for what failed, not for what came.
        s.enter(|_| true);
        assert!(s.story.is_empty() && s.about.len() == 1);
    }

    #[test]
    fn a_changed_release_is_inspected_again_and_never_installed_again() {
        let mut s = listed(vec![item("h/a/e", "Emu", "emulator")]);
        s.open = Some("h/a/e".into());
        let entry = json!({"source":"s1","repository":"h/a/e"});
        let refused = || Ok(json!({"ok":false,"message":"raw","error":{"code":RELEASE_CHANGED}}));
        let line = Some(("h/a/e".to_owned(), RELEASE_CHANGED.to_owned()));
        s.entry = Some(entry.clone());
        let sent = s.install(json!({"url":"u","commit":"c"})).unwrap();
        let Next::Send(next) = s.reply(sent.then, refused()) else {
            panic!()
        };
        assert_eq!(next.op, "extensions.store.inspect");
        assert!(s.busy["h/a/e"] == Busy::Checking && s.line == line);
        // The check itself changed nothing: it is not repeated.
        assert_eq!(s.reply(next.then, refused()), Next::Nothing);
        assert!(s.busy.is_empty());
        // The owner left the details: nothing is read for them.
        s.entry = Some(entry);
        let sent = s.install(json!({"url":"u","commit":"c"})).unwrap();
        s.open = None;
        assert_eq!(s.reply(sent.then, refused()), Next::Nothing);
        assert_eq!(s.line, line);
    }

    #[test]
    fn an_install_sends_back_what_was_agreed_and_nothing_of_its_own() {
        let agreed = json!({"any": ["thing", 1, null]});
        let summary = json!({"url":"u","commit":"c","tag":"v2","prerelease":false,
            "method":{"kind":"release"},"agreed":agreed});
        let want = json!({"hostId":"local","confirmRunsAsUser":true,"url":"u","agreed":agreed});
        assert_eq!(install_request(&summary), want);
    }

    #[test]
    fn every_code_is_worded() {
        for code in CODES.into_iter().chain(["other"]) {
            let key = format!("extstore.error.{code}");
            assert_ne!(crate::i18n::t(crate::i18n::Language::En, &key), key);
        }
    }
}
