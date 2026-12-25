use mygs_store_contract::testing::{
    ContractFixture, TEST_NOTICE_VERSION, TestStore, run_contract_suite,
};
use mygs_store_contract::*;
use std::sync::Arc;

#[test]
fn test_store_passes_the_contract() {
    run_contract_suite(&TestStore::fixture);
}

#[test]
fn stores_are_object_safe_and_shareable() {
    fn shareable<T: Send + Sync + ?Sized>(_: &T) {}
    let boxed: Box<dyn Store> = Box::new(TestStore::new());
    shareable(&*boxed);
    let shared: Arc<dyn Store> = Arc::from(boxed);
    let worker: Arc<dyn JobWorker> = shared.job_worker(JobAction::Download).unwrap();
    shareable(&*worker);
}

#[test]
fn test_store_declares_repair_and_move() {
    let declared = TestStore::new().capabilities();
    assert!(declared.supports(Capability::Repair) && declared.supports(Capability::Move));
}

/// Forwards every method to the inner store; `fake_move` stops declaring `Move` and still
/// hands out its worker, and `installations` false drops that capability and keeps the trait's
/// default `select_installation`.
struct Wrapped {
    inner: Box<dyn Store>,
    fake_move: bool,
    installations: bool,
    /// Answers an unknown extra action with `action-unknown` as a Conflict.
    miscoded: bool,
}

impl Store for Wrapped {
    fn identity(&self) -> StoreIdentity {
        self.inner.identity()
    }
    fn capabilities(&self) -> Capabilities {
        let mut declared = self.inner.capabilities();
        if self.fake_move {
            declared.supported.remove(&Capability::Move);
        }
        if !self.installations {
            declared.supported.remove(&Capability::Installations);
        }
        declared
    }
    fn account(&self) -> StoreResult<Account> {
        self.inner.account()
    }
    fn sign_in_step(&self, input: SignInInput) -> StoreResult<SignInStep> {
        self.inner.sign_in_step(input)
    }
    fn sign_out(&self) -> StoreResult<()> {
        self.inner.sign_out()
    }
    fn library(&self) -> StoreResult<Vec<StoreGame>> {
        self.inner.library()
    }
    fn sync(&self) -> StoreResult<()> {
        self.inner.sync()
    }
    fn plan_install(&self, request: &InstallRequest) -> StoreResult<InstallPlan> {
        self.inner.plan_install(request)
    }
    fn job_worker(&self, action: JobAction) -> StoreResult<Arc<dyn JobWorker>> {
        self.inner.job_worker(action)
    }
    fn partial_data(
        &self,
        busy: &std::collections::BTreeSet<String>,
    ) -> StoreResult<Vec<PartialData>> {
        self.inner.partial_data(busy)
    }
    fn discard_partial_data(
        &self,
        game: &str,
        stop: &dyn mygs_library::sweep::Stop,
    ) -> StoreResult<mygs_library::sweep::Swept> {
        self.inner.discard_partial_data(game, stop)
    }
    fn route_facts(&self, game: &str, evidence: &[EvidenceRecord]) -> StoreResult<RouteFacts> {
        self.inner.route_facts(game, evidence)
    }
    fn readiness(&self, request: &LaunchRequest) -> StoreResult<Readiness> {
        self.inner.readiness(request)
    }
    fn recipe(&self, request: &LaunchRequest) -> StoreResult<LaunchRecipe> {
        self.inner.recipe(request)
    }
    fn cloud(&self, game: &str, request: CloudRequest) -> StoreResult<CloudState> {
        self.inner.cloud(game, request)
    }
    fn extras(&self, game: Option<&str>) -> StoreResult<mygs_page::Description> {
        self.inner.extras(game)
    }
    fn extra_action(
        &self,
        game: Option<&str>,
        action: &str,
        input: serde_json::Value,
    ) -> StoreResult<serde_json::Value> {
        self.inner
            .extra_action(game, action, input)
            .map_err(|error| match self.miscoded {
                true => StoreError {
                    category: ErrorCategory::Conflict,
                    ..error
                },
                false => error,
            })
    }
}

fn wrapped(fake_move: bool, installations: bool) -> ContractFixture {
    let fixture = TestStore::fixture();
    ContractFixture {
        store: Box::new(Wrapped {
            inner: fixture.store,
            fake_move,
            installations,
            miscoded: false,
        }),
        ..fixture
    }
}

#[test]
#[should_panic(expected = "extra_action: action-unknown is Conflict, documented as Unsupported")]
fn the_suite_rejects_a_code_with_another_category() {
    run_contract_suite(&|| {
        let fixture = TestStore::fixture();
        ContractFixture {
            store: Box::new(Wrapped {
                inner: fixture.store,
                fake_move: false,
                installations: true,
                miscoded: true,
            }),
            ..fixture
        }
    });
}

#[test]
fn secret_arguments_stay_out_of_debug_and_reach_the_command_line() {
    let mut arguments = LaunchArguments::from(vec!["-epicapp=game".to_string()]);
    arguments.push_secret("-AUTH_PASSWORD=live-exchange-token");
    arguments.push("--offline");
    let shown = format!("{arguments:?}");
    assert!(!shown.contains("live-exchange-token"), "{shown}");
    assert!(shown.contains("-epicapp=game"), "{shown}");
    assert_eq!(
        arguments.command_line(),
        [
            "-epicapp=game",
            "-AUTH_PASSWORD=live-exchange-token",
            "--offline"
        ]
    );
    assert_eq!(
        arguments.plain().collect::<Vec<_>>(),
        ["-epicapp=game", "--offline"]
    );
    let step = PrepareStep {
        label: "DirectX".into(),
        payload: serde_json::json!({"env": {"TOKEN": "launch-env-secret"}}),
    };
    let shown = format!("{step:?}");
    assert!(
        shown.contains("DirectX") && !shown.contains("launch-env-secret"),
        "{shown}"
    );
}

#[test]
fn recipes_show_environment_keys_but_never_values() {
    let mut arguments = LaunchArguments::default();
    arguments.push_secret("live-exchange-token");
    let recipe = LaunchRecipe {
        route: "direct".into(),
        executable: "/game/run".into(),
        arguments,
        environment: [("SESSION_TOKEN".to_string(), "env-secret-value".to_string())].into(),
        working_directory: None,
        compatibility_tool: None,
        progress_location: None,
        prepare: vec![PrepareStep {
            label: "DirectX".into(),
            payload: serde_json::json!({"env": {"KEY": "payload-secret"}}),
        }],
        played_offline: false,
        prefix: None,
    };
    let shown = format!("{recipe:?}");
    assert!(
        shown.contains("SESSION_TOKEN") && shown.contains("DirectX"),
        "{shown}"
    );
    for secret in ["env-secret-value", "live-exchange-token", "payload-secret"] {
        assert!(!shown.contains(secret), "{shown}");
    }
}

#[test]
fn launch_requests_without_a_runtime_retry_still_parse() {
    let request: LaunchRequest =
        serde_json::from_value(serde_json::json!({"game": "beta", "route": "direct"})).unwrap();
    assert_eq!(request.runtime_retry, None);
    assert!(!request.offline);
}

#[test]
fn stores_without_preparation_refuse_a_step() {
    let step = PrepareStep {
        label: "Step".into(),
        payload: serde_json::Value::Null,
    };
    let error = TestStore::new()
        .prepare(
            "beta",
            &step,
            &mygs_store_contract::testing::StopSwitch::default(),
        )
        .unwrap_err();
    assert_eq!(
        (error.category, error.code.as_str()),
        (ErrorCategory::Unsupported, codes::UNSUPPORTED)
    );
}

#[test]
#[should_panic(expected = "job_worker(Move) must return Unsupported")]
fn the_suite_rejects_a_faked_capability() {
    run_contract_suite(&|| wrapped(true, true));
}

#[test]
fn a_store_without_installations_keeps_the_unsupported_default() {
    run_contract_suite(&|| wrapped(false, false));
    let store = wrapped(false, false).store;
    let error = store.select_installation("beta", None).unwrap_err();
    assert_eq!(error.category, ErrorCategory::Unsupported);
}

#[test]
fn qr_sign_in_waits_for_a_confirmation() {
    let store = TestStore::new();
    let step = store.sign_in_step(SignInInput::Start).unwrap();
    assert!(
        matches!(step, SignInStep::Notice { ref version, .. } if version == TEST_NOTICE_VERSION)
    );
    let wrong = store
        .sign_in_step(SignInInput::Accept {
            version: "0".into(),
        })
        .unwrap_err();
    assert_eq!(wrong.category, ErrorCategory::Conflict);
    let step = store
        .sign_in_step(SignInInput::Accept {
            version: TEST_NOTICE_VERSION.into(),
        })
        .unwrap();
    assert_eq!(
        step,
        SignInStep::Choose {
            methods: vec![SignInMethod::Qr, SignInMethod::Password]
        }
    );
    let step = store
        .sign_in_step(SignInInput::Choose {
            method: SignInMethod::Qr,
        })
        .unwrap();
    assert_eq!(step.kind(), "qr");
    let step = store.sign_in_step(SignInInput::Continue).unwrap();
    assert_eq!(step.kind(), "waiting");
    assert_eq!(store.account().unwrap().state, AccountState::SignedOut);
    let step = store.sign_in_step(SignInInput::Continue).unwrap();
    assert!(
        matches!(step, SignInStep::Done { ref account } if account.state == AccountState::Connected)
    );
    store.sign_out().unwrap();
    // The notice is accepted once per version.
    let step = store.sign_in_step(SignInInput::Start).unwrap();
    assert_eq!(step.kind(), "choose");
}

#[test]
fn cloud_conflicts_name_the_other_account_and_resolve() {
    let store = TestStore::new();
    let conflict = CloudState::Conflict {
        local: CloudSide {
            modified: Some(10),
            device: Some("host".into()),
            bytes: Some(5),
        },
        remote: CloudSide {
            modified: Some(20),
            device: None,
            bytes: Some(6),
        },
        other_account: Some("second".into()),
    };
    store.set_cloud("beta", conflict.clone());
    assert_eq!(
        store
            .cloud("beta", CloudRequest::DownloadBeforeLaunch)
            .unwrap(),
        conflict
    );
    let json = serde_json::to_value(&conflict).unwrap();
    assert_eq!(json["other_account"], "second");
    let resolved = store
        .cloud("beta", CloudRequest::Resolve(CloudChoice::Remote))
        .unwrap();
    assert!(matches!(resolved, CloudState::Synced { .. }));
    assert_eq!(
        serde_json::to_value(CloudRequest::Resolve(CloudChoice::Local)).unwrap(),
        serde_json::json!({"resolve": "local"})
    );
}

#[test]
fn offline_recipes_and_selected_installations_reach_the_recipe() {
    let store = TestStore::new();
    let request = LaunchRequest {
        game: "beta".into(),
        route: "direct".into(),
        offline: true,
        runtime_retry: None,
    };
    let recipe = store.recipe(&request).unwrap();
    assert!(recipe.arguments.contains("--offline"));
    assert!(recipe.played_offline);
    store.select_installation("beta", Some("client")).unwrap();
    let recipe = store.recipe(&request).unwrap();
    assert!(recipe.executable.starts_with("/test-library/client"));
}

#[test]
fn import_and_platform_choice_are_planned() {
    let store = TestStore::new();
    let mut request = InstallRequest {
        game: "alpha".into(),
        action: JobAction::Import,
        location: None,
        languages: vec![],
        platform: Some(Platform::Windows),
        source: Some("/test-import/alpha".into()),
    };
    let plan = store.plan_install(&request).unwrap();
    assert_eq!(plan.payload["platform"], "windows");
    request.platform = Some(Platform::Macos);
    assert_eq!(
        store.plan_install(&request).unwrap_err().category,
        ErrorCategory::Conflict
    );
}

#[test]
fn choose_switches_the_method_mid_flow() {
    let store = TestStore::new();
    store.sign_in_step(SignInInput::Start).unwrap();
    store
        .sign_in_step(SignInInput::Accept {
            version: TEST_NOTICE_VERSION.into(),
        })
        .unwrap();
    let step = store
        .sign_in_step(SignInInput::Choose {
            method: SignInMethod::Password,
        })
        .unwrap();
    assert_eq!(step.kind(), "password");
    let step = store
        .sign_in_step(SignInInput::Choose {
            method: SignInMethod::Qr,
        })
        .unwrap();
    assert_eq!(step.kind(), "qr");
    let step = store
        .sign_in_step(SignInInput::Choose {
            method: SignInMethod::Password,
        })
        .unwrap();
    assert_eq!(step.kind(), "password");
}

#[test]
fn games_without_platforms_still_parse() {
    let game: StoreGame = serde_json::from_value(serde_json::json!({
        "id": "alpha", "title": "Alpha", "artwork": {}, "platform": "linux",
        "install": "not_installed"
    }))
    .unwrap();
    assert!(game.platforms.is_empty());
}

#[test]
fn store_page_validation_keeps_menu_and_tabless_panel_and_rejects_game_scope() {
    use mygs_page::{Description, Scope};
    use serde_json::json;

    let page: Description = serde_json::from_value(json!({"sections": [
        {"id":"test.options","surface":"panel","title":"Options","items":[
            {"id":"test.enabled","label":"Enabled","kind":"switch","scope":"machine","default":true}
        ]},
        {"id":"test.menu","surface":"menu","items":[
            {"id":"test.clear","label":"Clear","kind":"button",
             "visible_if":{"key":"test.enabled","equals":true}}
        ]}
    ]}))
    .unwrap();
    let (sanitized, warnings) = sanitize_extras(None, page.clone()).unwrap();
    let mut settled = page.clone();
    mygs_page::reach::settle(&mut settled);
    assert_eq!(sanitized, settled);
    assert!(warnings.is_empty(), "{warnings:?}");

    let mut game_scope = page.clone();
    game_scope.sections[0].items[0].scope = Some(Scope::Game);
    assert!(sanitize_extras(None, game_scope).is_err());

    let mut duplicate = page.clone();
    duplicate.sections[1].items[0].id = "test.enabled".into();
    assert!(sanitize_extras(None, duplicate).is_err());

    // The store's launcher button belongs to the extension page: the store page drops it.
    let mut launcher = page.clone();
    launcher.sections[0].items.push(
        serde_json::from_value(
            json!({"id": "test.open", "label": "Open", "kind": "button", "launch": true}),
        )
        .unwrap(),
    );
    let (sanitized, warnings) = sanitize_extras(None, launcher).unwrap();
    assert_eq!(sanitized, settled);
    assert!(warnings.is_empty(), "{warnings:?}");

    let mut launch = page;
    let mygs_page::Kind::Button {
        launch: enabled, ..
    } = &mut launch.sections[1].items[0].kind
    else {
        unreachable!()
    };
    *enabled = true;
    assert!(sanitize_extras(None, launch).is_err());
}
