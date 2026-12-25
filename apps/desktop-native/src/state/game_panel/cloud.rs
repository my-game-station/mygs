use super::*;
use crate::i18n::tr;
use crate::state::game_page::store_game_id;

type Call = (PanelThen, &'static str, Value);

#[derive(Default)]
pub struct Cloud {
    app: Option<String>,
    store: String,
    advertised: Option<bool>,
    pending: bool,
    reading: bool,
}

impl Cloud {
    pub fn new(game: &Game) -> Self {
        let app = (game.host_id == "local" && game.source.eq_ignore_ascii_case("steam"))
            .then(|| store_game_id(game))
            .flatten();
        Self {
            app,
            store: game.text("store").unwrap_or("steam").into(),
            ..Default::default()
        }
    }

    pub fn library(&self) -> Option<Call> {
        self.app.as_ref().map(|_| {
            (
                PanelThen::CloudLibrary,
                "store.library",
                json!({"store":self.store}),
            )
        })
    }

    pub fn enabled(&self) -> bool {
        self.app.is_some()
    }

    pub fn poll(&mut self) -> Option<Call> {
        if !self.enabled() || self.reading {
            return None;
        }
        self.reading = true;
        Some((PanelThen::CloudPending, "steam.cloud.pending", json!({})))
    }

    pub(super) fn library_reply(&mut self, result: Result<Value, Value>) {
        if let (Some(id), Ok(rows)) = (&self.app, result) {
            self.advertised = rows
                .as_array()
                .into_iter()
                .flatten()
                .find(|row| row["id"] == *id)
                .and_then(|row| row["cloud_saves"].as_bool());
        }
    }

    pub(super) fn pending_reply(&mut self, result: Result<Value, Value>) {
        self.reading = false;
        if let (Some(id), Ok(reply)) = (&self.app, result)
            && let Some(rows) = reply["pending"].as_array()
        {
            self.pending = rows.iter().any(|row| {
                let app = &row["app_id"];
                app.as_str() == Some(id) || app.as_u64().is_some_and(|n| id.parse() == Ok(n))
            });
        }
    }

    pub fn label(&self) -> Option<&'static str> {
        if self.pending {
            return Some(tr("Upload pending"));
        }
        self.advertised.map(|on| {
            if on {
                tr("Syncs with Steam")
            } else {
                tr("Off")
            }
        })
    }
}

#[test]
fn pending_upload_overrides_the_store_flag_and_clears_on_the_next_poll() {
    let mut cloud = Cloud {
        app: Some("42".into()),
        ..Default::default()
    };
    assert_eq!(cloud.label(), None);
    cloud.library_reply(Ok(json!([{"id":"42","cloud_saves":true}])));
    assert_eq!(cloud.label(), Some("Syncs with Steam"));
    assert!(cloud.poll().is_some());
    assert!(cloud.poll().is_none());
    cloud.pending_reply(Ok(json!({"pending":[{"app_id":42}]})));
    assert_eq!(cloud.label(), Some("Upload pending"));
    cloud.pending_reply(Err(Value::Null));
    assert_eq!(cloud.label(), Some("Upload pending"));
    cloud.pending_reply(Ok(json!({"pending":[{"app_id":43}]})));
    assert_eq!(cloud.label(), Some("Syncs with Steam"));
    cloud.library_reply(Ok(json!([{"id":"42","cloud_saves":false}])));
    assert_eq!(cloud.label(), Some("Off"));
}
