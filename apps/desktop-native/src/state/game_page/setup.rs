//! The local launch check owns the plan. Cancelling stops polling, leaving host jobs intact.
use super::*;
use crate::i18n::tr;
#[derive(Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Confirm,
    Running,
    SignIn,
    Checking,
}
#[derive(Debug, Default)]
pub struct Setup {
    pub id: String,
    pub phase: Phase,
    pub steps: Vec<Value>,
    pub index: usize,
    pub progress: Option<f64>,
    pub error: Option<String>,
    pub generation: u64,
    job: Option<String>,
    first: bool,
    update: bool,
}
pub fn line(step: &Value) -> String {
    let label = step["label"].as_str().unwrap_or_default();
    match step["size"].as_f64().filter(|n| *n > 0.) {
        Some(size) => format!(
            "{label} · {}",
            crate::state::game_panel::format_bytes(size).replace(".0 ", " ")
        ),
        None => label.into(),
    }
}
impl Setup {
    pub fn check(&mut self, id: &str, reply: &Value) {
        let steps = &reply["setup"]["steps"];
        let runnable = reply["setup"]["actionable"] == true;
        self.cancel();
        self.id = id.into();
        self.steps = if runnable {
            steps.as_array().cloned().unwrap_or_default()
        } else {
            vec![]
        };
        self.first = reply["first_setup"] == true;
        self.update = reply["update"] == true;
        self.error = None;
    }
    pub fn runnable(&self, game: &Game) -> bool {
        game.host_id == "local" && self.id == game.id && !game.running() && !self.steps.is_empty()
    }
    pub fn label(&self, game: &Game, word: &'static str) -> &'static str {
        if game.host_id != "local" || self.id != game.id || game.running() {
            return word;
        }
        if self.first || self.runnable(game) {
            tr("Set up and play")
        } else if self.update {
            tr("Update and play")
        } else {
            word
        }
    }
    pub fn active(&self) -> bool {
        matches!(self.phase, Phase::Running | Phase::SignIn | Phase::Checking)
    }
    pub fn cancel(&mut self) {
        self.generation += 1;
        self.phase = Phase::Idle;
        self.job = None;
        self.index = 0;
        self.progress = None;
    }
    pub fn current(&self) -> Option<&Value> {
        self.steps.get(self.index)
    }
    pub fn advance(&mut self) {
        self.index += 1;
        self.job = None;
        self.progress = None;
    }
    pub fn payload(&self) -> Option<Value> {
        let step = self.current()?;
        if self.phase != Phase::Running
            || !matches!(step["kind"].as_str(), Some("support" | "add_store"))
        {
            return None;
        }
        let mut args = json!({"hostId":"local","store":step["store"],"kind":step["kind"]});
        if let Some(id) = &self.job {
            args["job"] = json!(id)
        }
        Some(args)
    }
    pub fn failed(&mut self, error: &Value) {
        self.cancel();
        self.error = Some(Failure::from_error(error).message);
    }
    pub fn polled(&mut self, reply: &Value) {
        if reply["done"] == true {
            self.advance();
            return;
        }
        if let Some(id) = reply["job"].as_str() {
            self.job = Some(id.into())
        }
        self.progress = reply["progress"].as_f64();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn game() -> Game {
        Game {
            host_id: "local".into(),
            id: "g".into(),
            title: "G".into(),
            raw: Value::Null,
            online: true,
            source: "local".into(),
        }
    }
    #[test]
    fn actionable_nonempty_plan_or_first_scripts_change_the_word() {
        let g = game();
        let mut s = Setup::default();
        for setup in [
            Value::Null,
            json!({"actionable":false,"steps":[{}]}),
            json!({"actionable":true,"steps":[]}),
        ] {
            s.check("g", &json!({"setup":setup}));
            assert_eq!(s.label(&g, "Play"), "Play");
        }
        s.check("g", &json!({"first_setup":true}));
        assert_eq!(s.label(&g, "Play"), "Set up and play");
        assert!(!s.runnable(&g));
        s.check("g", &json!({"update":true}));
        assert_eq!(s.label(&g, "Play"), "Update and play");
        assert_eq!(
            line(&json!({"label":"Set up support","size":1024})),
            "Set up support · 1 KB"
        );
    }
    #[test]
    fn steps_keep_the_job_between_polls_and_never_send_sign_in_as_a_job() {
        let mut s = Setup::default();
        s.check("g",&json!({"setup":{"actionable":true,"steps":[{"kind":"support","store":"a"},{"kind":"sign_in","store":"a"}]}}));
        assert!(s.runnable(&game()));
        s.phase = Phase::Running;
        assert_eq!(
            s.payload(),
            Some(json!({"hostId":"local","store":"a","kind":"support"}))
        );
        s.polled(&json!({"job":"j","progress":0.25}));
        s.polled(&json!({"progress":0.8}));
        assert_eq!(s.payload().unwrap()["job"], "j");
        assert_eq!(s.progress, Some(0.8));
        s.polled(&json!({"done":true}));
        assert_eq!(s.index, 1);
        assert_eq!(s.payload(), None);
        s.cancel();
        assert!(!s.active());
        assert_eq!(s.progress, None)
    }
}
