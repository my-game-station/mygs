use super::*;
use crate::i18n::{tr, tr_with};
use crate::state::downloads::format_bytes;
use crate::state::play_record::short_date;
impl Pages {
    pub(super) fn location_blocks(&self) -> Vec<Block> {
        let Some(list) = &self.locations else {
            return Vec::new();
        };
        let locations = items(list.get("locations"));
        let default = locations
            .iter()
            .find(|l| l["default"] == true)
            .map(|l| text(&l["path"]))
            .unwrap_or_default();
        let mut to = line(
            "loc:to".into(),
            "downloads.downloadTo",
            default,
            Kind::Action,
        );
        to.help = "downloads.newInstalls".into();
        to.enabled = locations.len() > 1;
        let mut lines = vec![to];
        let only = locations.len() < 2;
        for location in &locations {
            let path = text(&location["path"]);
            let mut row = line(
                format!("loc:rm:{path}"),
                path,
                free(&location["free_space"]),
                Kind::Action,
            );
            row.enabled = !only;
            row.help = if only {
                "downloads.keepOne"
            } else {
                "downloads.removeHint"
            }
            .into();
            lines.push(row);
        }
        for library in items(list.get("official")) {
            let path = text(&library["path"]);
            let value = tr_with(
                "Steam library · {free}",
                &[("free", &free(&library["free_space"]))],
            );
            lines.push(line(format!("loc:steam:{path}"), path, value, Kind::Info));
        }
        lines.push(line(
            "loc:add".into(),
            tr("Add location"),
            "›",
            Kind::Action,
        ));
        let mut blocks = vec![Block {
            title: "downloads.locations".into(),
            lines,
        }];
        let mut folders = Vec::new();
        for source in &self.folders {
            let id = text(&source["id"]);
            let name = text(&source["name"]);
            folders.push(line(
                format!("folder:{id}"),
                &name,
                text(&source["folder"]),
                Kind::Action,
            ));
            if source["custom"] == true {
                folders.push(line(
                    format!("reset:{id}"),
                    tr_with("Reset {name}", &[("name", &name)]),
                    "",
                    Kind::Action,
                ));
            }
        }
        if !folders.is_empty() {
            blocks.push(Block {
                title: "downloads.gameFolders".into(),
                lines: folders,
            });
        }
        blocks
    }

    /// Copies of removed Windows setups: the group is there only when there is one.
    pub(super) fn copy_block(&self) -> Option<Block> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0., |d| d.as_secs_f64());
        let unread = self.errors.contains_key(COPIES_UNREAD);
        let unread = unread.then(|| {
            line(
                COPIES_UNREAD.into(),
                "downloads.setupCopies",
                "",
                Kind::Info,
            )
        });
        let lines: Vec<Line> = self
            .copies
            .iter()
            .map(|copy| {
                let name = copy["name"].as_str().unwrap_or(tr("Unknown game"));
                let made = copy["made"].as_f64();
                let made = made.map(|at| short_date(crate::i18n::current(), at, now));
                let size = copy["bytes"].as_f64().map(format_bytes);
                let value: Vec<String> = made.into_iter().chain(size).collect();
                let key = format!("copy:rm:{}/{}", text(&copy["setup"]), text(&copy["copy"]));
                line(key, name, value.join(" · "), Kind::Action)
            })
            .chain(unread)
            .collect();
        (!lines.is_empty()).then(|| Block {
            title: "downloads.setupCopies".into(),
            lines,
        })
    }
}
/// The row and error that say the copies could not be read.
pub(super) const COPIES_UNREAD: &str = "copies:unread";
pub(super) fn copies() -> Request {
    request("locations.copies", json!({}), Then::Copies("load".into()))
}
pub(super) fn sources() -> Request {
    request("locations.sources", json!({}), Then::Folders("load".into()))
}
#[test]
fn folder_picker_cancellation_change_and_reset() {
    let mut p = Pages::default();
    let (_, next) = p.reply(Then::Loaded("Downloads"), Ok(json!({"locations":[]})));
    assert_eq!(next[0].op, "locations.sources");
    p.reply(
        Then::Folders("load".into()),
        Ok(json!({"sources":[{"id":"store","name":"Shop","folder":"/games","custom":true}]})),
    );
    let pick = p.press("Downloads", "folder:store");
    assert_eq!(pick[0].op, "app.pick-file");
    let SettingsThen::Page(then) = pick[0].then.clone() else {
        panic!()
    };
    assert!(p.reply(then.clone(), Ok(json!({"path":null}))).1.is_empty());
    let change = p.reply(then, Ok(json!({"path":"/new"}))).1;
    assert_eq!(change[0].payload, json!({"source":"store","path":"/new"}));
    assert_eq!(
        p.press("Downloads", "reset:store")[0].payload,
        json!({"source":"store","path":null})
    );
}

impl Pages {
    pub fn paths(&self) -> Vec<String> {
        self.locations
            .iter()
            .flat_map(|l| items(l.get("locations")))
            .filter_map(|v| v["path"].as_str().map(str::to_owned))
            .collect()
    }
    pub fn choose_path(&self, at: usize) -> Vec<Request> {
        let paths = self.paths();
        if at == paths.len() {
            return vec![request(
                "app.pick-file",
                json!({"mode":"folder"}),
                Then::PickFolder("loc:choose".into()),
            )];
        }
        let Some(path) = paths.get(at) else {
            return vec![];
        };
        vec![request(
            "locations.set-default",
            json!({"path":path}),
            Then::Acted("loc:to".into(), "Downloads"),
        )]
    }
}
#[test]
fn choose_folder_cancels_or_adds_before_setting_default() {
    let mut p = Pages::default();
    let choose = p.choose_path(0);
    let SettingsThen::Page(then) = choose[0].then.clone() else {
        panic!()
    };
    assert!(p.reply(then.clone(), Ok(json!({"path":null}))).1.is_empty());
    let add = p.reply(then, Ok(json!({"path":"/games"}))).1;
    assert_eq!(add[0].op, "locations.add");
    let SettingsThen::Page(then) = add[0].then.clone() else {
        panic!()
    };
    let set = p.reply(then, Ok(json!({}))).1;
    assert_eq!(set[0].op, "locations.set-default");
    assert_eq!(set[0].payload, json!({"path":"/games"}));
    assert_eq!(free(&json!(2147483648_u64)), "2.0 GB free");
}
