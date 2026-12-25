//! A game's compatibility reads: its settings, the shared default and the installed tools.
use super::*;
use crate::i18n::tr;
#[derive(Default)]
pub struct Environment {
    pub settings: Value,
    config: Value,
    pub(super) runners: Value,
    pub local: Value,
}
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Settings,
    Config,
    Runners,
}
type Call = (PanelThen, &'static str, Value);
impl Environment {
    pub fn reads(id: &str) -> Vec<Call> {
        vec![
            (
                PanelThen::Environment(Op::Settings),
                "compatibility.game.get",
                json!({"gameId":id}),
            ),
            (
                PanelThen::Environment(Op::Config),
                "compatibility.config.get",
                json!({}),
            ),
            (
                PanelThen::Environment(Op::Runners),
                "compatibility.runners",
                json!({}),
            ),
        ]
    }
    pub fn reply(&mut self, op: Op, value: Value) {
        match op {
            Op::Settings => self.settings = value,
            Op::Config => self.config = value,
            Op::Runners => self.runners = value,
        }
    }
    pub fn versions(&self) -> Vec<(Value, String)> {
        // Default follows Settings; any other choice pins one installed version.
        let mut choices = vec![(Value::Null, tr("Default").into())];
        if !self.config.is_object() {
            return choices;
        }
        for runner in self.runners["runners"].as_array().into_iter().flatten() {
            let (Some(path), Some(kind), Some(name)) = (
                runner["path"].as_str(),
                runner["kind"].as_str(),
                runner["name"].as_str(),
            ) else {
                continue;
            };
            let mut config = self.config.clone();
            config["defaultRunner"] = json!(kind);
            config["family"] = json!(runner["family"].as_str().unwrap_or(kind));
            config["version"] = json!(path);
            choices.push((config, name.to_owned()))
        }
        choices
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_game_follows_the_default_or_pins_one_installed_version() {
        let env = Environment {
            config: json!({"defaultRunner":"proton","family":"x","version":"/p"}),
            runners: json!({
                "families": [{"id":"one","name":"One"},{"id":"two","name":"Two"}],
                "runners": [{"path":"/p","kind":"proton","family":"one","name":"One 1"}],
            }),
            ..Default::default()
        };
        let choices = env.versions();
        let labels: Vec<_> = choices.iter().map(|c| c.1.as_str()).collect();
        assert_eq!(labels, ["Default", "One 1"]);
        assert!(choices[0].0.is_null());
        assert_eq!(choices[1].0["version"], "/p");
        assert_eq!(choices[1].0["family"], "one");
    }
}
