//! Rows that share a value with a registry setting, or perform an action.
use super::*;
use crate::i18n::tr;

impl SettingsPage {
    pub(super) fn extra(&self, key: &str, desktop: &Value) -> Option<Row> {
        let auto = match self.page_of("Streaming") {
            Some((_, d)) => {
                mygs_page::validate::find(d, "streaming.bitrate").is_some_and(|(_, i)| i.value == 0)
            }
            None => {
                desktop["receiver"]["bitrateKbps"]
                    .as_i64()
                    .unwrap_or_default()
                    == 0
            }
        };
        let status = &self.hosting_status;
        let stopping = status["stop_after_game"] == true;
        let (group, label, value) = match key {
            "auto-bitrate" => ("video", tr("Automatic bitrate"), json!(auto)),
            "stop-host" => (
                "connection",
                if stopping {
                    tr("Cancel going offline")
                } else if status["hosting_enabled"] == false {
                    tr("Go online")
                } else {
                    tr("Go offline")
                },
                json!(if stopping { tr("After game") } else { "" }),
            ),
            "host-address" => (
                "connection",
                tr("Host address"),
                if status["hosting_enabled"] == false {
                    json!(tr("Offline"))
                } else {
                    status["address"].clone()
                },
            ),
            "sound-test" => ("sounds", tr("Preview sound"), json!(tr("Play"))),
            _ => return None,
        };
        let kind = if key == "auto-bitrate" {
            Kind::Switch
        } else {
            Kind::Text
        };
        let mut row = Row::chrome(key, label, kind, value, group);
        row.read_only = key != "auto-bitrate";
        if key == "auto-bitrate" {
            row.default = json!(true);
        }
        Some(row)
    }

    pub(super) fn insert_extra(&self, category: &str, rows: &mut Vec<Row>, desktop: &Value) {
        let extra = |k| self.extra(k, desktop).unwrap();
        match category {
            "Streaming" => {
                // Before whichever of the fixed and the maximum bitrate the page shows.
                if let Some(i) = rows.iter().position(|r| {
                    matches!(
                        r.key.as_str(),
                        "streaming.bitrate" | "streaming.max_bitrate"
                    )
                }) {
                    rows.insert(i, extra("auto-bitrate"));
                }
            }
            "Hosting" => {
                rows.insert(0, extra("stop-host"));
                rows.push(extra("host-address"));
            }
            // Not alone before the page arrives: focus opens on the first row.
            "Appearance" if !rows.is_empty() => rows.push(extra("sound-test")),
            _ => {}
        }
    }
}
