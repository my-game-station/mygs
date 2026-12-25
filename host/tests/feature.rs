//! Independent bounded feature contract fixtures; no game or hardware access.
use mygs_host::feature::{
    self, FeatureReplyHeader, FeatureRequest, FeatureResponse, TrustedClient,
};
use tokio::io::AsyncWriteExt;

fn png() -> FeatureResponse {
    let bytes = vec![0x89, b'P', b'N', b'G', 0, 255, 10];
    FeatureResponse {
        header: FeatureReplyHeader {
            request_id: 7,
            status: 200,
            content_type: "image/png".into(),
            length: bytes.len() as u32,
            etag: Some("\"art-1\"".into()),
        },
        body: bytes,
    }
}
fn request(path: &str) -> FeatureRequest {
    FeatureRequest {
        request_id: 7,
        method: "GET".into(),
        path: path.into(),
        body: None,
        if_none_match: None,
    }
}
#[tokio::test]
async fn raw_png_and_empty_304_round_trip() -> anyhow::Result<()> {
    let mut empty = png();
    empty.header.status = 304;
    empty.header.length = 0;
    empty.body.clear();
    for response in [png(), empty] {
        let (mut writer, mut reader) = tokio::io::duplex(4096);
        feature::write_response(&mut writer, &response).await?;
        writer.shutdown().await?;
        assert_eq!(feature::read_response(&mut reader).await?, response);
    }
    Ok(())
}
#[tokio::test]
async fn malformed_oversized_truncated_and_extra_replies_fail() {
    for bytes in [
        b"wat\n".to_vec(),
        vec![b'a'; 65537],
        b"{\"request_id\":7,\"status\":200,\"content_type\":\"x\",\"length\":33554433}\n".to_vec(),
        b"{\"request_id\":7,\"status\":200,\"content_type\":\"x\",\"length\":2}\nx".to_vec(),
        b"{\"request_id\":7,\"status\":200,\"content_type\":\"x\",\"length\":0}\nx".to_vec(),
    ] {
        assert!(feature::read_response(&mut bytes.as_slice()).await.is_err());
    }
}
#[test]
fn routes_and_body_identity_are_bounded() {
    assert!(request("/mygs/v1/library").validate().is_ok());
    for path in [
        "/mygs/internal/resolve-launch",
        "/mygs/v1/../library",
        "/mygs/v1/library?client=x",
        "/mygs/v1/library\n",
    ] {
        assert!(request(path).validate().is_err(), "{path}");
    }
    let mut r = request("/mygs/v1/library");
    r.body = Some(serde_json::json!({"nested":{"client":{"id":"spoof"}}}));
    assert!(r.validate().is_err());
    r.body = Some(serde_json::json!({"huge":"x".repeat(16384)}));
    assert!(r.validate().is_err());
}
#[tokio::test]
async fn unsafe_socket_fails_before_ipc() -> anyhow::Result<()> {
    let p = tempfile::tempdir()?;
    let path = p.path().join("api.sock");
    let _listener = tokio::net::UnixListener::bind(&path)?;
    let client = TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: "00000000-0000-4000-8000-000000000001".into(),
        name: "fixture".into(),
    };
    assert!(
        feature::forward(&path, &client, &request("/mygs/v1/library"))
            .await
            .is_err()
    );
    Ok(())
}

use mss_transport::group::{DeviceKey, DeviceKind, Payload};
use mss_transport::{ServerIdentity, connect_as, write_json};
use mygs_host::group::GroupOwner;
use mygs_host::host_daemon::{self, Options, wire};
use mygs_host::{Action, HostConfig, IntegrationConfig, Reply, Request, StreamGrant};
use serde_json::{Value, json};
use std::{
    fs, net::SocketAddr, os::unix::fs::PermissionsExt, path::PathBuf, process::Stdio,
    time::Duration,
};
use tokio::io::AsyncReadExt;
use tokio::net::{UnixListener, UnixStream};

mod support;
use support::library_fixture::{
    Fixture, PNG, PS5, fixture, offline_installer, put, rom_hash, timeouts,
};
use support::pinned_host::*;

struct HostFixture {
    directory: tempfile::TempDir,
    process: tokio::process::Child,
    identity: ServerIdentity,
    /// The paired device: a member of the host's group.
    phone: ServerIdentity,
    address: SocketAddr,
    credential: StreamGrant,
    listener: Option<UnixListener>,
}
impl HostFixture {
    async fn start() -> anyhow::Result<Self> {
        Self::start_with_integration(true).await
    }
    async fn start_with_integration(integrated: bool) -> anyhow::Result<Self> {
        Self::start_with_socket(integrated, None).await
    }
    async fn start_with_socket(
        integrated: bool,
        daemon_socket: Option<PathBuf>,
    ) -> anyhow::Result<Self> {
        let directory = tempfile::tempdir()?;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))?;
        let (socket, listener) = if let Some(socket) = daemon_socket {
            (socket, None)
        } else {
            let socket = directory.path().join("api.sock");
            let listener = UnixListener::bind(&socket)?;
            fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
            (socket, Some(listener))
        };
        let udp = std::net::UdpSocket::bind("127.0.0.1:0")?;
        let address = udp.local_addr()?;
        drop(udp);
        let identity = ServerIdentity::load_or_create(directory.path().join("identity"))?;
        let phone = ServerIdentity::generate()?;
        let card = |identity: &ServerIdentity, name: &str| {
            DeviceKey::from_identity(identity).map(|key| key.card(name, DeviceKind::Phone))
        };
        GroupOwner::open(directory.path(), &identity)?.sign(
            None,
            Payload::Create {
                founders: [card(&identity, "Host")?, card(&phone, "fixture-phone")?],
                group_name: "Home".into(),
            },
            1,
        )?;
        let credential = StreamGrant {
            device: phone.fingerprint(),
            token: String::new(),
        };
        let mut config = HostConfig {
            bind: address,
            integration: Some(IntegrationConfig {
                api_socket: socket,
                management_socket: directory.path().join("management.sock"),
                local_game_lock: directory.path().join("game.lock"),
            }),
            encoder_probe: false,
            ..Default::default()
        };
        if !integrated {
            config.integration = None;
        }
        config.save(&directory.path().join("host.json"))?;
        let process = mygs_host_async()
            .arg("worker")
            .arg(directory.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        Ok(Self {
            directory,
            process,
            identity,
            phone,
            address,
            credential,
            listener,
        })
    }
    async fn connection(
        &mut self,
    ) -> anyhow::Result<(
        mss_transport::quinn::Endpoint,
        mss_transport::quinn::Connection,
    )> {
        for _ in 0..30 {
            if let Ok(Ok(peer)) = tokio::time::timeout(
                Duration::from_millis(200),
                connect_as(self.address, self.identity.certificate_der(), &self.phone),
            )
            .await
            {
                return Ok(peer);
            }
            anyhow::ensure!(self.process.try_wait()?.is_none(), "fixture host exited");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        anyhow::bail!("fixture host did not start")
    }
    async fn stop(&mut self) {
        let _ = self.process.start_kill();
        let _ = self.process.wait().await;
    }
    async fn begin(
        &self,
        peer: &mss_transport::quinn::Connection,
        request: FeatureRequest,
    ) -> anyhow::Result<mss_transport::quinn::RecvStream> {
        let (mut send, recv) = peer.open_bi().await?;
        write_json(
            &mut send,
            &Request {
                version: 1,
                credential: self.credential.clone(),
                action: Action::Feature { request },
            },
        )
        .await?;
        send.finish()?;
        Ok(recv)
    }
    /// The next owner request from a paired device. The worker's own now playing posts
    ///  are answered and skipped.
    async fn accept(&self) -> anyhow::Result<(UnixStream, serde_json::Value)> {
        loop {
            let (mut ipc, _) = tokio::time::timeout(
                Duration::from_secs(3),
                self.listener.as_ref().unwrap().accept(),
            )
            .await??;
            let envelope: serde_json::Value = feature::read_header(&mut ipc).await?;
            if envelope["path"] != mygs_host::group::NOW_PLAYING_ROUTE {
                return Ok((ipc, envelope));
            }
            let mut ok = png();
            ok.body = b"{}".to_vec();
            ok.header.content_type = "application/json".into();
            ok.header.length = 2;
            ok.header.etag = None;
            owner_reply(&mut ipc, &ok).await?;
        }
    }
}
async fn owner_reply(ipc: &mut UnixStream, response: &FeatureResponse) -> anyhow::Result<()> {
    let mut header = serde_json::to_value(&response.header)?;
    header.as_object_mut().unwrap().remove("request_id");
    ipc.write_all(&serde_json::to_vec(&header)?).await?;
    ipc.write_all(b"\n").await?;
    ipc.write_all(&response.body).await?;
    ipc.shutdown().await?;
    Ok(())
}

const WEBP: &[u8] = b"RIFF\0\0\0\0WEBPVP8 fake-webp";
const BADGE: &[u8] = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><circle r=\"1\"/></svg>";

fn paired_page_records(f: &Fixture) {
    let png = f.data.join("visible.png");
    let webp = f.data.join("open.webp");
    put(&f.data, "visible.png", PNG);
    put(&f.data, "open.webp", WEBP);
    // The records and callable button have no legacy aliases. The same reference adapter
    // supplies the game settings and extension settings through page.describe.
    put(
        &f.data,
        "page.json",
        json!({"remove": ["test.cheats", "test.content", "test.trophies", "test.variants"], "sections": [
            {"id": "test.cheats", "surface": "panel", "tab": "source", "title": "Cheats", "items": [
                {"id": "cheats", "kind": "toggle_list", "label": "Cheats", "scope": "game",
                 "default": [], "entries": [{"id": "health", "label": "Health"}]}
            ]},
            {"id": "test.content", "surface": "panel", "tab": "about", "title": "Additional content", "items": [
                {"id": "content", "kind": "rows", "label": "Additional content", "folder": f.data,
                 "rows": [{"id": "bonus", "label": "Bonus pack", "value": "Installed"}]}
            ]},
            {"id": "test.trophies", "surface": "banner", "title": "Trophies", "items": [
                {"id": "trophies", "kind": "cards", "label": "Trophies", "cards": [
                    {"id": "0-1", "label": "Visible", "image": png},
                    {"id": "0-2", "label": "Open", "unlocked": true, "image": webp},
                    {"id": "0-3", "label": "Secret", "hidden": true, "unlocked": false, "image": png}
                ]}
            ]},
            {"id": "test.variants", "surface": "menu", "items": [
                {"id": "cheats.fetch", "kind": "button", "label": "Fetch cheats", "remote": true},
                {"id": "launch.cheats", "kind": "button", "label": "Launch with cheats", "remote": true, "launch": true},
                {"id": "test.owner-button", "kind": "button", "label": "Owner"}
            ]}
        ]}).to_string().as_bytes(),
    );
    put(&f.data, &format!("remote/{PS5}.json"), b"[]");
    put(&f.data, "action-calls.jsonl", b"");
    fs::write(f.inputs.extensions.join("testemu/1.0.0/b.svg"), BADGE).unwrap();
}

fn section<'a>(page: &'a Value, id: &str) -> &'a Value {
    page["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == id)
        .unwrap()
}

fn page_item<'a>(section: &'a Value, id: &str) -> &'a Value {
    section["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == id)
        .unwrap()
}

#[tokio::test]
async fn paired_page_feature_round_trip_preserves_etag_identity_and_binary_icons()
-> anyhow::Result<()> {
    let f = fixture();
    paired_page_records(&f);
    let profile = f.base.join("profile");
    let runtime = f.base.join("run");
    for dir in [&profile, &runtime] {
        fs::create_dir(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    let paths = runtime.join(wire::directory_name()?);
    let options = Options {
        profile: profile.clone(),
        runtime,
        backend: mygs_host_binary(),
        autostart: false,
        library: f.inputs.clone(),
        extension_timeouts: timeouts(),
        extension_secrets: std::sync::Arc::new(
            mygs_host::host_daemon::extension_secrets::MemorySecrets::default(),
        ),
        installer: offline_installer(),
        source_keys: vec![],
        built_in_source: None,
        image_fetch: std::sync::Arc::new(
            mygs_host::host_daemon::extension_sources::CurlImages::default(),
        ),
        timing: Default::default(),
        legacy_process_prefix: Some("mygs-no-such-process".into()),
        steam_helper: Some(f.base.join("no-steam-helper")),
        network: false,
    };
    let api = paths.join("api.sock");
    let mut host = HostFixture::start_with_socket(true, Some(api.clone())).await?;
    let daemon = tokio::spawn(host_daemon::run(options));
    let result = async {
        tokio::time::timeout(Duration::from_secs(8), async {
            while !api.exists() && !daemon.is_finished() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        anyhow::ensure!(!daemon.is_finished(), "fixture daemon exited");
        let (_endpoint, peer) = host.connection().await?;
        let client_id = mygs_host::group::client_id(&host.credential.device);
        let game_profile = format!("clients/{client_id}/games/{PS5}.json");
        put(
            &profile,
            &game_profile,
            br#"{"version":1,"settings":{"speed":2}}"#,
        );
        let (host, peer) = (&host, &peer);
        let rpc = |request| async move {
            let mut recv = host.begin(peer, request).await?;
            tokio::time::timeout(Duration::from_secs(8), feature::read_response(&mut recv)).await?
        };
        let get = |path: &str, etag: Option<String>| {
            let mut request = request(path);
            request.if_none_match = etag;
            rpc(request)
        };
        let send = |method: &str, path: &str, body: Option<Value>| {
            let mut request = request(path);
            request.method = method.into();
            request.body = body;
            rpc(request)
        };
        let body = |reply: FeatureResponse, status| -> Value {
            assert_eq!(
                reply.header.status,
                status,
                "{}",
                String::from_utf8_lossy(&reply.body)
            );
            serde_json::from_slice(&reply.body).unwrap()
        };
        // The worker and its owner normally share this native profile.
        let config = HostConfig::load(&host.directory.path().join("host.json"))?;
        fs::create_dir_all(profile.join("native"))?;
        config.save(&profile.join("native/host.json"))?;
        for file in ["identity/identity.json", "group/group.json"] {
            let to = profile.join("native").join(file);
            fs::create_dir_all(to.parent().unwrap())?;
            fs::set_permissions(to.parent().unwrap(), fs::Permissions::from_mode(0o700))?;
            fs::copy(host.directory.path().join(file), to)?;
        }
        let apk = b"fake Android package";
        let digest = mygs_library::sha256_hex(std::str::from_utf8(apk)?);
        let signer = "c".repeat(64);
        let base = "/mygs/v1/client-updates/app.mygs.tv";
        let info = format!("{base}/info/{signer}/59");
        let updates = mygs_library::layout::data(&f.inputs.data_home).join("client-updates");
        put(&updates, &format!("{digest}.apk"), apk);
        put(
            &updates,
            &format!("{digest}.json"),
            &serde_json::to_vec(&json!({
                "package": "app.mygs.tv", "versionCode": 60, "versionName": "0.29.0",
                "signerSha256": signer, "sha256": digest, "size": apk.len()
            }))?,
        );
        for client in [
            Value::Null,
            json!({"id": "00000000-0000-4000-8000-000000000099"}),
        ] {
            let (header, _) =
                wire::call(&api, &json!({"method":"GET", "path":info, "client":client})).await?;
            assert_eq!(header["status"], 403);
        }
        assert_eq!(body(get(&info, None).await?, 200)["sha256"], digest);
        let reply = get(&format!("{base}/apk/{digest}/0"), None).await?;
        assert_eq!(
            reply.header.content_type,
            "application/vnd.android.package-archive"
        );
        assert_eq!(reply.body, apk);

        let game = format!("/mygs/v1/games/{PS5}");
        let page_path = format!("{game}/page");
        let ext_path = "/mygs/v1/extensions/testemu/page";
        let mut pages = Vec::new();
        for path in [page_path.as_str(), ext_path] {
            let first = get(path, None).await?;
            let etag = first.header.etag.clone().expect("page ETag");
            let page = body(first, 200);
            assert_eq!(page["revision"], etag);
            let unchanged = get(path, Some(etag)).await?;
            assert_eq!((unchanged.header.status, unchanged.header.length), (304, 0));
            assert!(unchanged.body.is_empty());
            assert_eq!(page["source"]["id"], "testemu");
            pages.push(page);
        }
        let [page, extension]: [Value; 2] = pages.try_into().unwrap();
        assert_eq!(page["game"], PS5);
        assert!(extension["game"].is_null());
        assert_eq!(
            page_item(section(&extension, "test.general"), "speed")["value"],
            1
        );
        let local_game = rom_hash(b"local:doom");
        let local_path = format!("/mygs/v1/games/{local_game}/page");
        let local = body(get(&local_path, None).await?, 200);
        assert_eq!(local["game"], local_game);
        assert_eq!(local["source"]["kind"], "local");
        assert_eq!(local["source"]["id"], "local");
        assert!(
            local["standard"]
                .as_object()
                .is_some_and(|map| !map.is_empty())
        );
        let settings = section(&page, "test.settings");
        assert_eq!(page_item(settings, "speed")["value"], 2);
        assert_eq!(page_item(settings, "speed")["from"], "game_on_device");
        let cheats = section(&page, "test.cheats");
        let toggle = page_item(cheats, "cheats");
        assert_eq!(toggle["kind"], "toggle_list");
        assert_eq!(toggle["entries"][0]["id"], "health");
        let content = page_item(section(&page, "test.content"), "content");
        assert_eq!(content["kind"], "rows");
        assert_eq!(content["rows"][0]["value"], "Installed");
        assert!(content.get("folder").is_none());
        let menu = section(&page, "test.variants");
        assert_eq!(page_item(menu, "cheats.fetch")["remote"], true);
        assert_eq!(page_item(menu, "launch.cheats")["launch"], true);
        assert_eq!(menu["items"].as_array().unwrap().len(), 2);
        let trophies = page_item(section(&page, "test.trophies"), "trophies");
        assert_eq!(trophies["kind"], "cards");
        let cards = trophies["cards"].as_array().unwrap();
        assert_eq!(cards.len(), 3);
        for (card, bytes, mime) in [
            (&cards[0], PNG, "image/png"),
            (&cards[1], WEBP, "image/webp"),
        ] {
            let key = &rom_hash(bytes)[..16];
            assert_eq!(card["image"], key);
            let icon = get(&format!("/mygs/v1/extensions/testemu/icon/{key}"), None).await?;
            assert_eq!(icon.header.status, 200);
            assert_eq!(icon.header.content_type, mime);
            assert_eq!(icon.header.etag.as_deref(), Some(key));
            assert_eq!(icon.body, bytes);
        }
        assert!(cards[2].get("image").is_none());
        // The extension's badge (its cover source tag) by key on its games, and its bytes.
        let library = body(get("/mygs/v1/library", None).await?, 200);
        let badge = &rom_hash(BADGE)[..16];
        let astro = library["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["id"] == PS5)
            .unwrap();
        assert_eq!(astro["extension_badge"], badge);
        assert!(astro["recomp"].is_null() && astro["source_name"].is_string());
        assert!(!library.to_string().contains("b.svg"));
        let icon = get(&format!("/mygs/v1/extensions/testemu/icon/{badge}"), None).await?;
        assert_eq!(
            (icon.header.status, icon.header.content_type.as_str()),
            (200, "image/svg+xml")
        );
        assert_eq!(icon.body, BADGE);

        let write = |section: &Value, values| {
            json!({
                "section": section["id"], "revision": section["revision"], "values": values
            })
        };
        let general = section(&extension, "test.general");
        let ext_write = send(
            "PUT",
            "/mygs/v1/extensions/testemu/values",
            Some(write(general, json!({"volume": 60}))),
        )
        .await?;
        let ext_write = body(ext_write, 200);
        let updated_general = section(&ext_write, "test.general");
        assert_eq!(page_item(updated_general, "volume")["value"], 60);
        assert_ne!(updated_general["revision"], general["revision"]);

        let values_path = format!("{game}/values");
        let set = |input| send("PUT", &values_path, Some(input));
        let after_speed = body(set(write(settings, json!({"speed": 3}))).await?, 200);
        let changed = section(&after_speed, "test.settings");
        assert_ne!(after_speed["revision"], page["revision"]);
        assert_ne!(changed["revision"], settings["revision"]);
        assert_eq!(
            section(&after_speed, "test.cheats")["revision"],
            cheats["revision"]
        );
        let stale = body(set(write(settings, json!({"speed": 4}))).await?, 409);
        assert_eq!(stale["error"], "page-stale");
        let reread = body(
            get(&page_path, page["revision"].as_str().map(str::to_owned)).await?,
            200,
        );
        assert_eq!(reread, after_speed);
        let after_cheats = body(
            set(write(cheats, json!({"cheats": ["health"]}))).await?,
            200,
        );
        assert_eq!(
            section(&after_cheats, "test.settings")["revision"],
            changed["revision"]
        );
        assert_ne!(
            section(&after_cheats, "test.cheats")["revision"],
            cheats["revision"]
        );
        assert_eq!(
            page_item(section(&after_cheats, "test.cheats"), "cheats")["value"],
            json!(["health"])
        );
        let persisted: Value = serde_json::from_slice(&fs::read(profile.join(game_profile))?)?;
        assert_eq!(persisted["settings"]["speed"], 3);

        let refused = send("POST", &format!("{game}/actions/test.owner-button"), None).await?;
        assert_eq!(body(refused, 403)["error"], "owner-only");
        let calls = f.data.join("action-calls.jsonl");
        assert!(fs::read(&calls)?.is_empty());
        let action = send(
            "POST",
            &format!("{game}/actions/cheats.fetch"),
            Some(json!({})),
        )
        .await?;
        let action = body(action, 200);
        assert_eq!(action, json!({"page": after_cheats}));
        let calls = fs::read_to_string(calls)?;
        let calls = calls
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(calls, [json!({"game": PS5, "item": "cheats.fetch"})]);
        Ok::<(), anyhow::Error>(())
    }
    .await;
    host.stop().await;
    let shutdown = async {
        wire::call(&paths.join("control.sock"), &json!({"type": "shutdown"})).await?;
        tokio::time::timeout(Duration::from_secs(30), daemon).await???;
        Ok::<(), anyhow::Error>(())
    }
    .await;
    result.and(shutdown)
}

#[tokio::test]
async fn authenticated_quic_preserves_binary_status_etag_and_trusted_identity() -> anyhow::Result<()>
{
    let mut host = HostFixture::start().await?;
    let (_endpoint, peer) = host.connection().await?;
    let result = async {
        let status: Reply = mss_transport::request(
            &peer,
            &Request {
                version: 1,
                credential: host.credential.clone(),
                action: Action::Status,
            },
        )
        .await?;
        assert_eq!(
            status.server_capabilities,
            Some(vec![
                "feature-rpc".into(),
                mygs_host::launch_progress::CAPABILITY.into(),
                mygs_host::launch_progress::CAPABILITY_V2.into(),
                mss_transport::GAME_READY_PROGRESS_CAPABILITY.into(),
                mss_transport::LAUNCH_UPDATE_PROGRESS_CAPABILITY.into(),
                "controller_attach".into(),
                mygs_host::AUDIO_LAYOUT_CAPABILITY.into(),
                mss_transport::AUDIO_BITSTREAM_CAPABILITY.into(),
                mygs_host::quality::CAPABILITY.into(),
                mygs_host::quality::DECODE_CAPABILITY.into(),
                "stream-delivery-v2".into(),
                mss_transport::STREAM_STATS_CAPABILITY.into(),
                mss_transport::FEC_RS_CAPABILITY.into(),
                mss_transport::AUDIO_FEC_RS_CAPABILITY.into(),
                mss_transport::DROP_EVENTS_CAPABILITY.into(),
                mss_transport::FRAME_TIMING_CAPABILITY.into(),
                mss_transport::FRACTIONAL_FPS_CAPABILITY.into(),
                mss_transport::HDR_METADATA_CAPABILITY.into(),
                mss_transport::FULL_RANGE_CAPABILITY.into(),
                mss_transport::TEN_BIT_SDR_CAPABILITY.into(),
                mss_transport::LIVE_FORMAT_CAPABILITY.into(),
                mss_transport::REF_INVALIDATE_CAPABILITY.into(),
                mss_transport::PACKET_SIZE_CAPABILITY.into(),
                mss_transport::MEDIA_AEAD_CAPABILITY.into(),
                mss_transport::AUDIO_FRAME_CAPABILITY.into(),
                mss_transport::AUDIO_OFF_CAPABILITY.into(),
                mss_transport::FRAME_TIMING_V2_CAPABILITY.into(),
                myinput::raw_family::CAPABILITY.into(),
                "session-live-v1".into(),
                mygs_host::route_path::CAPABILITY.into(),
                mss_transport::CAPTURE_FALLBACK_CAPABILITY.into(),
                mss_transport::cursor::CURSOR_APART_CAPABILITY.into(),
                "resolution-follow-v1".into(),
                mss_transport::connection_test::SETTINGS_CAPABILITY.into(),
                mss_transport::connection_test::CAPABILITY.into(),
                myinput::TEXT_INPUT_CAPABILITY.into(),
                myinput::INPUT_V2_CAPABILITY.into(),
                myinput::TRACKPADS_CAPABILITY.into(),
                myinput::LAYOUTS_CAPABILITY.into(),
                mygs_host::VIEWERS_CAPABILITY.into(),
                mygs_host::JOIN_CAPABILITY.into(),
                mss_transport::FOLLOW_LAUNCH_CAPABILITY.into(),
                mss_transport::LAUNCH_SCREEN_CAPABILITY.into(),
                // No host switch any more: listed to every paired device.
                "usb-forward-v1".into(),
                mygs_host::runtime::microphone::CAPABILITY.into(),
            ])
        );
        let list_request = Request {
            version: 1,
            credential: host.credential.clone(),
            action: Action::List,
        };
        // Integrated List now consults the owner catalog instead of static native argv.
        let (list, _): (Reply, ()) =
            tokio::try_join!(mss_transport::request(&peer, &list_request), async {
                let (mut ipc, envelope) = host.accept().await?;
                assert_eq!(envelope["path"], "/mygs/v1/library");
                let mut response = png();
                response.body = b"{\"games\":[]}".to_vec();
                response.header.content_type = "application/json".into();
                response.header.length = response.body.len() as u32;
                owner_reply(&mut ipc, &response).await
            })?;
        assert!(list.server_capabilities.is_none());
        for status in [200, 304, 404] {
            let mut recv = host.begin(&peer, request("/mygs/v1/library")).await?;
            let (mut ipc, envelope) = host.accept().await?;
            assert!(feature::is_uuid(envelope["client"]["id"].as_str().unwrap()));
            assert_eq!(envelope["client"]["name"], "fixture-phone");
            assert_eq!(envelope["path"], "/mygs/v1/library");
            let mut response = png();
            response.header.status = status;
            if status == 304 {
                response.body.clear();
                response.header.length = 0;
            }
            if status == 404 {
                response.body = b"{\"error\":\"missing\"}".to_vec();
                response.header.length = response.body.len() as u32;
                response.header.content_type = "application/json".into();
            }
            owner_reply(&mut ipc, &response).await?;
            assert_eq!(feature::read_response(&mut recv).await?, response);
        }
        // A nested client field is rejected without reaching owner IPC.
        let mut spoof = request("/mygs/v1/library");
        spoof.body = Some(serde_json::json!({"client":{"id":"attacker"}}));
        let mut recv = host.begin(&peer, spoof).await?;
        assert_eq!(feature::read_response(&mut recv).await?.header.status, 400);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), host.accept())
                .await
                .is_err()
        );
        Ok::<(), anyhow::Error>(())
    }
    .await;
    host.stop().await;
    result
}
#[tokio::test]
async fn four_calls_run_concurrently_without_starving_status_and_revocation_cancels_ipc()
-> anyhow::Result<()> {
    let mut host = HostFixture::start().await?;
    let (_endpoint, peer) = host.connection().await?;
    let result = async {
        let mut responses = vec![];
        let mut sockets = vec![];
        for id in 0..4 {
            let mut r = request("/mygs/v1/library");
            r.request_id = id;
            responses.push(host.begin(&peer, r).await?);
            sockets.push(host.accept().await?.0);
        }
        let mut fifth = host.begin(&peer, request("/mygs/v1/library")).await?;
        assert_eq!(feature::read_response(&mut fifth).await?.header.status, 429);
        let status: Reply = tokio::time::timeout(
            Duration::from_secs(1),
            mss_transport::request(
                &peer,
                &Request {
                    version: 1,
                    credential: host.credential.clone(),
                    action: Action::Status,
                },
            ),
        )
        .await??;
        assert!(status.ok);
        // Completing one call releases exactly one slot, even while others wait.
        owner_reply(&mut sockets.remove(0), &png()).await?;
        let completed = feature::read_response(&mut responses.remove(0)).await?;
        assert_eq!(completed.header.request_id, 0);
        let mut next = host.begin(&peer, request("/mygs/v1/library")).await?;
        let (mut cancelled, _) = host.accept().await?;
        next.stop(0u32.into())?;
        let mut byte = [0];
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), cancelled.read(&mut byte)).await??,
            0
        );
        let next = host.begin(&peer, request("/mygs/v1/library")).await?;
        responses.push(next);
        sockets.push(host.accept().await?.0);
        // The host's own copy signs the removal and brings it to the worker by sync.
        let mut copy = GroupOwner::open(host.directory.path(), &host.identity)?;
        copy.sign(Some(host.phone.fingerprint()), Payload::Remove, 2)?;
        let copy = std::sync::Mutex::new(copy);
        let (_own_endpoint, own) = connect_as(
            host.address,
            host.identity.certificate_der(),
            &host.identity,
        )
        .await?;
        let mut changed = Default::default();
        assert!(
            mygs_host::group::link::hello(&copy, &own, &mut changed)
                .await?
                .ok
        );
        for mut ipc in sockets {
            let mut byte = [0];
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(3), ipc.read(&mut byte)).await??,
                0
            );
        }
        for mut recv in responses {
            assert!(
                tokio::time::timeout(Duration::from_secs(3), feature::read_response(&mut recv))
                    .await?
                    .is_err()
            );
        }
        Ok::<(), anyhow::Error>(())
    }
    .await;
    host.stop().await;
    result
}
#[tokio::test]
async fn unauthorized_credentials_never_reach_owner_ipc() -> anyhow::Result<()> {
    let mut host = HostFixture::start().await?;
    // A device outside the group.
    host.phone = ServerIdentity::generate()?;
    let (_endpoint, peer) = host.connection().await?;
    let mut recv = host.begin(&peer, request("/mygs/v1/library")).await?;
    let rejected =
        tokio::time::timeout(Duration::from_secs(3), feature::read_response(&mut recv)).await?;
    assert!(rejected.is_err());
    assert!(
        tokio::time::timeout(Duration::from_millis(100), host.accept())
            .await
            .is_err()
    );
    host.stop().await;
    Ok(())
}
#[tokio::test]
async fn total_deadline_covers_a_stalled_owner_and_drops_socket() -> anyhow::Result<()> {
    let (method, path, seconds) = ("GET", "/mygs/v1/library", 20);
    {
        let directory = tempfile::tempdir()?;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))?;
        let socket = directory.path().join("api.sock");
        let listener = UnixListener::bind(&socket)?;
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
        let client = TrustedClient {
            paired_at: None,
            last_seen: None,
            console: false,
            kind: None,
            method: None,
            approved_by: None,
            id: "00000000-0000-4000-8000-000000000001".into(),
            name: "fixture".into(),
        };
        let mut request = request(path);
        request.method = method.into();
        assert_eq!(request.deadline(), Duration::from_secs(seconds));
        let mut call =
            tokio::spawn(async move { feature::forward(&socket, &client, &request).await });
        let (mut ipc, _) = tokio::select! {
            result=listener.accept() => result?,
            result=&mut call => panic!("feature forward ended before accept: {result:?}"),
        };
        let _: serde_json::Value = feature::read_header(&mut ipc).await?;
        // Freeze only after real Unix IO is established; auto-advancing paused
        // time during connect can outrun kernel readiness on a busy machine.
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(seconds - 1)).await;
        assert!(!call.is_finished());
        tokio::time::advance(Duration::from_secs(2)).await;
        assert!(call.await?.unwrap_err().to_string().contains("deadline"));
        let mut byte = [0];
        assert_eq!(ipc.read(&mut byte).await?, 0);
        tokio::time::resume();
    }
    Ok(())
}

#[tokio::test]
async fn standalone_status_omits_feature_capability_and_feature_is_unavailable()
-> anyhow::Result<()> {
    let mut host = HostFixture::start_with_integration(false).await?;
    let (_endpoint, peer) = host.connection().await?;
    let result = async {
        let status: serde_json::Value = mss_transport::request(
            &peer,
            &Request {
                version: 1,
                credential: host.credential.clone(),
                action: Action::Status,
            },
        )
        .await?;
        assert_eq!(
            status["server_capabilities"],
            serde_json::json!([
                mygs_host::AUDIO_LAYOUT_CAPABILITY,
                mss_transport::AUDIO_BITSTREAM_CAPABILITY,
                mygs_host::quality::CAPABILITY,
                mygs_host::quality::DECODE_CAPABILITY,
                "stream-delivery-v2",
                mss_transport::STREAM_STATS_CAPABILITY,
                mss_transport::FEC_RS_CAPABILITY,
                mss_transport::AUDIO_FEC_RS_CAPABILITY,
                mss_transport::DROP_EVENTS_CAPABILITY,
                mss_transport::FRAME_TIMING_CAPABILITY,
                mss_transport::FRACTIONAL_FPS_CAPABILITY,
                mss_transport::HDR_METADATA_CAPABILITY,
                mss_transport::FULL_RANGE_CAPABILITY,
                mss_transport::TEN_BIT_SDR_CAPABILITY,
                mss_transport::LIVE_FORMAT_CAPABILITY,
                mss_transport::REF_INVALIDATE_CAPABILITY,
                mss_transport::PACKET_SIZE_CAPABILITY,
                mss_transport::MEDIA_AEAD_CAPABILITY,
                mss_transport::AUDIO_FRAME_CAPABILITY,
                mss_transport::AUDIO_OFF_CAPABILITY,
                mss_transport::FRAME_TIMING_V2_CAPABILITY,
                myinput::raw_family::CAPABILITY,
                "session-live-v1",
                mygs_host::route_path::CAPABILITY,
                mss_transport::CAPTURE_FALLBACK_CAPABILITY,
                mss_transport::cursor::CURSOR_APART_CAPABILITY,
                "resolution-follow-v1",
                mss_transport::connection_test::SETTINGS_CAPABILITY,
                mss_transport::connection_test::CAPABILITY,
                myinput::TEXT_INPUT_CAPABILITY,
                myinput::INPUT_V2_CAPABILITY,
                myinput::TRACKPADS_CAPABILITY,
                myinput::LAYOUTS_CAPABILITY,
                mygs_host::VIEWERS_CAPABILITY,
                mygs_host::JOIN_CAPABILITY,
                mss_transport::FOLLOW_LAUNCH_CAPABILITY,
                mss_transport::LAUNCH_SCREEN_CAPABILITY,
            ])
        );
        let mut recv = host.begin(&peer, request("/mygs/v1/library")).await?;
        assert_eq!(feature::read_response(&mut recv).await?.header.status, 503);
        Ok::<(), anyhow::Error>(())
    }
    .await;
    host.stop().await;
    result
}

#[tokio::test]
async fn malformed_owner_responses_fail_closed_over_quic() -> anyhow::Result<()> {
    let mut host = HostFixture::start().await?;
    let (_endpoint, peer) = host.connection().await?;
    let result = async {
        for bytes in [
            b"not-json\n".to_vec(),
            vec![b'a'; 65537],
            b"{\"status\":200,\"content_type\":\"x\",\"length\":33554433}\n".to_vec(),
            b"{\"status\":200,\"content_type\":\"x\",\"length\":2}\nx".to_vec(),
            b"{\"status\":200,\"content_type\":\"x\",\"length\":0}\nx".to_vec(),
        ] {
            let mut recv = host.begin(&peer, request("/mygs/v1/library")).await?;
            let (mut ipc, _) = host.accept().await?;
            // A bounded reject may close before an oversized sender finishes.
            let _ = ipc.write_all(&bytes).await;
            let _ = ipc.shutdown().await;
            assert_eq!(feature::read_response(&mut recv).await?.header.status, 502);
        }
        Ok::<(), anyhow::Error>(())
    }
    .await;
    host.stop().await;
    result
}

#[tokio::test]
async fn response_writer_rejects_mismatch_and_invalid_headers() {
    let mut mismatch = png();
    mismatch.header.length += 1;
    let mut invalid_304 = png();
    invalid_304.header.status = 304;
    let mut invalid_type = png();
    invalid_type.header.content_type = "image/png\r\nInjected: bad".into();
    let mut oversized = png();
    oversized.header.length = 33554433;
    for response in [mismatch, invalid_304, invalid_type, oversized] {
        let mut sink = tokio::io::sink();
        assert!(feature::write_response(&mut sink, &response).await.is_err());
    }
}

#[tokio::test]
async fn socket_type_permissions_and_symlink_paths_fail_closed() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))?;
    let path = directory.path().join("api.sock");
    let client = TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: "00000000-0000-4000-8000-000000000001".into(),
        name: "fixture".into(),
    };
    std::fs::write(&path, b"not a socket")?;
    assert!(
        feature::forward(&path, &client, &request("/mygs/v1/library"))
            .await
            .is_err()
    );
    std::fs::remove_file(&path)?;
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666))?;
    assert!(
        feature::forward(&path, &client, &request("/mygs/v1/library"))
            .await
            .is_err()
    );
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    let alias = directory.path().join("alias.sock");
    std::os::unix::fs::symlink(&path, &alias)?;
    assert!(
        feature::forward(&alias, &client, &request("/mygs/v1/library"))
            .await
            .is_err()
    );
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o755))?;
    assert!(
        feature::forward(&path, &client, &request("/mygs/v1/library"))
            .await
            .is_err()
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );
    Ok(())
}
