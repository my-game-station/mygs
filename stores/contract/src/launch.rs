//! Launch: route facts, local readiness and the recipe for one route.
use crate::account::Secret;
use crate::error::ErrorCategory;
use crate::evidence::RouteEvidence;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Something known before launch that stops a route.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blocker {
    pub code: String,
    pub category: ErrorCategory,
    pub message: String,
}

/// One way to run a game. Routes are data: a store with two routes lists two.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    /// Stable within the store.
    pub id: String,
    pub label: String,
    pub blockers: Vec<Blocker>,
    pub evidence: RouteEvidence,
}

impl Route {
    pub fn available(&self) -> bool {
        self.blockers.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteFacts {
    pub game: String,
    #[serde(default)]
    pub build: Option<String>,
    pub routes: Vec<Route>,
    /// The route the store would pick without an owner choice.
    #[serde(default)]
    pub preferred: Option<String>,
}

/// What the host asks a store to launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchRequest {
    pub game: String,
    pub route: String,
    /// Launch without store contact. The host then skips Cloud; the store must not need the
    /// network for the recipe, and marks local progress newer itself (`played_offline`).
    #[serde(default)]
    pub offline: bool,
    /// The runner to retry this launch with after a runtime failure (the host's runtime
    /// retry), for this attempt only. `None` uses the game's own runtime settings.
    #[serde(default)]
    pub runtime_retry: Option<String>,
}

/// One local check: no network or store contact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadinessCheck {
    pub code: String,
    pub passed: bool,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Readiness {
    pub route: String,
    pub checks: Vec<ReadinessCheck>,
    /// One-time work the game's next launch on this route would still do, by stable name,
    /// which `Store::get_ready` can do ahead of time. Empty when nothing is pending.
    #[serde(default)]
    pub pending: Vec<String>,
}

impl Readiness {
    pub fn ready(&self) -> bool {
        self.checks.iter().all(|c| c.passed)
    }
}

/// One launch argument. A `Secret` argument carries a short-lived token (for example an
/// exchange token): `Debug` shows `Secret(..)` and it is never serialized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Argument {
    Plain(String),
    Secret(Secret),
}

/// The arguments of a launch recipe, in order. Only `command_line` returns secret values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchArguments(Vec<Argument>);

impl LaunchArguments {
    pub fn push(&mut self, argument: impl Into<String>) {
        self.0.push(Argument::Plain(argument.into()));
    }

    pub fn push_secret(&mut self, argument: impl Into<String>) {
        self.0.push(Argument::Secret(Secret::new(argument)));
    }

    /// The full command line, secrets included. Only the host's process start calls this,
    /// and it never logs the result.
    pub fn command_line(&self) -> Vec<String> {
        self.0
            .iter()
            .map(|argument| match argument {
                Argument::Plain(text) => text.clone(),
                Argument::Secret(secret) => secret.expose().to_owned(),
            })
            .collect()
    }

    /// The arguments without secret values, for logs and tests.
    pub fn plain(&self) -> impl Iterator<Item = &str> {
        self.0.iter().filter_map(|argument| match argument {
            Argument::Plain(text) => Some(text.as_str()),
            Argument::Secret(_) => None,
        })
    }

    pub fn contains(&self, argument: &str) -> bool {
        self.plain().any(|a| a == argument)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<Vec<String>> for LaunchArguments {
    fn from(arguments: Vec<String>) -> Self {
        Self(arguments.into_iter().map(Argument::Plain).collect())
    }
}

/// A store-owned step the host runs before the launch (for example a prerequisite
/// installer), under the launch progress with `label`. The host never reads `payload`: it
/// hands the step back to `Store::prepare`. The payload stays in the host's memory for that
/// one launch: it never goes to a client, a log or disk, because it can carry the launch
/// environment. `Debug` shows the label only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrepareStep {
    /// Plain words naming the step (for example the installer's name).
    pub label: String,
    pub payload: serde_json::Value,
}

impl std::fmt::Debug for PrepareStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrepareStep")
            .field("label", &self.label)
            .finish_non_exhaustive()
    }
}

/// How to start a game on one route. It can hold secrets (`arguments`, environment values),
/// so it is not serialized: the host builds the process from it in memory. `Debug` shows
/// environment keys only, never their values.
#[derive(Clone, PartialEq, Eq)]
pub struct LaunchRecipe {
    pub route: String,
    pub executable: PathBuf,
    pub arguments: LaunchArguments,
    pub environment: BTreeMap<String, String>,
    pub working_directory: Option<PathBuf>,
    pub compatibility_tool: Option<String>,
    /// Where the game keeps its progress (saves), for the progress record and Cloud.
    pub progress_location: Option<PathBuf>,
    /// Steps the host runs, in order, before the launch; empty when nothing is pending.
    pub prepare: Vec<PrepareStep>,
    /// The store fell back to (or was asked for) an offline launch. The store has already
    /// marked local progress newer in its Cloud records; the host skips Cloud.
    /// The mark is set when the recipe is built, so a launch that then fails can leave it.
    /// The worst case is one extra upload, or one extra Cloud prompt, at the next online
    /// launch; no progress is lost.
    pub played_offline: bool,
    /// The environment (Wine prefix) the game runs in; `None` for a native game. Cloud of a
    /// game with a prefix syncs before play.
    pub prefix: Option<PathBuf>,
}

impl std::fmt::Debug for LaunchRecipe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LaunchRecipe")
            .field("route", &self.route)
            .field("executable", &self.executable)
            .field("arguments", &self.arguments)
            .field("environment", &self.environment.keys().collect::<Vec<_>>())
            .field("working_directory", &self.working_directory)
            .field("compatibility_tool", &self.compatibility_tool)
            .field("progress_location", &self.progress_location)
            .field("prepare", &self.prepare)
            .field("played_offline", &self.played_offline)
            .field("prefix", &self.prefix)
            .finish()
    }
}
