//! This device in the trusted group. The app owns its identity key (`identity/identity.json`)
//! and its copy of the group (`group/group.json`, `group/reach-hints.json`,
//! `group/leave-outbox-<entry>.json`) under the app files directory; the join flow, sync and leave are
//! the shared station (`mss_transport::group::station`), as on a desktop host. While the app is
//! in the foreground a listener (`listen`) announces this device and serves join steps and
//! sync. Every connection to a member proves this device's key and syncs first (`connect`).
mod listen;

use anyhow::{Context, Result, bail};
use jni::{
    JNIEnv,
    objects::{JClass, JString},
    sys::{jboolean, jint, jlong, jstring},
};
use mss_transport::ServerIdentity;
use mss_transport::group::owner::{GroupOwner, lock};
use mss_transport::group::station::{Station, Target};
use mss_transport::group::{DeviceId, DeviceKind, device_id_of};
use mss_transport::quinn;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

/// A failure with a code the app words itself.
#[derive(Debug)]
pub(crate) struct Refused(pub(crate) &'static str);
impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for Refused {}
pub(crate) fn refused(code: &'static str) -> anyhow::Error {
    Refused(code).into()
}

/// `{ok:false, code}` for any failure: `invalid`, `unreachable`, a group code (`removed`,
/// `not-member`, ...), or `error`.
pub(crate) fn failure(error: &anyhow::Error) -> Value {
    let code = error.downcast_ref::<Refused>().map_or("error", |r| r.0);
    json!({"ok": false, "code": code})
}

/// This device: where its files are, the station that owns them, and its listener.
struct Device {
    dir: PathBuf,
    name: String,
    kind: DeviceKind,
    station: Arc<Station>,
    listener: Option<listen::Listener>,
}

static DEVICE: Mutex<Option<Device>> = Mutex::new(None);
/// This device learned it was removed; the next status says so once.
static REMOVED: AtomicBool = AtomicBool::new(false);

fn device() -> MutexGuard<'static, Option<Device>> {
    DEVICE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The runtime the station's own tasks (offers, sync, leave delivery, the listener) run on.
fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("mygs-group")
            .enable_all()
            .build()
            .expect("group runtime")
    })
}

/// The station of the device opened from `dir`.
fn station_at(dir: &Path) -> Result<Arc<Station>> {
    match device().as_ref() {
        Some(device) if device.dir == dir => Ok(device.station.clone()),
        _ => Err(refused("not-ready")),
    }
}

/// The station of the opened device, for connections to members.
fn station() -> Result<Arc<Station>> {
    device()
        .as_ref()
        .map(|device| device.station.clone())
        .ok_or_else(|| refused("not-ready"))
}

/// Open this device from `dir` (making its key once), or rename it when already open.
pub(crate) fn init(dir: &Path, name: &str, kind: DeviceKind) -> Result<Value> {
    let name = mss_transport::group::joins::clean_name(name).ok_or_else(|| refused("invalid"))?;
    {
        let mut slot = device();
        match slot.as_mut() {
            Some(device) if device.dir == dir => {
                device.name.clone_from(&name);
                device.station.set_name(&name);
            }
            Some(_) => bail!("another device directory is open"),
            None => {
                let identity = ServerIdentity::load_or_create(dir.join("identity"))?;
                let owner = GroupOwner::open(dir, &identity)?;
                let station = Station::new(Arc::new(Mutex::new(owner)), &name, kind, true);
                let following = station.clone();
                runtime().spawn(async move { follow(following).await });
                let starting = station.clone();
                runtime().spawn(async move {
                    starting.sync_members().await;
                    starting.keep_delivering();
                });
                *slot = Some(Device {
                    dir: dir.to_owned(),
                    name,
                    kind,
                    station,
                    listener: None,
                });
            }
        }
    }
    status(dir)
}

/// Apply what the station's merges changed: a counted removal of this device makes it alone
/// with a new key; a new key (removed, or left) is served by the listener; the announcement
/// follows the group.
async fn follow(station: Arc<Station>) {
    let mut changes = station.subscribe();
    loop {
        let mut rekey = station.take_rekeyed();
        for changed in station.take_changes() {
            // Heard twice, the second one finds this device alone already, or in another group.
            let from = changed.me_removed.as_ref().map(|e| &e.body.group);
            let current = from.is_some() && lock(&station.group).group_id() == from;
            if current {
                match lock(&station.group).become_alone(true) {
                    Ok(()) => {
                        REMOVED.store(true, Ordering::SeqCst);
                        rekey = true;
                    }
                    Err(error) => eprintln!("group: removal not applied: {error:#}"),
                }
            }
        }
        if let Some(device) = device().as_mut()
            && let Some(listener) = device.listener.as_mut()
        {
            listener.refresh(&station, &device.name, device.kind, rekey);
        }
        if changes.changed().await.is_err() {
            return;
        }
    }
}

/// Announce what this device is now (a member's name rotates on the hour).
fn refresh_announcement() {
    if let Some(device) = device().as_mut()
        && let Some(listener) = device.listener.as_mut()
    {
        listener.refresh(&device.station, &device.name, device.kind, false);
    }
}

/// `group.status` with what the app needs to reach each member: its certificate and hints.
/// `removed` is true once after this device learned it was removed.
pub(crate) fn status(dir: &Path) -> Result<Value> {
    let station = station_at(dir)?;
    // Read the flag first: it is set after the removal is applied, so the status below is
    // already the alone one whenever it says removed.
    let removed = REMOVED.swap(false, Ordering::SeqCst);
    let mut status = station.status(&Default::default(), false);
    let g = lock(&station.group);
    // `pointer_mut`, not `["group"]["members"]`: indexing a null group would make it `{}`.
    if let Some(members) = status
        .pointer_mut("/group/members")
        .and_then(Value::as_array_mut)
    {
        for row in members {
            let id = row["id"].as_str().unwrap_or_default().to_owned();
            if let Some(member) = g.member(&id) {
                row["certificate"] = json!(mss_transport::cursor::hex(&member.certificate));
            }
            row["hints"] = json!(g.hints().devices.get(&id).cloned().unwrap_or_default());
        }
    }
    status["version"] = json!(*station.subscribe().borrow());
    status["removed"] = json!(removed);
    Ok(status)
}

/// Wait until the group changes after `seen` (the last status `version`) or `timeout`.
pub(crate) fn wait(dir: &Path, seen: u64, timeout: Duration) -> Result<Value> {
    let mut changes = station_at(dir)?.subscribe();
    runtime().block_on(async {
        if *changes.borrow_and_update() == seen {
            let _ = tokio::time::timeout(timeout, changes.changed()).await;
        }
    });
    status(dir)
}

pub(crate) fn nearby(dir: &Path) -> Result<Value> {
    let station = station_at(dir)?;
    // Android cannot read the tailnet's peers; a desktop finds a phone or TV and invites it.
    let rows = runtime().block_on(station.nearby(&[]));
    Ok(json!({"rows": rows}))
}

/// Ask to join the device or group `target` of the last `nearby`; a member invites an alone
/// device instead. Returns once the digits are known.
pub(crate) fn ask(dir: &Path, target: &str) -> Result<Value> {
    let station = station_at(dir)?;
    let member = lock(&station.group).group_id().is_some();
    let (addresses, target, name) = station
        .nearby_row(target)
        .ok_or_else(|| refused("item-unknown"))?;
    station.forget_refusal();
    runtime().block_on(async {
        let asked = match (&target, member) {
            (Target::Device(device), true) => station.invite_at(&addresses, device, &name).await,
            (Target::Group(_), true) => return Err(refused("invalid")),
            _ => station.ask_at(&addresses, target, &name).await,
        };
        asked.map_err(|_| refused("unreachable"))
    })
}

/// Test hook: ask to join the group of device `device` at `address`, for a device the LAN
/// search cannot see (an emulator behind NAT). Only the apps' test-hook builds call it. The
/// answering certificate must be `device`'s; the digits and approval are the normal ones. Asked
/// again once `device` is a member, it saves `address` as that member's reach hint instead.
pub(crate) fn ask_address(dir: &Path, address: &str, device: &str) -> Result<Value> {
    ask_address_on(&station_at(dir)?, address, device)
}

fn ask_address_on(station: &Arc<Station>, address: &str, device: &str) -> Result<Value> {
    let address: SocketAddr = address.parse().map_err(|_| refused("invalid"))?;
    if device.len() != 64 || !device.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(refused("invalid"));
    }
    let device = device.to_owned();
    // Already a member: the address becomes its reach hint, as the LAN search would give it.
    let mut g = lock(&station.group);
    if g.is_member(&device) {
        g.record_hint(&device, address)?;
        return Ok(json!({"ok": true, "hint": true}));
    }
    drop(g);
    runtime()
        .block_on(station.ask_at(&[address], Target::Device(device), "the host"))
        .map_err(|_| refused("unreachable"))
}

pub(crate) fn cancel(dir: &Path, request: &str) -> Result<bool> {
    Ok(station_at(dir)?.cancel(request))
}

/// The owner's pick on an incoming request (`None` for Reject).
pub(crate) fn decide(
    dir: &Path,
    request: &str,
    pick: Option<u8>,
    group_name: Option<String>,
) -> Result<Value> {
    let station = station_at(dir)?;
    let decision = runtime()
        .block_on(station.decide(request, pick, group_name))
        .map_err(|_| refused("invalid"))?;
    Ok(json!({"ok": true, "decision": decision.as_str()}))
}

/// Sign `leave`, `remove`, `rename-group` or `rename-device` through the station, inside the
/// runtime its sync task needs.
fn change(dir: &Path, act: impl FnOnce(&Arc<Station>) -> Result<()>) -> Result<Value> {
    let station = station_at(dir)?;
    let _entered = runtime().enter();
    act(&station).map_err(|_| refused("action-failed"))?;
    Ok(json!({"ok": true}))
}

pub(crate) fn leave(dir: &Path) -> Result<Value> {
    change(dir, |station| station.leave())
}

pub(crate) fn remove(dir: &Path, device: &DeviceId) -> Result<Value> {
    change(dir, |station| station.remove(device))
}

pub(crate) fn rename_group(dir: &Path, name: &str) -> Result<Value> {
    change(dir, |station| station.rename_group(name))
}

pub(crate) fn rename_device(dir: &Path, name: &str) -> Result<Value> {
    let reply = change(dir, |station| station.rename_device(name))?;
    if let (Some(device), Some(name)) = (
        device().as_mut(),
        mss_transport::group::joins::clean_name(name),
    ) {
        device.name = name;
    }
    Ok(reply)
}

/// Serve join steps and sync on `port` and announce this device, while the app is in the
/// foreground.
pub(crate) fn listen_start(dir: &Path, port: u16) -> Result<()> {
    let station = station_at(dir)?;
    let mut slot = device();
    let device = slot.as_mut().context("device not open")?;
    if device.listener.is_none() {
        let _entered = runtime().enter();
        device.listener = Some(listen::Listener::start(
            station,
            SocketAddr::from((std::net::Ipv4Addr::UNSPECIFIED, port)),
            &device.name,
            device.kind,
            refresh_announcement,
        )?);
    }
    Ok(())
}

/// Withdraw the announcement and close the listener (its requests end with their
/// connections), and cancel this device's own waiting ask or invite.
pub(crate) fn listen_stop() {
    let Some((listener, station)) = device()
        .as_mut()
        .map(|device| (device.listener.take(), device.station.clone()))
    else {
        return;
    };
    if let Some(listener) = listener {
        runtime().block_on(listener.stop());
    }
    let status = station.status(&Default::default(), false);
    if let Some(request) = status["outgoing"]["request"].as_str() {
        station.cancel(request);
    }
}

/// Connect to member `certificate` at `address` as this device and sync first. A member that
/// refuses gives its code (`removed`, `not-member`); a counted removal makes this device alone.
pub(crate) async fn connect(
    address: SocketAddr,
    certificate: &[u8],
) -> Result<(quinn::Endpoint, quinn::Connection)> {
    let station = station()?;
    let identity = lock(&station.group).identity().clone();
    let (endpoint, connection) = mss_transport::connect_as(address, certificate, &identity).await?;
    let verdict = station
        .contact(&device_id_of(certificate), &connection, address)
        .await?;
    if !verdict.ok {
        connection.close(0u32.into(), b"refused");
        let code = match verdict.reason.as_deref() {
            Some("removed") => "removed",
            _ => "not-member",
        };
        return Err(refused(code));
    }
    Ok((endpoint, connection))
}

/// This device's key, for a finder that proves it (`reach::find_as`), and the group's reach key.
pub(crate) fn identity() -> Result<(ServerIdentity, Option<[u8; 32]>)> {
    let station = station()?;
    let g = lock(&station.group);
    Ok((g.identity().clone(), g.reach_key()))
}

/// What member `id` reported of itself in its status: Tailscale names, Wake addresses and
/// every address it can be reached at.
pub(crate) fn record_reported(id: &DeviceId, reported: mss_transport::reach_hints::Reported) {
    if let Ok(station) = station()
        && let Err(error) = lock(&station.group).record_reported(id, reported)
    {
        eprintln!("group: hints not saved: {error:#}");
    }
}

/// A reported device kind from the app: a phone, a tablet or a TV.
fn app_kind(kind: &str) -> Result<DeviceKind> {
    match DeviceKind::parse(kind) {
        Some(kind @ (DeviceKind::Phone | DeviceKind::Tablet | DeviceKind::Tv)) => Ok(kind),
        _ => Err(refused("invalid")),
    }
}

/// A member's device id: 64 lowercase hex digits.
fn device_id(text: &str) -> Result<DeviceId> {
    if text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        Ok(text.to_owned())
    } else {
        Err(refused("invalid"))
    }
}

/// The JNI surface (`app.mygs.receiver.Native`). Calls that touch the network block, so the app
/// runs them off the main thread. Each returns JSON: the result, or `{ok:false, code}`.
mod jni_calls {
    use super::*;

    fn reply(env: &mut JNIEnv, result: Result<Value>) -> jstring {
        let text = result.unwrap_or_else(|error| failure(&error)).to_string();
        env.new_string(text)
            .map(|s| s.into_raw())
            .unwrap_or(std::ptr::null_mut())
    }
    fn text(env: &mut JNIEnv, value: &JString, limit: usize) -> Result<String> {
        let text: String = env.get_string(value)?.into();
        anyhow::ensure!(text.len() <= limit, "text too long");
        Ok(text)
    }
    fn dir(env: &mut JNIEnv, value: &JString) -> Result<PathBuf> {
        let dir = PathBuf::from(text(env, value, 4096)?);
        anyhow::ensure!(dir.is_absolute(), "the files directory must be absolute");
        Ok(dir)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_app_mygs_receiver_Native_groupInit(
        mut env: JNIEnv,
        _class: JClass,
        dir_path: JString,
        name: JString,
        kind: JString,
    ) -> jstring {
        let result = (|| {
            let dir = dir(&mut env, &dir_path)?;
            let name = text(&mut env, &name, 256)?;
            let kind = app_kind(&text(&mut env, &kind, 16)?)?;
            init(&dir, &name, kind)
        })();
        reply(&mut env, result)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_app_mygs_receiver_Native_groupWait(
        mut env: JNIEnv,
        _class: JClass,
        dir_path: JString,
        seen: jlong,
        timeout_ms: jlong,
    ) -> jstring {
        let result = (|| {
            let dir = dir(&mut env, &dir_path)?;
            let timeout = Duration::from_millis(timeout_ms.clamp(0, 60_000) as u64);
            wait(&dir, seen as u64, timeout)
        })();
        reply(&mut env, result)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_app_mygs_receiver_Native_groupNearby(
        mut env: JNIEnv,
        _class: JClass,
        dir_path: JString,
    ) -> jstring {
        let result = (|| nearby(&dir(&mut env, &dir_path)?))();
        reply(&mut env, result)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_app_mygs_receiver_Native_groupAskAddress(
        mut env: JNIEnv,
        _class: JClass,
        dir_path: JString,
        address: JString,
        device: JString,
    ) -> jstring {
        let result = (|| {
            let dir = dir(&mut env, &dir_path)?;
            let address = text(&mut env, &address, 64)?;
            let device = text(&mut env, &device, 128)?;
            ask_address(&dir, &address, &device)
        })();
        reply(&mut env, result)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_app_mygs_receiver_Native_groupAsk(
        mut env: JNIEnv,
        _class: JClass,
        dir_path: JString,
        target: JString,
    ) -> jstring {
        let result = (|| {
            let dir = dir(&mut env, &dir_path)?;
            let target = text(&mut env, &target, 128)?;
            ask(&dir, &target)
        })();
        reply(&mut env, result)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_app_mygs_receiver_Native_groupCancel(
        mut env: JNIEnv,
        _class: JClass,
        dir_path: JString,
        request: JString,
    ) -> jboolean {
        let result = (|| {
            let dir = dir(&mut env, &dir_path)?;
            let request = text(&mut env, &request, 64)?;
            cancel(&dir, &request)
        })();
        u8::from(result.unwrap_or(false))
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_app_mygs_receiver_Native_groupDecide(
        mut env: JNIEnv,
        _class: JClass,
        dir_path: JString,
        request: JString,
        pick: jint,
        group_name: JString,
    ) -> jstring {
        let result = (|| {
            let dir = dir(&mut env, &dir_path)?;
            let request = text(&mut env, &request, 64)?;
            let pick = match pick {
                -1 => None,
                0..=99 => Some(pick as u8),
                _ => return Err(refused("invalid")),
            };
            let group_name = if group_name.is_null() {
                None
            } else {
                Some(text(&mut env, &group_name, 256)?)
            };
            decide(&dir, &request, pick, group_name)
        })();
        reply(&mut env, result)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_app_mygs_receiver_Native_groupLeave(
        mut env: JNIEnv,
        _class: JClass,
        dir_path: JString,
    ) -> jstring {
        let result = (|| leave(&dir(&mut env, &dir_path)?))();
        reply(&mut env, result)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_app_mygs_receiver_Native_groupRemove(
        mut env: JNIEnv,
        _class: JClass,
        dir_path: JString,
        member: JString,
    ) -> jstring {
        let result = (|| {
            let dir = dir(&mut env, &dir_path)?;
            let member = device_id(&text(&mut env, &member, 64)?)?;
            remove(&dir, &member)
        })();
        reply(&mut env, result)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_app_mygs_receiver_Native_groupRename(
        mut env: JNIEnv,
        _class: JClass,
        dir_path: JString,
        name: JString,
    ) -> jstring {
        let result = (|| {
            let dir = dir(&mut env, &dir_path)?;
            let name = text(&mut env, &name, 256)?;
            rename_group(&dir, &name)
        })();
        reply(&mut env, result)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_app_mygs_receiver_Native_deviceRename(
        mut env: JNIEnv,
        _class: JClass,
        dir_path: JString,
        name: JString,
    ) -> jstring {
        let result = (|| {
            let dir = dir(&mut env, &dir_path)?;
            let name = text(&mut env, &name, 256)?;
            rename_device(&dir, &name)
        })();
        reply(&mut env, result)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_app_mygs_receiver_Native_listenStart(
        mut env: JNIEnv,
        _class: JClass,
        dir_path: JString,
        port: jint,
    ) -> jboolean {
        let result = (|| {
            let dir = dir(&mut env, &dir_path)?;
            let port = u16::try_from(port).map_err(|_| refused("invalid"))?;
            listen_start(&dir, port)
        })();
        if let Err(error) = &result {
            eprintln!("group: listener not started: {error:#}");
        }
        u8::from(result.is_ok())
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_app_mygs_receiver_Native_listenStop(_env: JNIEnv, _class: JClass) {
        listen_stop();
    }
}

/// Test hosts: one device for the whole test process, and a host that counts it a member.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// The device the tests connect as, opened once in a private temp directory.
    pub(crate) fn device() -> PathBuf {
        static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
        let dir = DIR
            .get_or_init(|| tempfile::tempdir().expect("temp dir"))
            .path()
            .to_owned();
        init(&dir, "Test phone", DeviceKind::Phone).expect("test device");
        dir
    }

    /// A host endpoint on loopback; the test device is open first, so clients can connect.
    pub(crate) fn bind_host(identity: &ServerIdentity) -> Result<quinn::Endpoint> {
        device();
        mss_transport::bind_server("127.0.0.1:0".parse()?, identity)
    }

    /// The next connection, after the host counted it a member.
    pub(crate) async fn accept(server: &quinn::Endpoint) -> Result<quinn::Connection> {
        let connection = server.accept().await.context("server closed")?.await?;
        answer_hello(&connection).await?;
        Ok(connection)
    }

    /// Answer the caller's `group.hello`: a member, nothing to sync.
    pub(crate) async fn answer_hello(connection: &quinn::Connection) -> Result<()> {
        let (mut send, mut recv) = connection.accept_bi().await?;
        let hello: Value = mss_transport::read_json(&mut recv).await?;
        anyhow::ensure!(hello["type"] == "group.hello", "expected group.hello");
        mss_transport::write_json(&mut send, &json!({"ok": true})).await?;
        send.finish()?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "group_tests.rs"]
mod tests;
