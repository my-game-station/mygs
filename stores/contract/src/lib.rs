//! The store contract (ARCHITECTURE section 6). Each store source crate
//! implements `Store`; shared code talks to `Box<dyn Store>` only and never names a store.
//!
//! Every method is blocking, like today's store calls; the host runs them on blocking threads.
//! A capability the store does not declare answers `ErrorCategory::Unsupported`, never a fake
//! success. Stored credentials stay inside the store crate.
//!
//! Dependencies include the shared page vocabulary and settings registry.
//! `mygs-downloads` depends on this crate and re-exports `ErrorCategory`, so the chain is
//! `mygs-downloads -> mygs-store-contract -> mygs-library -> mygs-extension -> mss-session`.
//! None of those may depend on `mygs-downloads`; if one ever must, move `ErrorCategory` to a
//! leaf crate first.
pub mod account;
pub mod cloud;
pub mod codes;
pub mod content;
pub mod error;
pub mod evidence;
pub mod identity;
pub mod install;
pub mod launch;
pub mod library;
pub mod own_files;
pub mod protobuf;
pub mod steps;
pub mod testing;

pub use account::{
    Account, AccountState, CodeKind, Link, QrPayload, Secret, SignInInput, SignInMethod,
    SignInStep, WebNavigation,
};
pub use cloud::{CloudCapability, CloudChoice, CloudRequest, CloudSide, CloudState};
pub use content::{PinnedTool, StoreContent};
pub use error::{ErrorCategory, StoreError, StoreResult};
pub use evidence::{
    Evidence, EvidenceRecord, EvidenceStore, GameEvidence, GameRouteEvidence, LastRoute,
    LaunchFailure, RouteEvidence,
};
pub use identity::{Identity, canonical_platform, check_id, keep_valid_ids, known_scheme};
pub use install::{
    InstallPlan, InstallRequest, JobAction, JobInput, JobOutcome, JobProgress, JobWorker,
    LocationNeed, MoveTarget, PartialData, ProgressSink, StopSignal, measure_tree, move_target,
};
pub use launch::{
    Argument, Blocker, LaunchArguments, LaunchRecipe, LaunchRequest, PrepareStep, Readiness,
    ReadinessCheck, Route, RouteFacts,
};
pub use library::{
    Artwork, ControllerDevice, ControllerSupportLevel, Controllers, InstallOwner, InstallState,
    Installation, Platform, StoreGame,
};

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::Arc;

/// A store's stable id: 1 to 32 of `a-z`, `0-9` and `-`, starting with a letter.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct StoreId(String);

impl StoreId {
    pub fn new(id: impl Into<String>) -> StoreResult<Self> {
        let id = id.into();
        let valid = (1..=32).contains(&id.len())
            && id.starts_with(|c: char| c.is_ascii_lowercase())
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if valid {
            Ok(Self(id))
        } else {
            Err(StoreError::new(
                ErrorCategory::Internal,
                codes::STORE_ID_INVALID,
                "Store id is invalid",
            ))
        }
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for StoreId {
    type Error = StoreError;
    fn try_from(id: String) -> StoreResult<Self> {
        Self::new(id)
    }
}

impl From<StoreId> for String {
    fn from(id: StoreId) -> Self {
        id.0
    }
}

impl std::fmt::Display for StoreId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// How the store presents itself. `icon` is an asset reference the client resolves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreIdentity {
    pub id: StoreId,
    pub name: String,
    pub icon: String,
}

/// An optional part of the contract. Identity and library are required of every store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// Account state, sign-in and sign-out.
    Account,
    Download,
    Update,
    Verify,
    Repair,
    Move,
    Uninstall,
    Import,
    /// Choosing which installed copy launches (`select_installation`).
    Installations,
    /// Route facts, readiness and recipes.
    Launch,
}

impl Capability {
    pub const ALL: [Capability; 10] = [
        Capability::Account,
        Capability::Download,
        Capability::Update,
        Capability::Verify,
        Capability::Repair,
        Capability::Move,
        Capability::Uninstall,
        Capability::Import,
        Capability::Installations,
        Capability::Launch,
    ];

    pub fn word(self) -> &'static str {
        match self {
            Capability::Account => "accounts",
            Capability::Download => "downloads",
            Capability::Update => "updates",
            Capability::Verify => "verifying files",
            Capability::Repair => "repairs",
            Capability::Move => "moving installs",
            Capability::Uninstall => "uninstalling",
            Capability::Import => "importing games",
            Capability::Installations => "choosing an installation",
            Capability::Launch => "launching",
        }
    }
}

impl From<JobAction> for Capability {
    fn from(action: JobAction) -> Self {
        match action {
            JobAction::Download => Capability::Download,
            JobAction::Update => Capability::Update,
            JobAction::Verify => Capability::Verify,
            JobAction::Repair => Capability::Repair,
            JobAction::Move => Capability::Move,
            JobAction::Uninstall => Capability::Uninstall,
            JobAction::Import => Capability::Import,
        }
    }
}

/// What a store declares it does. The UI hides the rest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub supported: BTreeSet<Capability>,
    pub cloud: CloudCapability,
}

impl Capabilities {
    pub fn supports(&self, capability: Capability) -> bool {
        self.supported.contains(&capability)
    }

    /// `Ok` when declared, else the `Unsupported` error to return.
    pub fn require(&self, capability: Capability) -> StoreResult<()> {
        if self.supports(capability) {
            Ok(())
        } else {
            Err(StoreError::unsupported(capability))
        }
    }
}

/// Validate a store page in source form, with one ID namespace across its panels and menu.
pub fn sanitize_extras(
    game: Option<&str>,
    mut page: mygs_page::Description,
) -> anyhow::Result<(mygs_page::Description, Vec<String>)> {
    use anyhow::ensure;
    use mygs_page::validate::{PageKind, is_value, sanitize};
    use mygs_page::{Kind, Scope, Surface, Tab};

    if game.is_some() {
        return sanitize(page, PageKind::Game);
    }
    // A panel launch button is the store's launcher: it belongs to the extension page
    // (STANDARD 6.2), not the store page, so it and a panel it leaves empty are dropped here.
    page.sections.retain_mut(|section| {
        if section.surface != Surface::Panel || section.items.is_empty() {
            return true;
        }
        section
            .items
            .retain(|item| !matches!(item.kind, Kind::Button { launch: true, .. }));
        !section.items.is_empty()
    });
    for section in &mut page.sections {
        ensure!(
            section.tab.is_none() && matches!(section.surface, Surface::Panel | Surface::Menu),
            "store-wide pages have tabless panels and menus only"
        );
        for item in &section.items {
            ensure!(
                !is_value(&item.kind) || matches!(item.scope, Some(Scope::Device | Scope::Machine)),
                "store-wide values require device or machine scope"
            );
            ensure!(
                section.surface != Surface::Menu
                    || !matches!(item.kind, Kind::Button { launch: true, .. }),
                "store-wide menus cannot launch games"
            );
        }
        if section.surface == Surface::Panel {
            section.tab = Some(Tab::Source);
        }
    }

    let (mut page, warnings) = sanitize(page, PageKind::Game)?;
    for section in &mut page.sections {
        if section.surface == Surface::Panel {
            section.tab = None;
        }
    }
    Ok((page, warnings))
}

/// Builders for source-form store sections and items.
pub mod page {
    use mygs_library::settings_registry as registry;
    use mygs_page::{Choice, Item, Kind, Presentation, Scope, Section, Stop, Surface, Tab};
    use serde_json::Value;

    pub fn section(
        id: &str,
        surface: Surface,
        tab: Option<Tab>,
        title: Option<&str>,
        items: Vec<Item>,
    ) -> Section {
        Section {
            id: id.into(),
            surface,
            tab,
            title: title.map(str::to_owned),
            icon: None,
            translations: Default::default(),
            items,
            revision: String::new(),
        }
    }

    pub fn item(id: &str, label: &str, kind: Kind) -> Item {
        Item {
            id: id.into(),
            label: label.into(),
            help: None,
            icon: None,
            visible_if: None,
            disabled_reason: None,
            translations: Default::default(),
            scope: None,
            restart: None,
            default: Value::Null,
            value: Value::Null,
            from: None,
            remote: false,
            job_id: None,
            reach: None,
            locked: None,
            no_reset: false,
            advanced: false,
            facts: Vec::new(),
            kind,
        }
    }

    pub fn button(id: &str, label: &str, confirm: Option<&str>, launch: bool) -> Item {
        item(
            id,
            label,
            Kind::Button {
                confirm: confirm.map(str::to_owned),
                danger: false,
                job: false,
                launch,
            },
        )
    }

    pub fn info(id: &str, label: &str, text: &str) -> Item {
        item(
            id,
            label,
            Kind::Info {
                text: text.into(),
                copy: false,
            },
        )
    }

    /// Keep the registry's scope and storage key. A store provides its dynamic choices.
    pub fn setting(key: &str, game: bool, choices: Option<Vec<Choice>>) -> Option<Item> {
        let definition = registry::find(key)?;
        let scope = registry::ORDER.into_iter().find(|scope| {
            (game || !scope.per_game())
                && definition.stores.iter().any(|store| store.scope == *scope)
        })?;
        let nullable = definition.default.is_null();
        let max_len = definition.max_len.and_then(|n| n.try_into().ok());
        let kind = match definition.kind {
            registry::Kind::Switch => Kind::Switch,
            registry::Kind::Choice => {
                let options = match choices {
                    Some(choices) => choices,
                    None => definition
                        .values
                        .iter()
                        .map(|choice| {
                            Some(Choice {
                                value: choice.value.as_str()?.into(),
                                label: choice.label.clone(),
                                ..Default::default()
                            })
                        })
                        .collect::<Option<Vec<_>>>()?,
                };
                if options.is_empty() {
                    return None;
                }
                Kind::Choice {
                    options,
                    presentation: definition
                        .presentation
                        .map(|presentation| match presentation {
                            registry::Presentation::List => Presentation::List,
                            registry::Presentation::Stepper => Presentation::Stepper,
                            registry::Presentation::Segmented => Presentation::Segmented,
                        }),
                }
            }
            registry::Kind::Path => Kind::Path {
                pick: Default::default(),
                nullable,
                null_label: None,
            },
            registry::Kind::List => Kind::List {
                entry: Default::default(),
                max_items: definition.max_items.and_then(|n| n.try_into().ok()),
                max_len,
                pick: None,
            },
            registry::Kind::Number | registry::Kind::Stepper | registry::Kind::Port => {
                Kind::Number {
                    min: definition.range.as_ref().map(|range| range.min),
                    max: definition.range.as_ref().map(|range| range.max),
                    step: definition.range.as_ref().map(|range| range.step),
                    unit: definition.unit.clone(),
                    stops: definition
                        .steps
                        .iter()
                        .map(|&value| Stop { value, label: None })
                        .collect(),
                }
            }
            registry::Kind::Text => Kind::Text {
                max_len,
                format: None,
                nullable,
                null_label: None,
            },
            registry::Kind::Colour => Kind::Colour {
                nullable,
                null_label: None,
                palette: vec![],
            },
            registry::Kind::Unknown => return None,
        };
        let mut item = item(key, &definition.label, kind);
        item.help.clone_from(&definition.help);
        item.scope = Some(match scope {
            registry::Scope::GameOnDevice => Scope::GameOnDevice,
            registry::Scope::Device => Scope::Device,
            registry::Scope::Game => Scope::Game,
            registry::Scope::Host => Scope::Machine,
        });
        if mygs_page::value::holds(&item, &definition.default) {
            item.default.clone_from(&definition.default);
        }
        Some(item)
    }
}

/// One store. Object safe: the host keeps `Box<dyn Store>` / `Arc<dyn Store>`.
pub trait Store: Send + Sync {
    fn identity(&self) -> StoreIdentity;
    fn capabilities(&self) -> Capabilities;

    /// The account now. Signed out, it reads local state only and starts no process
    /// (helper, core or tool): the host asks it to decide whether the store's background
    /// work runs at all.
    fn account(&self) -> StoreResult<Account>;
    /// Feeds the owner's answer and returns the next step; `Done` ends sign-in.
    fn sign_in_step(&self, input: SignInInput) -> StoreResult<SignInStep>;
    /// Removes credentials and the store's saved logins. Signing out twice is not an error.
    fn sign_out(&self) -> StoreResult<()>;
    /// The host is stopping: end what a sign-in attempt holds open at the store (a device
    /// code's session), quickly. Stores that hold nothing keep this default.
    fn shutdown(&self) {}

    /// The games known now, without network contact. Signed out, it reads local files only
    /// and starts no process; it lists no owned games then, only installed ones.
    fn library(&self) -> StoreResult<Vec<StoreGame>>;
    /// Refreshes the library from the store.
    fn sync(&self) -> StoreResult<()>;

    fn plan_install(&self, request: &InstallRequest) -> StoreResult<InstallPlan>;
    fn job_worker(&self, action: JobAction) -> StoreResult<Arc<dyn JobWorker>>;
    /// The partial install data on disk, one entry per game, in every library folder the
    /// store can still write to. Games in `busy` are left out: the host has an
    /// unfinished job for them. Installed files are never reported. Stores that keep no
    /// partial data keep this default.
    fn partial_data(&self, busy: &BTreeSet<String>) -> StoreResult<Vec<PartialData>> {
        let _ = busy;
        Ok(Vec::new())
    }
    /// Removes what `partial_data` reports for `game`, as the cancel run without kept data
    /// does, and what the store remembers of the unfinished install. The data is renamed out
    /// of the way under the game's lock and deleted after the lock is released, so the call
    /// can stop at any file (`Swept::stopped`); the next call finishes it. A game with no
    /// partial data, or one whose installation is in use, removes nothing.
    fn discard_partial_data(
        &self,
        game: &str,
        stop: &dyn mygs_library::sweep::Stop,
    ) -> StoreResult<mygs_library::sweep::Swept> {
        let _ = (game, stop);
        Ok(mygs_library::sweep::Swept::default())
    }
    /// Chooses which installed copy launches; `None` lets the store pick again. Stores without
    /// `Capability::Installations` keep this default.
    fn select_installation(&self, game: &str, installation: Option<&str>) -> StoreResult<()> {
        let _ = (game, installation);
        Err(StoreError::unsupported(Capability::Installations))
    }

    /// Routes for the game now; the store reads `evidence` for the installed build.
    fn route_facts(&self, game: &str, evidence: &[EvidenceRecord]) -> StoreResult<RouteFacts>;
    /// Local checks only: no network or store contact.
    fn readiness(&self, request: &LaunchRequest) -> StoreResult<Readiness>;
    fn recipe(&self, request: &LaunchRequest) -> StoreResult<LaunchRecipe>;
    /// Runs one of the recipe's `prepare` steps before the launch. Stores that never list
    /// steps keep this default.
    ///
    /// The host runs it under its launch admission and the game's installation lease, as it
    /// runs the launch itself; taking those locks is the host's job, never the store's. The
    /// store ends the step's processes promptly once `stop` reports stopped (the host stops a
    /// launch or its preparation window runs out) and then answers `cancelled`.
    fn prepare(&self, game: &str, step: &PrepareStep, stop: &dyn StopSignal) -> StoreResult<()> {
        let _ = (game, step, stop);
        Err(StoreError::new(
            ErrorCategory::Unsupported,
            codes::UNSUPPORTED,
            "This store has no launch preparation",
        ))
    }

    /// Gets ready ahead of time, so a later action waits less. `None`: the account
    /// session is checked and renewed; `Ok` means it is usable now. `Some(game)`: where the
    /// store can, the next launch of that game no longer waits for the store's sign-in.
    /// It never syncs Cloud saves, which stays with the launch.
    ///
    /// The host calls it in the background: it never holds a launch back, a launch that
    /// arrives meanwhile must not fail because of it, and its failures are logged, never
    /// shown. The store ends promptly once `stop` reports stopped and answers `cancelled`.
    /// `Ok` means the game was prepared or has nothing to prepare. A game the store cannot
    /// prepare now answers `busy` or a temporary error, and the host asks again later.
    /// Stores with nothing to prepare keep this default. Signed out, it reads local state
    /// only and starts no process.
    fn get_ready(&self, game: Option<&str>, stop: &dyn StopSignal) -> StoreResult<()> {
        let _ = (game, stop);
        Ok(())
    }

    /// Whether `get_ready(Some(game))` would prepare something for the next launch of that
    /// game. The host keeps the last played game that answers `true` ready while it is idle.
    /// Local reads only. Stores with nothing to prepare keep this default.
    fn prepares(&self, game: &str) -> bool {
        let _ = game;
        false
    }

    /// The update the store's own client is applying to the game now, if any: what
    /// `plan_install(Update)` left to the client (`update-by-client`), read from the client's
    /// files without contacting it. Stores whose client never updates games keep this default.
    fn client_update(&self, game: &str) -> StoreResult<Option<JobProgress>> {
        let _ = game;
        Ok(None)
    }

    fn cloud(&self, game: &str, request: CloudRequest) -> StoreResult<CloudState>;

    /// Whether an upload `cloud` reports as done was confirmed by the store's servers. The
    /// player is told that the progress is uploaded only then. It says nothing about `Synced`
    /// alone, which may only mean that nothing is pending: it counts for a call that had
    /// something to upload (`State` was `LocalNewer`, or a conflict took this host's saves).
    fn confirms_uploads(&self) -> bool {
        false
    }

    /// Store-wide page (`game` None) or a game's page, in source form.
    fn extras(&self, game: Option<&str>) -> StoreResult<mygs_page::Description>;
    /// Run an item button with `{}`, or write a store-owned value with `{"value": v}`.
    /// The host writes registry values through the settings registry.
    fn extra_action(
        &self,
        game: Option<&str>,
        action: &str,
        input: serde_json::Value,
    ) -> StoreResult<serde_json::Value>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_ids_are_validated() {
        assert!(StoreId::new("test").is_ok());
        assert!(StoreId::new("my-store2").is_ok());
        for bad in ["", "Test", "1abc", "a b", "a_b", &"a".repeat(33)] {
            assert!(StoreId::new(bad).is_err(), "{bad}");
        }
        assert!(serde_json::from_str::<StoreId>("\"Bad\"").is_err());
        let id: StoreId = serde_json::from_str("\"test\"").unwrap();
        assert_eq!(id.as_str(), "test");
    }

    #[test]
    fn job_actions_map_to_their_capability() {
        for action in JobAction::ALL {
            let capability = Capability::from(action);
            assert_eq!(
                serde_json::to_value(action).unwrap(),
                serde_json::to_value(capability).unwrap()
            );
        }
    }
}
