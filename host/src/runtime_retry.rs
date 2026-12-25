//! Safe facts captured from an already resolved recipe, before the attempt starts.
use mygs_runners::{CompatibilityConfig, Runner, RunnerBinding, installed_runner_id};
use serde::Serialize;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RuntimeVersion {
    id: String,
    name: String,
    version: String,
    family: String,
}
impl RuntimeVersion {
    fn from_runner(runner: &Runner) -> Self {
        Self {
            id: installed_runner_id(runner),
            name: label(&runner.name),
            version: label(&runner.version),
            family: label(&runner.family),
        }
    }
}
fn label(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect()
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Attempt {
    game_id: String,
    failed: RuntimeVersion,
    alternative: Option<RuntimeVersion>,
    observed_failure: &'static str,
}
impl Attempt {
    pub(super) fn capture(game: &mss_session::Game) -> Option<Self> {
        let root = CompatibilityConfig::root_from_home().ok()?;
        let settings = mygs_runners::game_settings(&root, &game.id).ok()?;
        let config = settings.effective_runtime(&root).ok()?;
        let catalogue = config.catalogue().ok()?;
        Self::from_catalogue(game, &catalogue)
    }

    fn from_catalogue(game: &mss_session::Game, catalogue: &[Runner]) -> Option<Self> {
        let binding = game
            .env
            .get("MYGS_RUNNER_BINDING")
            .and_then(|value| serde_json::from_str::<RunnerBinding>(value).ok());
        let path = binding
            .as_ref()
            .map(|binding| &binding.path)
            .unwrap_or(&game.executable);
        let failed = catalogue.iter().find(|runner| runner.path == *path)?;
        let alternative = catalogue
            .iter()
            .filter(|runner| {
                runner.path != failed.path
                    && runner.kind == failed.kind
                    && runner.family == failed.family
            })
            .max_by(|a, b| {
                mygs_runners::version_key(&a.version)
                    .cmp(&mygs_runners::version_key(&b.version))
                    .then_with(|| a.path.cmp(&b.path))
            })
            .map(RuntimeVersion::from_runner);
        Some(Self {
            game_id: game.id.clone(),
            failed: RuntimeVersion::from_runner(failed),
            alternative,
            observed_failure: "process-exit",
        })
    }

    pub(super) fn annotate(mut self, error: anyhow::Error) -> anyhow::Error {
        // Cloud/authentication/preparation failures do not justify a version suggestion.
        let Some(kind) = error
            .chain()
            .find_map(|cause| match cause.to_string().as_str() {
                "owned game exited unsuccessfully" => Some("process-exit"),
                "launch owned game child" => Some("process-start"),
                _ => None,
            })
        else {
            return error;
        };
        // A compositor may supervise the runtime. This is the observed launch
        // process outcome, not proof that Wine/Proton or the game itself failed.
        self.observed_failure = kind;
        match serde_json::to_string(&self) {
            Ok(facts) => error.context(format!("runtime-attempt-failed:{facts}")),
            Err(_) => error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_version_comes_from_the_attempt_binding_not_the_saved_default() {
        let runner = |name: &str| Runner {
            name: name.into(),
            path: format!("/fixture/{name}/proton").into(),
            kind: mygs_runners::RunnerKind::Proton,
            family: "ge-proton".into(),
            version: name.into(),
            managed: false,
            id: None,
        };
        let original = runner("GE-Proton10-1");
        let attempted = runner("GE-Proton10-2");
        let binding = RunnerBinding {
            id: attempted.path.to_string_lossy().into(),
            path: attempted.path.clone(),
            kind: attempted.kind,
            family: attempted.family.clone(),
            version: attempted.version.clone(),
        };
        let game = mss_session::Game {
            id: "ab".repeat(32),
            name: "Fixture".into(),
            executable: "/fixture/umu-run".into(),
            args: vec![],
            cwd: None,
            env: [(
                "MYGS_RUNNER_BINDING".into(),
                serde_json::to_string(&binding).unwrap(),
            )]
            .into(),
            process_visibility: Default::default(),
        };
        let facts = Attempt::from_catalogue(&game, &[original.clone(), attempted.clone()]).unwrap();
        assert_eq!(facts.failed.id, installed_runner_id(&attempted));
        assert_eq!(facts.failed.version, attempted.version);
        assert_eq!(
            facts.alternative.unwrap().id,
            installed_runner_id(&original)
        );
        // The newest by number, not by text: 10-10 above 10-9 and 9-27.
        let newest = runner("GE-Proton10-10");
        let catalogue = [
            runner("GE-Proton9-27"),
            runner("GE-Proton10-9"),
            newest.clone(),
            attempted,
        ];
        let facts = Attempt::from_catalogue(&game, &catalogue).unwrap();
        assert_eq!(facts.alternative.unwrap().id, installed_runner_id(&newest));
    }

    #[test]
    fn facts_are_bounded_and_non_runtime_failures_do_not_offer_retry() {
        let attempt = Attempt {
            game_id: "ab".repeat(32),
            failed: RuntimeVersion {
                id: "installed-test".into(),
                name: label("GE\nProton"),
                version: label(&"v".repeat(300)),
                family: "ge-proton".into(),
            },
            alternative: None,
            observed_failure: "process-exit",
        };
        assert_eq!(attempt.failed.name, "GEProton");
        assert_eq!(attempt.failed.version.len(), 120);
        assert_eq!(
            attempt
                .clone()
                .annotate(anyhow::anyhow!("Cloud needs attention"))
                .to_string(),
            "Cloud needs attention"
        );
        let error = attempt.annotate(anyhow::anyhow!("owned game exited unsuccessfully"));
        let facts = error.to_string();
        assert!(facts.starts_with("runtime-attempt-failed:"));
        assert!(!facts.contains("path"));
    }
}
