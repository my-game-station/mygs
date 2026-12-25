//! Player settings per playing device: what a launch hands the adapter.
use mygs_host::feature::TrustedClient;
use mygs_host::host_library::{HostLibrary, InProcessLibrary, PageOf, PageWrite, Viewer};
use mygs_host::resolver::{InProcessResolver, LaunchRequest, LaunchResolver};
use mygs_host::{AspectMode, CaptureMethod, StreamTarget};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;

mod support;
use support::library_fixture::*;

const OWNER: &str = "11111111-2222-4333-8444-555555555555";
const PHONE: &str = "0f0e0d0c-0b0a-4908-8706-050403020100";

fn client(id: &str) -> TrustedClient {
    TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: id.into(),
        name: "Device".into(),
    }
}

struct Rig {
    f: Fixture,
    library: InProcessLibrary,
    resolver: InProcessResolver,
}

fn rig() -> Rig {
    let f = fixture();
    let library = InProcessLibrary::new(HostLibrary::new(f.inputs.clone(), timeouts()));
    let resolver = InProcessResolver {
        library: library.clone(),
        clients: f.base.join("clients"),
        local_owner: Some(OWNER.into()),
    };
    Rig {
        f,
        library,
        resolver,
    }
}

impl Rig {
    /// The owner saves values of an extension page section from the host's own app.
    async fn owner_save(&self, section: &str, values: Value) {
        let owner = Viewer {
            client: OWNER,
            paired: false,
        };
        self.save(owner, section, values).await;
    }

    /// A paired device saves values of an extension page section for itself.
    async fn paired_save(&self, device: &str, section: &str, values: Value) {
        let viewer = Viewer {
            client: device,
            paired: true,
        };
        self.save(viewer, section, values).await;
    }

    async fn save(&self, owner: Viewer<'_>, section: &str, values: Value) {
        let clients = self.f.base.join("clients");
        let page = self
            .library
            .page(PageOf::Extension("testemu"), owner, &clients)
            .await
            .unwrap();
        let section = page.sections.iter().find(|s| s.id == section).unwrap();
        let values: BTreeMap<String, Value> =
            values.as_object().unwrap().clone().into_iter().collect();
        self.library
            .page_set(
                PageOf::Extension("testemu"),
                owner,
                &clients,
                PageWrite {
                    section: section.id.clone(),
                    revision: section.revision.clone(),
                    values,
                },
                None,
            )
            .await
            .unwrap();
    }

    /// The adapter's machine values.
    async fn machine(&self) -> Value {
        self.library
            .call_extension("testemu", "values.get", json!({"scope": "machine"}))
            .await
            .unwrap()["values"]
            .clone()
    }

    /// The `launch.plan` params the adapter was handed by the last launch.
    async fn launch(&self, device: &str, local: bool, per_game: Option<Value>) -> Value {
        let id = ext_id("a");
        if let Some(settings) = per_game {
            put(
                &self.f.base,
                &format!("clients/{device}/games/{id}.json"),
                json!({"version": 1, "settings": settings})
                    .to_string()
                    .as_bytes(),
            );
        }
        let c = client(device);
        let target = StreamTarget {
            quality: None,
            aspect: Some(AspectMode::Fill),
            fullscreen: None,
            hide_cursor: None,
            refresh_rate: None,
            vrr: None,
            follow_game: false,
            screen: None,
            width: 1280,
            height: 720,
            fps: 60,
        };
        self.resolver
            .resolve(LaunchRequest {
                client: &c,
                game_id: &id,
                target: Some(target),
                local,
                capture: CaptureMethod::Streamscope,
                launch_action: None,
                runtime_runner_id: None,
            })
            .await
            .unwrap();
        let params: Value =
            serde_json::from_slice(&fs::read(self.f.data.join("last-plan-params.json")).unwrap())
                .unwrap();
        params
    }
}

#[tokio::test]
async fn streams_hide_the_host_cursor_and_local_play_follows_the_choice() {
    let r = rig();
    let stream = r.launch(PHONE, false, None).await;
    assert_eq!(stream["standard"]["display.hide_cursor"], true);
    assert!(stream["standard"].get("fullscreen").is_none());
    let c = client(OWNER);
    let id = ext_id("a");
    let target = StreamTarget {
        quality: None,
        aspect: None,
        fullscreen: Some(true),
        hide_cursor: Some(false),
        refresh_rate: None,
        vrr: None,
        follow_game: false,
        screen: None,
        width: 1280,
        height: 720,
        fps: 60,
    };
    r.resolver
        .resolve(LaunchRequest {
            client: &c,
            game_id: &id,
            target: Some(target),
            local: true,
            capture: CaptureMethod::Streamscope,
            launch_action: None,
            runtime_runner_id: None,
        })
        .await
        .unwrap();
    let params: Value =
        serde_json::from_slice(&fs::read(r.f.data.join("last-plan-params.json")).unwrap()).unwrap();
    assert_eq!(
        (
            &params["standard"]["display.hide_cursor"],
            &params["standard"]["fullscreen"]
        ),
        (&json!(false), &json!(true))
    );
}

#[tokio::test]
async fn paired_devices_cannot_request_an_installed_runtime_override() {
    let r = rig();
    let c = client(PHONE);
    let id = ext_id("a");
    let error = r
        .resolver
        .resolve(LaunchRequest {
            client: &c,
            game_id: &id,
            target: None,
            local: false,
            capture: CaptureMethod::Streamscope,
            launch_action: None,
            runtime_runner_id: Some("installed-fixture"),
        })
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "Runtime retry is owner-local only");
    assert!(!r.f.data.join("last-plan-params.json").exists());
}

/// The `speed` the adapter was handed for a launch.
async fn speed(r: &Rig, device: &str, local: bool, per_game: Option<Value>) -> Value {
    r.launch(device, local, per_game).await["values"]["speed"].clone()
}

#[tokio::test]
async fn device_global_beats_the_default_and_per_game_beats_both() {
    let r = rig();
    assert_eq!(speed(&r, PHONE, false, None).await, json!(1), "the default");
    // The device's own value for the extension replaces it, for that device only.
    r.paired_save(PHONE, "test.general", json!({"speed": 3}))
        .await;
    assert_eq!(speed(&r, PHONE, false, None).await, json!(3));
    assert_eq!(
        speed(&r, "99999999-0000-4000-8000-000000000000", false, None).await,
        json!(1),
        "another device keeps the default"
    );
    // The device's per-game value beats both; one that no longer fits falls through.
    assert_eq!(
        speed(&r, PHONE, false, Some(json!({"speed": "4"}))).await,
        json!(4)
    );
    assert_eq!(
        speed(&r, PHONE, false, Some(json!({"speed": 9}))).await,
        json!(3)
    );
    assert_eq!(
        speed(&r, PHONE, false, Some(json!({"speed": null}))).await,
        json!(3)
    );
}

#[tokio::test]
async fn a_saved_value_survives_local_play_and_a_paired_launch() {
    let r = rig();
    let clients = r.f.base.join("clients");
    // The host's own app saves for the local owner: the device value to the device store, the
    // machine value to the adapter.
    r.owner_save("test.general", json!({"speed": 4, "folders": ["/roms"]}))
        .await;
    assert_eq!(
        r.machine().await,
        json!({"folders": ["/roms"]}),
        "the adapter holds the machine value only"
    );
    let file = clients.join(OWNER).join("emulators/testemu.json");
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&file).unwrap()).unwrap(),
        json!({"version": 1, "settings": {"speed": 4}})
    );
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(file.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(speed(&r, OWNER, true, None).await, json!(4), "local launch");
    // A paired device saves its own and keeps it for its streams.
    r.paired_save(PHONE, "test.general", json!({"speed": 2}))
        .await;
    assert_eq!(
        speed(&r, PHONE, false, None).await,
        json!(2),
        "paired launch"
    );
    assert_eq!(
        speed(&r, OWNER, true, None).await,
        json!(4),
        "the owner's value is unchanged"
    );
    // The owner's page reads its device value beside the adapter's machine value.
    let owner = Viewer {
        client: OWNER,
        paired: false,
    };
    let page = r
        .library
        .page(PageOf::Extension("testemu"), owner, &clients)
        .await
        .unwrap();
    let value = |id: &str| {
        mygs_page::validate::find(&page, id)
            .unwrap()
            .1
            .value
            .clone()
    };
    assert_eq!(
        (value("speed"), value("folders")),
        (json!(4), json!(["/roms"]))
    );
}

#[tokio::test]
async fn a_corrupt_device_file_is_skipped_reported_empty_and_replaced_by_a_save() {
    let r = rig();
    let file = format!("clients/{PHONE}/emulators/testemu.json");
    put(&r.f.base, &file, b"{ not json");
    assert_eq!(
        speed(&r, PHONE, false, None).await,
        json!(1),
        "falls through to the next layer"
    );
    let phone = Viewer {
        client: PHONE,
        paired: true,
    };
    let clients = r.f.base.join("clients");
    let page = r
        .library
        .page(PageOf::Extension("testemu"), phone, &clients)
        .await
        .unwrap();
    assert_eq!(
        mygs_page::validate::find(&page, "speed").unwrap().1.value,
        json!(1),
        "the device's page reads as no stored value"
    );
    r.paired_save(PHONE, "test.general", json!({"speed": 3}))
        .await;
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(r.f.base.join(&file)).unwrap()).unwrap(),
        json!({"version": 1, "settings": {"speed": 3}})
    );
}
