//! Add game form. A successful local.add commits the id before identity work,
//! so retrying a failed match can never create a second local game.
use crate::i18n::{later, tr, tr_with};
use serde_json::{Value, json};
const NOT_EXECUTABLE: &str = later("Not executable");
pub const KINDS: [&str; 3] = ["cover", "background", "logo"];
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Add,
    Edit,
    Identify,
    Art,
}
impl Mode {
    pub fn first(self) -> usize {
        match self {
            Self::Add | Self::Edit => 0,
            Self::Identify => 2,
            Self::Art => 3,
        }
    }
    pub fn last(self) -> usize {
        if self.first() == 0 { 4 } else { 3 }
    }
    pub fn heading(self) -> &'static str {
        match self {
            Self::Add => tr("Add game"),
            Self::Edit => tr("Edit game"),
            Self::Identify => tr("Identify"),
            Self::Art => tr("Edit art"),
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Self::Add => "library-add",
            Self::Edit => "edit-game",
            Self::Identify => "identify",
            Self::Art => "edit-art",
        }
    }
    pub fn steps(self) -> Vec<&'static str> {
        let last = if self == Self::Edit {
            tr("Save")
        } else {
            tr("Add")
        };
        let names = [
            tr("Pick"),
            tr("How it runs"),
            tr("Which game"),
            tr("Art"),
            last,
        ];
        names[self.first()..=self.last()].to_vec()
    }
}
#[derive(Clone, Debug, Default)]
pub struct Form {
    pub mode: Mode,
    pub opened: String,
    pub manual: bool,
    pub resetting: bool,
    /// "Discard changes?" holds up an exit, Exit MyGS or not: Discard goes on with it.
    pub exit: Option<bool>,
    pub loaded: [Option<String>; 3],
    pub saving: bool,
    pub serial: u64,
    pub busy: bool,
    pub step: usize,
    pub error: &'static str,
    pub path: String,
    pub picker: String,
    pub reveal: Option<String>,
    pub inspection: Value,
    pub windows: bool,
    pub cwd: String,
    pub args: Vec<String>,
    /// `args` as they are typed, one a line.
    pub lines: iced::widget::text_editor::Content,
    pub title: String,
    pub results: Vec<Value>,
    pub unavailable: String,
    pub searched: Option<String>,
    pub candidate: Option<Value>,
    pub art: [Vec<String>; 3],
    pub chosen: [Option<String>; 3],
    pub files: [String; 3],
    pub id: Option<String>,
    /// The file, platform, folder and arguments the host has for the game.
    pub record: Runs,
}
/// How a game runs: its file, whether it is a Windows one, its folder and arguments.
type Runs = (String, bool, String, Vec<String>);
pub fn string(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}
pub fn list(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}
pub fn failure(code: &str, op: &str) -> &'static str {
    match code {
        "unsupported" => tr("Choose a program, an AppImage, a script or a shortcut"),
        "game-required" | "game-unknown" => tr("Game not found"),
        "conflict" if op == "local.update" => tr("Close the game first"),
        "store-id-invalid" | "conflict" => tr("Pick the image again"),
        "signin-required" => tr("Needs a key in Game information"),
        "keyring-locked" => tr("Keyring locked"),
        "connection-required" => tr("No connection"),
        "rate-limited" => tr("Try again later"),
        _ => match op {
            "local.list" => tr("Could not load"),
            "local.inspect" => tr("Could not read this file"),
            "local.fix_executable" => tr("Could not change this file"),
            "identity.search" => tr("Could not search"),
            "identity.art" => tr("Could not find art"),
            _ => tr("Could not save"),
        },
    }
}

impl Form {
    pub fn found(&mut self, v: &Value) {
        self.results = list(&v["results"])
            .into_iter()
            .filter(|c| !string(&c["id"]).is_empty() && !string(&c["source"]).is_empty())
            .collect();
        let sources = list(&v["sources"]);
        self.unavailable = list(&v["unavailable"])
            .iter()
            .filter(|entry| !string(&entry["source"]).is_empty())
            .map(|entry| {
                let name = sources
                    .iter()
                    .find(|s| s["id"] == entry["source"])
                    .and_then(|s| s["name"].as_str())
                    .unwrap_or(tr("A source"));
                let words = match entry["code"].as_str() {
                    Some("account") => later("{name} needs a key"),
                    Some("keyring") => later("{name}: keyring locked"),
                    Some("connection") => later("{name} is offline"),
                    Some("rate-limited") => later("{name} limits requests, try again later"),
                    _ => later("{name} is unavailable"),
                };
                tr_with(words, &[("name", &name)])
            })
            .collect::<Vec<_>>()
            .join(" · ");
    }
    pub fn art_payload(&self) -> Value {
        let mut data = json!({});
        if let Some(c) = &self.candidate {
            data["source"] = c["source"].clone();
            data["id"] = c["id"].clone()
        }
        if let Some(id) = &self.id {
            data["gameId"] = json!(id)
        }
        data
    }
    pub fn edit_record(&mut self, games: &[Value]) {
        let Some(record) = games
            .iter()
            .find(|g| g["gameId"].as_str() == self.id.as_deref())
            .map(|g| &g["game"])
        else {
            self.error = tr("Could not load this game");
            return;
        };
        self.inspect(record);
        self.path = string(&record["executable"]);
        self.record = self.runs();
    }

    fn runs(&self) -> Runs {
        let Self {
            path, cwd, args, ..
        } = self;
        (path.clone(), self.windows, cwd.clone(), args.clone())
    }

    /// Something was typed or picked that closing would lose.
    pub fn changed(&self) -> bool {
        self.runs() != self.record
            || self.title != self.opened
            || self.candidate.is_some()
            || self.chosen != self.loaded
            || self.files.iter().any(|f| !f.is_empty())
    }

    pub fn inspect(&mut self, v: &Value) {
        self.inspection = v.clone();
        if self.mode == Mode::Add {
            self.title = string(&v["title"]);
        }
        self.cwd = string(&v["cwd"]);
        self.args = list(&v["args"])
            .iter()
            .filter_map(|a| a.as_str().map(str::to_owned))
            .collect();
        self.lines = iced::widget::text_editor::Content::with_text(&self.args.join("\n"));
        self.windows = match v["platform"].as_str() {
            Some("windows") => true,
            Some("native") => false,
            _ => v["executable"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(&self.path)
                .to_lowercase()
                .ends_with(".exe"),
        };
        self.searched = None;
        self.results.clear();
        self.select(None);
    }
    /// The lines were typed in. Until then a saved game's options stay as they were loaded.
    pub fn typed(&mut self) {
        let text = self.lines.text();
        let lines = text.lines().filter(|line| !line.is_empty());
        self.args = lines.map(str::to_owned).collect();
    }
    /// The file cannot be run until its permission is changed.
    pub fn blocked(&self) -> bool {
        self.note() == Some(NOT_EXECUTABLE)
    }
    /// What is wrong with the file, in English: `tr` where it is shown.
    pub fn note(&self) -> Option<&'static str> {
        let v = &self.inspection;
        let notes = list(&v["notes"]);
        let has = |code: &str| notes.iter().any(|n| n == code);
        if v.is_null() {
            None
        } else if v["kind"] == "desktop" && has("unknown-type") {
            Some(later("Cannot read this shortcut"))
        } else if !matches!(v["platform"].as_str(), Some("windows" | "native"))
            && (v["kind"] == "unknown" || v["kind"].is_null())
        {
            Some(later("Not a program"))
        } else if has("not-executable") {
            Some(NOT_EXECUTABLE)
        } else if has("shortcut-target-missing") {
            Some(later("Shortcut target missing"))
        } else {
            None
        }
    }
    pub fn allowed(&self) -> bool {
        !self.busy
            && match self.step {
                0 => self.note().is_none() && !string(&self.inspection["executable"]).is_empty(),
                1 => !self.cwd.is_empty(),
                2 => !self.title.trim().is_empty(),
                _ => true,
            }
    }
    pub fn name(&self) -> &str {
        self.candidate
            .as_ref()
            .and_then(|v| v["name"].as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.title.trim())
    }
    pub fn select(&mut self, v: Option<Value>) {
        if self.candidate != v {
            self.art = Default::default();
            self.chosen = Default::default();
            self.files = Default::default();
        }
        self.candidate = v;
    }
    pub fn load_art(&mut self, v: &Value) {
        for (i, kind) in KINDS.iter().enumerate() {
            let previous = !self.art[i].is_empty();
            self.art[i] = list(&v[format!("{kind}s")])
                .iter()
                .map(|a| string(&a["art"]))
                .filter(|s| !s.is_empty())
                .collect();
            self.loaded[i] = match v["selected"].get(kind) {
                Some(Value::Null) if i == 2 => None,
                value => value
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| self.art[i].first().cloned()),
            };
            if previous
                && self.chosen[i]
                    .as_ref()
                    .is_none_or(|s| self.art[i].contains(s))
            {
                continue;
            }
            self.chosen[i] = self.loaded[i].clone();
        }
    }
    pub fn run(&self) -> (&'static str, Value) {
        // A Windows game always has its own setup, made by the host.
        let mut v = json!({"name":self.name(),"executable":self.inspection["executable"],"cwd":self.cwd,"args":self.args,"platform":if self.windows{"windows"}else{"native"}});
        if let Some(id) = &self.id {
            v["gameId"] = json!(id);
            ("local.update", v)
        } else {
            ("local.add", v)
        }
    }
    pub fn identities(&self, id: &str) -> Vec<(&'static str, Value)> {
        let mut calls = vec![];
        let mut edit = json!({"gameId":id});
        if let Some(c) = &self.candidate {
            let mut set = json!({"gameId":id,"source":c["source"],"id":c["id"]});
            for (i, kind) in KINDS.iter().enumerate() {
                if self.files[i].is_empty()
                    && (if i == 2 {
                        !self.art[i].is_empty()
                    } else {
                        self.chosen[i].is_some()
                    })
                {
                    set[kind] = json!(self.chosen[i]);
                }
            }
            calls.push(("identity.set", set));
        } else {
            if self.mode == Mode::Add || (self.mode != Mode::Art && self.name() != self.opened) {
                edit["name"] = json!(self.name());
            }
            for (i, kind) in KINDS.iter().enumerate() {
                if self.files[i].is_empty()
                    && self.chosen[i] != self.loaded[i]
                    && (i == 2 || self.chosen[i].is_some())
                {
                    edit[kind] = json!(self.chosen[i]);
                }
            }
        }
        for (i, kind) in KINDS.iter().enumerate() {
            if !self.files[i].is_empty() {
                edit[format!("{kind}_file")] = json!(self.files[i]);
            }
        }
        if edit.as_object().unwrap().len() > 1 {
            calls.push(("identity.edit", edit))
        }
        calls
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_form_is_changed_by_what_was_picked_or_typed_and_not_by_what_the_host_sent() {
        let mut f = Form::default();
        assert!(!f.changed());
        f.path = "/games/a".into();
        assert!(f.changed(), "a file is picked");
        let mut f = Form {
            mode: Mode::Edit,
            id: Some("a".into()),
            opened: "A".into(),
            title: "A".into(),
            ..Default::default()
        };
        let game = json!({"executable":"/games/a","cwd":"/games","args":["-w"],
            "platform":"native"});
        f.edit_record(&[json!({"gameId":"a","game":game})]);
        f.load_art(&json!({"covers":[{"art":"one"},{"art":"two"}],"selected":{"cover":"one"}}));
        assert!(!f.changed());
        let changes: [fn(&mut Form); 5] = [
            |f| f.args.push("-x".into()),
            |f| f.title.push('B'),
            |f| f.windows = true,
            |f| f.chosen[0] = Some("two".into()),
            |f| f.files[1] = "/art/b.png".into(),
        ];
        for change in changes {
            let mut f = f.clone();
            change(&mut f);
            assert!(f.changed());
        }
    }

    #[test]
    fn inspection_blocks_bad_shortcuts_and_guesses_windows() {
        let mut f = Form::default();
        for (v, note) in [
            (
                json!({"kind":"desktop","notes":["unknown-type"]}),
                "Cannot read this shortcut",
            ),
            (
                json!({"kind":"script","notes":["not-executable"]}),
                "Not executable",
            ),
            (json!({"kind":"unknown"}), "Not a program"),
            (
                json!({"kind":"desktop","notes":["shortcut-target-missing"]}),
                "Shortcut target missing",
            ),
        ] {
            f.inspect(&v);
            assert_eq!(f.note(), Some(note));
            assert!(!f.allowed());
        }
        f.inspect(
            &json!({"executable":"Run.EXE","kind":"pe","args":["--play",false],"notes":["future"]}),
        );
        assert!(f.allowed());
        assert!(f.windows);
        assert_eq!(f.args, ["--play"]);
    }
    #[test]
    fn a_game_starts_with_each_typed_line_and_a_saved_one_keeps_its_options_as_they_are() {
        use iced::widget::text_editor::Content;
        let saved = json!(["-name=Two words", "", "a\nb", " padded "]);
        let mut f = Form::default();
        f.inspect(&json!({"executable":"run","args":saved}));
        assert_eq!(f.run().1["args"], saved, "nobody typed");
        f.lines = Content::with_text("-w 1920\n\n--fast\r\n name with spaces \n");
        f.typed();
        let typed = json!(["-w 1920", "--fast", " name with spaces "]);
        assert_eq!(f.run().1["args"], typed);
    }
    #[test]
    fn run_payload_never_names_a_windows_setup() {
        let mut f = Form {
            windows: true,
            title: " Run ".into(),
            ..Default::default()
        };
        assert_eq!(f.run().0, "local.add");
        assert!(f.run().1.get("environmentId").is_none());
        f.id = Some("saved".into());
        assert_eq!(f.run().0, "local.update");
        assert!(f.run().1.get("environmentId").is_none());
        assert_eq!(
            f.identities("saved"),
            [("identity.edit", json!({"gameId":"saved","name":"Run"}))]
        );
    }
    #[test]
    fn match_then_edit_files_preserves_explicit_no_logo() {
        let mut f = Form::default();
        f.select(Some(json!({"source":"test","id":"1","name":"Found"})));
        let art = json!({"covers":[{"art":"one"},{"art":"two"}],"logos":[{"art":"l"}],"selected":{"logo":null}});
        f.load_art(&art);
        assert_eq!(f.chosen[0].as_deref(), Some("one"));
        f.chosen[0] = Some("two".into());
        f.load_art(&art);
        f.files[1] = "bg.jpg".into();
        assert_eq!(f.name(), "Found");
        assert_eq!(
            f.identities("game"),
            [
                (
                    "identity.set",
                    json!({"gameId":"game","source":"test","id":"1","cover":"two","logo":null})
                ),
                (
                    "identity.edit",
                    json!({"gameId":"game","background_file":"bg.jpg"})
                )
            ]
        );
    }
    #[test]
    fn conflicts_and_unknown_errors_use_only_safe_words() {
        assert_eq!(failure("conflict", "local.update"), "Close the game first");
        assert_eq!(failure("conflict", "identity.edit"), "Pick the image again");
        assert_eq!(failure("other", "identity.search"), "Could not search");
    }
}

#[cfg(test)]
mod edit_tests {
    use super::*;
    #[test]
    fn steps_match_each_entry_point() {
        assert_eq!(
            Mode::Add.steps(),
            ["Pick", "How it runs", "Which game", "Art", "Add"]
        );
        assert_eq!(
            Mode::Edit.steps(),
            ["Pick", "How it runs", "Which game", "Art", "Save"]
        );
        assert_eq!(Mode::Identify.steps(), ["Which game", "Art"]);
        assert_eq!(Mode::Art.steps(), ["Art"]);
    }
    #[test]
    fn unavailable_sources_use_codes_and_host_names() {
        let mut f = Form::default();
        f.found(&json!({"results":[null,{},{"id":"1","source":"a"}],"sources":[{"id":"a","name":"Archive"}],
            "unavailable":[{"source":"a","code":"account"},{"source":"b","code":"connection"},{"source":"c","code":"new-code"}]}));
        assert_eq!(f.results.len(), 1);
        assert_eq!(
            f.unavailable,
            "Archive needs a key · A source is offline · A source is unavailable"
        );
    }
    #[test]
    fn artwork_edits_only_send_changed_fields() {
        let mut f = Form {
            mode: Mode::Art,
            id: Some("x".into()),
            ..Default::default()
        };
        f.load_art(&json!({"covers":[{"art":"a"},{"art":"b"}],"logos":[{"art":"l"}],"selected":{"cover":"b"}}));
        assert_eq!(f.chosen[0].as_deref(), Some("b"));
        assert!(f.identities("x").is_empty());
        f.chosen[2] = None;
        f.files[0] = "picture".into();
        assert_eq!(
            f.identities("x"),
            [(
                "identity.edit",
                json!({"gameId":"x","cover_file":"picture","logo":null})
            )]
        );
        f.files[2] = "own".into();
        assert_eq!(
            f.identities("x"),
            [(
                "identity.edit",
                json!({"gameId":"x","cover_file":"picture","logo_file":"own"})
            )]
        );
    }
    #[test]
    fn identify_uses_the_existing_id_and_an_own_logo_overrides_the_matching_service() {
        let mut f = Form {
            mode: Mode::Identify,
            id: Some("x".into()),
            ..Default::default()
        };
        f.select(Some(json!({"source":"a","id":"1"})));
        assert_eq!(f.art_payload(), json!({"source":"a","id":"1","gameId":"x"}));
        f.load_art(&json!({"logos":[{"art":"l"}]}));
        f.files[2] = "own".into();
        assert_eq!(
            f.identities("x"),
            [
                ("identity.set", f.art_payload()),
                ("identity.edit", json!({"gameId":"x","logo_file":"own"}))
            ]
        );
    }
    #[test]
    fn editing_a_game_does_not_rename_it_when_replacing_the_executable() {
        let mut form = Form {
            mode: Mode::Edit,
            title: "Kept".into(),
            opened: "Kept".into(),
            ..Default::default()
        };
        form.inspect(&json!({"title":"Other","platform":"native","executable":"other"}));
        assert_eq!(form.name(), "Kept");
        assert!(form.identities("x").is_empty());
    }
}
