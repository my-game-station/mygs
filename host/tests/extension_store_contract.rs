//! `ExtensionStore`: the `Store` contract over the protocol 3 store-type test adapter, and what
//! a hanging, crashing or garbage-answering adapter does to it.
use mygs_extension::adapter::AdapterSpec;
use mygs_extension::manifest::Manifest;
use mygs_extension::supervisor::{Supervisor, Timeouts};
use mygs_host::host_daemon::extension_secrets::{ExtensionSecrets, MemorySecrets, SecretStore};
use mygs_host::host_daemon::extension_store::{ExtensionStore, StoreTimeouts};
use mygs_store_contract::testing::{ContractFixture, run_contract_suite};
use mygs_store_contract::{
    AccountState, ErrorCategory, InstallRequest, JobAction, Secret, SignInInput, SignInStep, Store,
    codes,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

mod support;
use support::library_fixture::store_adapter;

const ID: &str = "teststore";

fn manifest() -> Manifest {
    Manifest::parse(&format!(
        "id = \"{ID}\"\nname = \"Test store\"\nversion = \"1.0.0\"\nlicense = \"MIT\"\nprotocol = 3\n\
         roles = [\"store\"]\nadapter = \"bin/adapter\"\n[assets]\nicon = \"i.png\"\nlogo = \"l.png\"\n\
         badge = \"b.svg\"\n[install.release]\nasset = \"{ID}-{{version}}-{{arch}}.tar.zst\"\n\
         sha256_asset = \"{{asset}}.sha256\"\n"
    ))
    .unwrap()
}

/// A store over a fresh adapter whose data folder is `data`, with `mode` (if any).
fn store_in(
    rt: &tokio::runtime::Runtime,
    data: &Path,
    mode: Option<&str>,
    timeouts: StoreTimeouts,
    secrets: Arc<MemorySecrets>,
) -> ExtensionStore {
    fs::create_dir_all(data).unwrap();
    if let Some(mode) = mode {
        fs::write(data.join("mode"), mode).unwrap();
    }
    let spec = AdapterSpec {
        program: store_adapter().to_path_buf(),
        data_dir: data.to_path_buf(),
        manifest: manifest(),
    };
    let supervisor = Supervisor::new(
        spec,
        Timeouts {
            call: Duration::from_secs(5),
            library: Duration::from_secs(5),
            describe: Duration::from_secs(5),
            idle: Duration::ZERO,
            backoff: Duration::ZERO,
        },
        Arc::new(ExtensionSecrets::new(secrets)),
    );
    rt.block_on(ExtensionStore::connect(
        ID,
        "extension:".into(),
        Arc::new(supervisor),
        timeouts,
    ))
    .unwrap()
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Runtime::new().unwrap()
}

fn password() -> SignInInput {
    SignInInput::Password {
        username: "tester".into(),
        password: Secret::new("fixture-password"),
    }
}

fn code<T: std::fmt::Debug>(
    result: mygs_store_contract::StoreResult<T>,
) -> (ErrorCategory, String) {
    let e = result.expect_err("an error");
    (e.category, e.code)
}

#[test]
fn the_test_store_adapter_passes_the_store_contract() {
    let rt = runtime();
    let base = tempfile::tempdir().unwrap();
    let n = AtomicUsize::new(0);
    run_contract_suite(&|| {
        let dir = base
            .path()
            .join(n.fetch_add(1, Ordering::SeqCst).to_string());
        let store = store_in(
            &rt,
            &dir.join("data"),
            None,
            StoreTimeouts::default(),
            Arc::default(),
        );
        fs::create_dir_all(dir.join("games/beta")).unwrap();
        ContractFixture {
            store: Box::new(store),
            sign_in: vec![password()],
            // Jobs run in the host queue under the guardian (the daemon tests), not through
            // `Store::job_worker`.
            installable: None,
            launchable: Some("beta".into()),
            location: dir.join("library"),
            import_source: None,
            move_to: None,
        }
    });
}

#[test]
fn an_extension_store_account_never_says_waiting() {
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(
        &rt,
        &dir.path().join("data"),
        Some("waiting"),
        StoreTimeouts::default(),
        Arc::default(),
    );
    let account = store.account().unwrap();
    assert_eq!(account.state, AccountState::SignedOut);
    assert!(!account.waiting);
}

#[test]
fn a_hanging_adapter_times_out_with_a_typed_code_and_the_host_keeps_answering() {
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    let short = StoreTimeouts {
        account: Duration::from_millis(300),
        library: Duration::from_millis(300),
        plan: Duration::from_millis(300),
        sync: Duration::from_millis(300),
        call: Duration::from_millis(300),
    };
    let hung = store_in(
        &rt,
        &dir.path().join("hung"),
        Some("hang"),
        short,
        Arc::default(),
    );
    let well = store_in(
        &rt,
        &dir.path().join("well"),
        None,
        StoreTimeouts::default(),
        Arc::default(),
    );
    let started = Instant::now();
    assert_eq!(
        code(hung.account()),
        (
            ErrorCategory::Temporary,
            codes::EXTENSION_UNAVAILABLE.into()
        )
    );
    assert_eq!(
        code(hung.library()),
        (
            ErrorCategory::Temporary,
            codes::EXTENSION_UNAVAILABLE.into()
        )
    );
    assert_eq!(
        code(hung.sign_in_step(SignInInput::Start)),
        (
            ErrorCategory::Temporary,
            codes::EXTENSION_UNAVAILABLE.into()
        )
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "each call waits for its timeout only"
    );
    // Another store, and the hung store's own declarations, still answer.
    assert_eq!(well.library().unwrap().len(), 2);
    assert_eq!(hung.identity().name, "Test Store");
}

#[test]
fn a_crashing_adapter_fails_sign_in_typed_and_the_next_read_retries_once() {
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let store = store_in(
        &rt,
        &data,
        Some("crash"),
        StoreTimeouts::default(),
        Arc::default(),
    );
    // Sign-in is never retried: the crash is the answer.
    assert_eq!(
        code(store.sign_in_step(SignInInput::Start)),
        (
            ErrorCategory::Temporary,
            codes::EXTENSION_UNAVAILABLE.into()
        )
    );
    let starts = || {
        fs::read_to_string(data.join("starts"))
            .unwrap()
            .lines()
            .count()
    };
    assert_eq!(starts(), 1);
    // The next read crashes once more; the adapter is restarted and the read retried once.
    assert_eq!(store.account().unwrap().state, AccountState::SignedOut);
    assert!(data.join("crashed-read").exists());
    assert_eq!(starts(), 3);
}

#[test]
fn garbage_replies_are_refused_as_store_failed() {
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(
        &rt,
        &dir.path().join("data"),
        Some("garbage"),
        StoreTimeouts::default(),
        Arc::default(),
    );
    let failed = (ErrorCategory::Internal, codes::STORE_FAILED.to_string());
    assert_eq!(code(store.account()), failed);
    assert_eq!(code(store.library()), failed);
    assert_eq!(code(store.sign_in_step(SignInInput::Start)), failed);
    assert_eq!(code(store.route_facts("beta", &[])), failed);
    let request = InstallRequest {
        game: "alpha".into(),
        action: JobAction::Download,
        location: Some(dir.path().join("library")),
        languages: vec![],
        platform: None,
        source: None,
    };
    assert_eq!(code(store.plan_install(&request)), failed);
}

/// Every file under `root`, read as bytes.
fn files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(files(&path));
        } else {
            out.push(path);
        }
    }
    out
}

#[test]
fn sign_in_secrets_go_through_secret_set_not_files() {
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let secrets = Arc::new(MemorySecrets::default());
    let store = store_in(&rt, &data, None, StoreTimeouts::default(), secrets.clone());
    assert!(matches!(
        store.sign_in_step(SignInInput::Start).unwrap(),
        SignInStep::Password { .. }
    ));
    match store.sign_in_step(password()).unwrap() {
        SignInStep::Done { account } => assert_eq!(account.state, AccountState::Connected),
        other => panic!("sign-in did not finish: {other:?}"),
    }
    let attributes: Vec<String> = ["app", "mygs", "extension", ID, "key", "token"]
        .map(String::from)
        .into();
    assert_eq!(
        secrets.find(&attributes).unwrap().as_deref(),
        Some("fixture-token-0f3a9c")
    );
    for file in files(dir.path()) {
        let bytes = fs::read(&file).unwrap();
        assert!(
            !String::from_utf8_lossy(&bytes).contains("fixture-token-0f3a9c"),
            "{} holds the token",
            file.display()
        );
    }
    store.sign_out().unwrap();
    assert_eq!(secrets.find(&attributes).unwrap(), None);
}

fn launch(game: &str, route: &str) -> mygs_store_contract::LaunchRequest {
    mygs_store_contract::LaunchRequest {
        game: game.into(),
        route: route.into(),
        offline: false,
        runtime_retry: None,
    }
}

#[test]
fn a_declared_store_readiness_is_asked() {
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(
        &rt,
        &dir.path().join("data"),
        None,
        StoreTimeouts::default(),
        Arc::default(),
    );
    let readiness = store.readiness(&launch("beta", "default")).unwrap();
    assert_eq!(readiness.checks[0].message, "Checked by the test store");
    assert!(readiness.ready());
    assert!(
        !store
            .readiness(&launch("alpha", "default"))
            .unwrap()
            .ready()
    );
}

#[test]
fn an_adapter_without_route_facts_or_readiness_gets_empty_facts_and_is_ready() {
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("fixture.json"), r#"{"features": []}"#).unwrap();
    let store = store_in(&rt, &data, None, StoreTimeouts::default(), Arc::default());
    let facts = store.route_facts("beta", &[]).unwrap();
    assert_eq!(facts.game, "beta");
    assert!(facts.routes.is_empty());
    let readiness = store.readiness(&launch("beta", "default")).unwrap();
    assert_eq!(readiness.route, "default");
    assert!(readiness.ready() && readiness.checks.is_empty());
    let recipe = store.recipe(&launch("beta", "default")).unwrap();
    assert!(recipe.executable.ends_with("games/beta/run.sh"));
    // The adapter still answers for its games: an unknown one is refused.
    assert_eq!(
        code(store.recipe(&launch("nope", "default"))).1,
        codes::GAME_UNKNOWN
    );
}
