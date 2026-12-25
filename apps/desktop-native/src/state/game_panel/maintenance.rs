//! A game's Windows setup and its installer. Reset is reviewed first; the installer and
//! disc flows stay on the host.
use super::*;
use crate::i18n::tr;
use environment::{Environment, Op as EnvironmentOp};
type Call = (PanelThen, &'static str, Value);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Reset,
    PickInstaller,
    LocalList,
    PickExecutable,
    DiscList,
    PickDisc,
    Mount,
    Unmount,
    Begin,
    Session,
    CancelSession,
    Finish,
    PickMedia,
    Media,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Review {
    Reset,
    Mount(String),
    Unmount(String),
}
#[derive(Default)]
pub struct Maintenance {
    pub review: Option<Review>,
    pub installer: Option<String>,
    pub registration: installer::Registration,
    pub session: Value,
    pub discs: Value,
    pub busy: bool,
    pub error: Option<String>,
    pub epoch: u64,
    context: Value,
    environment: String,
}
fn called(epoch: u64, op: Op, name: &'static str, args: Value) -> Call {
    (PanelThen::Maintenance(epoch, op), name, args)
}
impl Maintenance {
    pub fn new(game: &Game) -> Self {
        let source = match game.source.as_str() {
            "steam" => "steam",
            "local" => "local",
            _ => "epicgames",
        };
        Self {
            context: json!({"source":source,"sourceId":game.raw.get("source_id").or_else(||game.raw.get("app_name")).filter(|v|!v.is_null()).cloned().unwrap_or_else(||json!(game.id)),"gameId":game.id}),
            ..Self::default()
        }
    }
    pub fn polling(&self) -> bool {
        !self.busy && self.session["state"] == "running"
    }
    /// The game's Windows setup, once it has one (made at its first Play).
    pub fn refresh(&mut self, env: &Environment) {
        let settings = &env.settings;
        if !settings.is_object() {
            return;
        }
        self.environment = settings["environmentId"]
            .as_str()
            .filter(|v| !v.is_empty())
            .or_else(|| settings["defaultEnvironmentId"].as_str())
            .or_else(|| {
                env.local["games"]
                    .as_array()?
                    .iter()
                    .find(|g| g["gameId"] == self.context["gameId"])?["game"]["environment_id"]
                    .as_str()
            })
            .unwrap_or_default()
            .into();
        self.epoch += 1;
        self.review = None;
        self.error = None;
        self.busy = false;
    }
    pub fn has_environment(&self) -> bool {
        !self.environment.is_empty()
    }
    pub fn review(&mut self, action: &str) {
        if action == "reset" && self.has_environment() && !self.busy {
            self.review = Some(Review::Reset)
        }
    }
    pub fn installer_call(&mut self, action: &str, game: &Game) -> Vec<Call> {
        if self.busy
            || (action != "open-installer" && self.installer.is_none())
            || game.source != "local"
            || game.host_id != "local"
            || game.id != self.context["gameId"]
            || game.running()
        {
            return vec![];
        }
        let name = game.title.as_str();
        let e = self.epoch;
        let call = match action {
            "open-installer" => {
                self.installer = Some(String::new());
                self.session = Value::Null;
                self.registration = Default::default();
                called(e, Op::LocalList, "local.list", json!({}))
            }
            "choose-executable" if installer::awaiting(&self.session) => called(
                e,
                Op::PickExecutable,
                "app.pick-file",
                json!({"mode":"open"}),
            ),
            "installer-file" => called(
                e,
                Op::PickInstaller,
                "app.pick-file",
                json!({"mode":"open"}),
            ),
            "disc" => called(e, Op::PickDisc, "app.pick-file", json!({"mode":"open"})),
            "media" => called(e, Op::PickMedia, "app.pick-file", json!({"mode":"folder"})),
            "start-installer"
                if !name.trim().is_empty()
                    && self.session.is_null()
                    && self.installer.as_deref().is_some_and(installer::installer) =>
            {
                let mut payload = json!({"name":name,"source":self.installer,"gameId":game.id});
                // It runs in the game's own Windows setup, once there is one.
                if self.has_environment() {
                    payload["environmentId"] = json!(self.environment)
                }
                called(e, Op::Begin, "local.installer.begin", payload)
            }
            "poll" if self.session["state"] == "running" => called(
                e,
                Op::Session,
                "local.installer.status",
                json!({"sessionId":self.session["id"]}),
            ),
            "stop-installer" if self.session["id"].is_string() => called(
                e,
                Op::CancelSession,
                "local.installer.cancel",
                json!({"sessionId":self.session["id"]}),
            ),
            "finish" if !name.trim().is_empty() && self.registration.valid(&self.session) => {
                called(
                    e,
                    Op::Finish,
                    "local.installer.finish",
                    self.registration.payload(&self.session, name),
                )
            }
            "confirm" => match self.review.take() {
                Some(Review::Mount(path)) => called(
                    e,
                    Op::Mount,
                    "local.disc.mount",
                    json!({"image":path,"confirmed":true}),
                ),
                Some(Review::Unmount(mount)) => called(
                    e,
                    Op::Unmount,
                    "local.disc.unmount",
                    json!({"mountId":mount,"confirmed":true}),
                ),
                _ => return vec![],
            },
            _ => return vec![],
        };
        self.busy = true;
        self.error = None;
        vec![call]
    }
    pub fn execute(&mut self, action: &str, game: &Game) -> Vec<Call> {
        if self.busy || game.host_id != "local" || game.id != self.context["gameId"] {
            return vec![];
        }
        if game.running() && action != "poll" {
            return vec![];
        }
        if action == "patch" {
            return self.installer_call("open-installer", game);
        }
        if self.installer.is_some() {
            return self.installer_call(action, game);
        }
        if action != "confirm"
            || self.review.take() != Some(Review::Reset)
            || !self.has_environment()
        {
            return vec![];
        }
        self.busy = true;
        self.error = None;
        vec![called(
            self.epoch,
            Op::Reset,
            "compatibility.environment.reset",
            json!({"environmentId":self.environment,"confirmed":true}),
        )]
    }
    pub fn reply(&mut self, epoch: u64, op: Op, result: Result<Value, Value>) -> Vec<Call> {
        if self.epoch != epoch {
            return vec![];
        }
        self.busy = false;
        let v = match result {
            Ok(v) if v["ok"] != false => v,
            Err(e) | Ok(e) => {
                self.error = Some(crate::state::launch::Failure::from_error(&e).message);
                return vec![];
            }
        };
        let again = |op, name, args| vec![called(epoch, op, name, args)];
        let refresh = || {
            vec![(
                PanelThen::Environment(EnvironmentOp::Settings),
                "compatibility.game.get",
                json!({"gameId":self.context["gameId"]}),
            )]
        };
        match op {
            Op::Reset => return refresh(),
            Op::LocalList => {
                self.registration.load(&v, &self.context["gameId"]);
                self.busy = true;
                return again(Op::DiscList, "local.disc.list", json!({}));
            }
            Op::PickExecutable => {
                if let Some(path) = v["path"].as_str() {
                    self.registration.choose(path)
                }
            }
            Op::DiscList => {
                if let Some(file) = self.installer.as_mut() {
                    for d in self.discs.as_array().into_iter().flatten() {
                        if let Some(root) = d["mountPath"].as_str()
                            && file.starts_with(&format!("{root}/"))
                            && !v["mounts"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .any(|m| m["mountId"] == d["mountId"] && m["state"] == "mounted")
                        {
                            file.clear()
                        }
                    }
                }
                self.discs = v["mounts"].clone()
            }
            Op::PickInstaller => {
                if let Some(path) = v["path"].as_str() {
                    self.installer = Some(path.into())
                }
            }
            Op::PickDisc => {
                if let Some(path) = v["path"].as_str() {
                    let lower = path.to_ascii_lowercase();
                    if path.starts_with('/') && (lower.ends_with(".iso") || lower.ends_with(".img"))
                    {
                        self.review = Some(Review::Mount(path.into()))
                    } else {
                        self.error = Some(tr("Choose an ISO or IMG disc image").into())
                    }
                }
            }
            Op::Mount | Op::Unmount => return again(Op::DiscList, "local.disc.list", json!({})),
            Op::PickMedia => {
                if v["path"].is_string() {
                    self.busy = true;
                    return again(
                        Op::Media,
                        "local.installer.media",
                        json!({"sessionId":self.session["id"],"path":v["path"]}),
                    );
                }
            }
            Op::Begin => {
                self.session = v["session"].clone();
                self.registration.drive = v["media"]["drive"].as_str().unwrap_or("").into();
            }
            Op::Session | Op::CancelSession => {
                if v["session"]["id"] == self.session["id"] {
                    self.session = v["session"].clone()
                }
            }
            Op::Finish => {
                self.session = Value::Null;
                self.installer = None;
                return refresh();
            }
            Op::Media => {
                self.registration.drive = v["media"]["drive"].as_str().unwrap_or("").into()
            }
        }
        vec![]
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn game() -> Game {
        Game {
            id: "g".into(),
            host_id: "local".into(),
            source: "local".into(),
            raw: json!({}),
            online: true,
            title: "G".into(),
        }
    }
    #[test]
    fn reset_needs_a_review_a_setup_and_a_stopped_game() {
        let mut g = game();
        let mut m = Maintenance::new(&g);
        let mut e = Environment::default();
        e.settings = json!({"environmentId":null});
        m.refresh(&e);
        m.review("reset");
        assert!(m.review.is_none(), "no setup before the first Play");
        e.settings = json!({"environmentId":"a"});
        m.refresh(&e);
        assert!(m.execute("confirm", &g).is_empty(), "not reviewed");
        m.review("reset");
        g.raw["running"] = json!(true);
        assert!(m.execute("confirm", &g).is_empty(), "running");
        g.raw = json!({});
        let calls = m.execute("confirm", &g);
        assert_eq!(calls[0].1, "compatibility.environment.reset");
        assert_eq!(calls[0].2, json!({"environmentId":"a","confirmed":true}));
        let next = m.reply(m.epoch, Op::Reset, Ok(json!({"ok":true})));
        assert_eq!(next[0].1, "compatibility.game.get");
    }
}
