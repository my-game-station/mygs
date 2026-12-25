use super::*;
use crate::i18n::{tr, tr_with};

impl Panel {
    pub fn tabs(&self) -> Vec<Tab> {
        Tab::ALL
            .into_iter()
            .filter(|tab| match tab {
                Tab::Compatibility => self.own && !self.native,
                Tab::Saves => self.own,
                Tab::Source | Tab::Mods => self.sections(*tab).next().is_some(),
                _ => true,
            })
            .collect()
    }

    pub fn sections(&self, tab: Tab) -> impl Iterator<Item = &Value> {
        let name = tab.label().to_lowercase();
        self.page["sections"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(move |s| s["surface"] == "panel" && s["tab"] == name)
    }

    pub fn source_request(
        &mut self,
        id: &str,
        by: i32,
    ) -> Option<(PanelThen, &'static str, Value)> {
        let (_, item) = self.source_field(id)?;
        if !fields::enabled(&self.host, self.running, item) {
            return None;
        }
        if item["kind"] == "button" {
            if item["launch"] == true {
                return None;
            }
            return Some((
                PanelThen::SourceAction {
                    item: id.into(),
                    label: item["label"].as_str().unwrap_or_default().into(),
                    job: item["job"] == true,
                },
                if item["job"] == true {
                    "page.job"
                } else {
                    "page.run"
                },
                json!({"hostId":self.host,"game":self.game_id,"item":id}),
            ));
        }
        self.source_write(id, fields::step(item, by)?)
    }
}

pub fn action_message(label: &str, job: bool, v: &Value) -> String {
    if job {
        return tr_with("{action} queued", &[("action", &label)]);
    }
    v["message"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(200).collect())
        .unwrap_or_else(|| tr_with("{action} done", &[("action", &label)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{self, Language};
    #[test]
    fn extensions_use_served_tab_order_and_section_revisions() {
        let game = Game {
            id: "g".into(),
            host_id: "peer".into(),
            title: "Game".into(),
            source: "ext".into(),
            online: true,
            raw: json!({"extension":"ext"}),
        };
        let page = json!({"sections":[{"surface":"panel","tab":"source","id":"audio","revision":"r2","items":[{"id":"music","kind":"switch","value":true},{"id":"scan","kind":"button","job":true,"remote":true}]},{"surface":"panel","tab":"mods"}]});
        // The host's names stay what they are in any language.
        for (reply, language) in [
            (page.clone(), Language::En),
            (json!({"page":page}), Language::Ar),
        ] {
            i18n::open(language);
            assert_eq!(Tab::Maintenance.key(), "panel:tab:maintenance");
            let (mut p, _) = Panel::open(&game, &Value::Null);
            p.reply(PanelThen::Page, Ok(reply), &Value::Null);
            assert_eq!(
                p.tabs(),
                [
                    Tab::Display,
                    Tab::Mods,
                    Tab::Source,
                    Tab::Maintenance,
                    Tab::Advanced,
                    Tab::About
                ]
            );
            p.tab = Tab::Source;
            let (_, op, args) = p.source_request("music", 1).unwrap();
            assert_eq!(op, "page.set");
            assert_eq!(
                args,
                json!({"hostId":"peer","game":"g","section":"audio","revision":"r2","values":{"music":false}})
            );
            assert_eq!(p.source_request("scan", 1).unwrap().1, "page.job");
        }
    }
}

pub fn backup_label(backup: &Value) -> String {
    let reason = match backup["reason"].as_str().unwrap_or_default() {
        "first_standalone" => tr("Before standalone play"),
        "proton_change" => tr("Before a Proton change"),
        "move" => tr("Before a move"),
        "whole_prefix" => tr("Whole Windows setup"),
        "cloud_download" => tr("Before a Cloud download"),
        "before_restore" => tr("Before a restore"),
        _ => tr("Backup"),
    };
    format!(
        "{reason} · {}",
        format_bytes(backup["bytes"].as_f64().unwrap_or_default())
    )
}

pub fn backup_date(backup: &Value) -> String {
    use crate::state::play_record::{civil, month as month_name};
    let seconds = backup["created"].as_i64().unwrap_or_default();
    let (year, month, day) = civil(seconds.div_euclid(86400));
    let hour = seconds.rem_euclid(86400) / 3600;
    let time = format!(
        "{}:{:02} {} UTC",
        (hour + 11) % 12 + 1,
        seconds.rem_euclid(3600) / 60,
        if hour < 12 { tr("AM") } else { tr("PM") }
    );
    let month = month_name(crate::i18n::current(), month);
    tr_with(
        "{month} {day}, {year}, {time}",
        &[
            ("month", &month),
            ("day", &day),
            ("year", &year),
            ("time", &time),
        ],
    )
}

pub fn progress_label(v: &Value) -> String {
    if v["moving"] == true {
        return tr("Moving").into();
    }
    match v["location"].as_str().unwrap_or_default() {
        "mygs_environment" => tr("MyGS Windows setup"),
        "prefix" => tr("The game's Windows setup"),
        "home" => tr("Home folder"),
        "store_prefix" => {
            let store = v["store"].as_str().map(titles::source_name);
            let store = store.unwrap_or(tr("Store"));
            return tr_with("{store} Windows setup", &[("store", &store)]);
        }
        _ => tr("Not recorded"),
    }
    .into()
}

pub fn environment_problem(lines: &[&str]) -> Option<&'static str> {
    if lines.len() > 64 {
        return Some(tr("At most 64 variables"));
    }
    let valid = lines.iter().all(|s| {
        let Some((key, _)) = s.split_once('=') else {
            return false;
        };
        !key.is_empty()
            && !key.starts_with("MYGS_")
            && !s.contains('\0')
            && s.encode_utf16().count() <= 4096
            && key
                .bytes()
                .enumerate()
                .all(|(i, c)| c == b'_' || c.is_ascii_uppercase() || i > 0 && c.is_ascii_digit())
    });
    (!valid).then_some(tr("Use KEY=VALUE, one per line"))
}

#[cfg(test)]
mod panel_words {
    use super::*;
    #[test]
    fn only_host_accepted_environment_lines() {
        assert_eq!(environment_problem(&["_X1=a=b", "DEBUG="]), None);
        for line in ["MYGS_X=1", "1X=a", "x=y", "=x", "X", "A=b\0"] {
            assert!(environment_problem(&[line]).is_some())
        }
        assert_eq!(
            environment_problem(&["K="; 65]),
            Some("At most 64 variables")
        );
    }
    #[test]
    fn progress_and_backup_words() {
        assert_eq!(progress_label(&json!({"location":"home"})), "Home folder");
        assert_eq!(
            progress_label(&json!({"location":"store_prefix","store":"steam"})),
            "Steam Windows setup"
        );
        assert_eq!(progress_label(&json!({})), "Not recorded");
        assert_eq!(
            backup_label(&json!({"reason":"move","bytes":2048})),
            "Before a move · 2.0 KB"
        );
        assert_eq!(
            backup_date(&json!({"created":1700000000})),
            "Nov 14, 2023, 10:13 PM UTC"
        );
    }
}
