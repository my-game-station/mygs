//! Overlay boundary. No untyped operation from a served page reaches dispatch.
use super::*;
use crate::state::game_panel::{device_values, live::refusal};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Failure {
    Bridge(Op),
    InvalidPage,
    InvalidValues,
    SaveRefused,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Settings,
    Resolve,
    Set,
    Status,
    Page,
    Apply,
    Receiver,
    Pick,
}
impl Op {
    pub fn name(self) -> &'static str {
        match self {
            Self::Settings => "settings.get",
            Self::Resolve => "settings.resolve",
            Self::Set => "settings.set",
            Self::Status => "status",
            Self::Page => "page.get",
            Self::Apply => "session.settings.apply",
            Self::Receiver => "receiver.status",
            Self::Pick => "app.pick-file",
        }
    }
    async fn call(self, args: Value) -> Result<Value, Failure> {
        let result = if self == Self::Settings {
            mygs_bridge::bridge::saved_settings().map_err(|_| json!({"code":"settings-read"}))
        } else {
            crate::bridge::call(self.name(), args).await
        };
        result.map_err(|e| {
            let code = e["code"]
                .as_str()
                .filter(|c| {
                    c.len() < 64
                        && c.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                })
                .unwrap_or("bridge-error");
            line("overlay", &format!("{} failed code={code}", self.name()));
            Failure::Bridge(self)
        })
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub game: String,
    pub generation: Value,
}
impl Session {
    pub fn parse(status: &Value) -> Option<Self> {
        let id = status["running_game_id"].as_str()?;
        (status["local_game_running"] == true && !id.is_empty()).then(|| Self {
            game: id.into(),
            generation: status["local_game_generation"].clone(),
        })
    }
    async fn values(&self) -> Result<Value, Failure> {
        let settings = Op::Settings.call(json!({})).await?;
        let mut result = Op::Resolve
            .call(json!({"gameId":self.game,"deviceValues":device_values(&settings["receiver"])}))
            .await?;
        if !result["values"].is_object() {
            return Err(Failure::InvalidValues);
        }
        Ok(result["values"].take())
    }
    pub async fn load(self) -> Result<Content, Failure> {
        let (mut reply, values) = tokio::try_join!(
            Op::Page.call(json!({"hostId":"local","game":self.game})),
            self.values()
        )?;
        let page = if reply["sections"].is_array() {
            reply
        } else {
            reply.get_mut("page").map(Value::take).unwrap_or_default()
        };
        if !page.is_object() {
            return Err(Failure::InvalidPage);
        }
        Ok(Content { page, values })
    }
}
pub async fn status() -> Result<Option<Session>, Failure> {
    Ok(Session::parse(
        &Op::Status.call(json!({"hostId":"local"})).await?,
    ))
}
pub async fn receiver(language: Language) -> String {
    let Ok(r) = Op::Receiver.call(json!({})).await else {
        return String::new();
    };
    resolution(language, &r)
}
pub fn resolution(language: Language, r: &Value) -> String {
    let size = |v: &Value| {
        let numbers = format!("{} × {}", v[0].as_u64()?, v[1].as_u64()?);
        Some(size(language, numbers))
    };
    let s = &r["resolution"];
    if r["running"] == true
        && let Some(stream) = size(&s["stream"])
    {
        return match size(&s["game"]) {
            Some(game) => {
                let sizes = [("game", &*game), ("stream", &*stream)];
                t_with(language, "overlay.sizes", &sizes)
            }
            None => t_with(language, "overlay.streamSize", &[("stream", &stream)]),
        };
    }
    String::new()
}
#[derive(Clone, Debug)]
pub struct Content {
    pub page: Value,
    pub values: Value,
}
impl Content {
    pub fn acknowledge(&mut self, reply: Value) -> Option<&'static str> {
        let mut ack = false;
        if let Some(applied) = reply["applied"].as_object() {
            for (k, v) in applied {
                ack = true;
                let entry = &mut self.values[k];
                if entry["source"].is_null() {
                    entry["source"] = json!("game_on_device")
                }
                entry["value"] = v.clone();
            }
        }
        if let Some(values) = reply["values"].as_object() {
            ack |= !values.is_empty();
            for section in self.page["sections"].as_array_mut().into_iter().flatten() {
                for item in section["items"].as_array_mut().into_iter().flatten() {
                    if let Some(v) = item["id"].as_str().and_then(|id| values.get(id)) {
                        item["value"] = v.clone()
                    }
                }
            }
        }
        (reply["ok"] != true).then(|| refusal(&reply, ack))
    }
}

#[derive(Clone, Debug)]
pub struct Write {
    pub op: Op,
    pub args: Value,
}
#[derive(Clone, Debug)]
pub enum Response {
    Applied(Value),
    Saved(Value),
    Picked(Value),
    Stale,
}
impl Write {
    pub async fn send(self, session: Session) -> Result<Response, Failure> {
        match self.op {
            Op::Apply => {
                if status().await?.as_ref() != Some(&session) {
                    return Ok(Response::Stale);
                }
                let reply = self.op.call(self.args).await?;
                if status().await?.as_ref() != Some(&session) {
                    return Ok(Response::Stale);
                }
                Ok(Response::Applied(reply))
            }
            Op::Set => {
                if self.op.call(self.args).await?["ok"] == false {
                    return Err(Failure::SaveRefused);
                }
                session.values().await.map(Response::Saved)
            }
            Op::Pick => Ok(Response::Picked(
                self.op.call(self.args).await?["path"].clone(),
            )),
            _ => Err(Failure::Bridge(self.op)),
        }
    }
}
