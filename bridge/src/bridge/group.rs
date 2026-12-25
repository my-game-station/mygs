//! The trusted group from the bridge's side. The host owns the group; the bridge asks its
//! control socket for this device's key (`group.device-key`, held in memory only) and for what
//! reaching one member takes (`group.peer`). A connection to a member proves this device's key,
//! says `group.hello` with no group (the host's worker is the only one that syncs and writes
//! `group.json`) and reads the member's verdict.
use super::*;
use mss_transport::{ServerIdentity, quinn, reach};

/// The `group.*` actions the app calls; each goes to the control socket as it is. The bridge's
/// own `group.device-key`, `group.peer` and `group.sync` are not among them.
pub(super) const ACTIONS: &[&str] = &[
    "group.status",
    "group.nearby",
    "group.ask",
    "group.invite",
    "group.cancel",
    "group.decide",
    "group.leave",
    "group.remove",
    "group.rename",
    "device.rename",
];

const LOCAL: Duration = Duration::from_secs(5);
/// One search for a member, every hint at once (`reach::find_as`).
const FIND_DEADLINE: Duration = Duration::from_secs(6);
const HELLO: Duration = Duration::from_secs(10);
/// A `removed` verdict carries the signed removal and its past (the host's group frame limit).
const MAX_VERDICT: usize = 8 << 20;

static KEY: Mutex<Option<Arc<ServerIdentity>>> = Mutex::new(None);

/// This device's key, fetched once per process and dropped whenever the host may have made a
/// new one: this device left (`group.leave`), a member answered `removed` or
/// `update-required`, or it still answered `not-member` after a sync.
pub(crate) async fn device_key() -> Result<Arc<ServerIdentity>> {
    if let Some(key) = KEY.lock().ok().and_then(|key| key.clone()) {
        return Ok(key);
    }
    let reply = control_within(json!({}), "group.device-key", LOCAL).await?;
    let part = |name: &str| {
        reply[name]
            .as_str()
            .and_then(|hex| mss_transport::cursor::unhex(hex).ok())
            .context("invalid device key")
    };
    let key = Arc::new(ServerIdentity::from_parts(
        part("certificate")?,
        part("key")?,
    )?);
    if let Ok(mut held) = KEY.lock() {
        *held = Some(key.clone());
    }
    Ok(key)
}

pub(super) fn forget_key() {
    if let Ok(mut held) = KEY.lock() {
        *held = None;
    }
}

/// One of [`ACTIONS`] on the control socket as it is. A leave gives this device a new key, so
/// the cached one goes; the links of devices that are no longer members close.
pub(super) async fn forward(op: &str, payload: Value) -> Result<Value> {
    let device = payload["device"].clone();
    let reply = control(payload, op).await?;
    match op {
        "group.leave" => {
            forget_key();
            links::close(|_| true);
        }
        "group.remove" => links::close(|id| device == id),
        "group.status" => close_absent(&reply),
        _ => {}
    }
    Ok(reply)
}

/// Close the links of devices this `group.status` reply no longer lists.
fn close_absent(status: &Value) {
    let members = status["group"]["members"].as_array();
    links::close(|id| !members.is_some_and(|all| all.iter().any(|member| member["id"] == id)));
}

/// What reaching one member takes, from `group.peer`.
pub(super) struct Peer {
    pub(super) certificate: Vec<u8>,
    pub(super) hints: reach::Hints,
    /// The network cards it can be woken on, as its status last reported them.
    pub(super) wake: Vec<String>,
}

pub(super) async fn peer(device: &str) -> Result<Peer> {
    let reply = control_within(json!({ "device": device }), "group.peer", LOCAL).await?;
    let certificate = reply["certificate"]
        .as_str()
        .and_then(|hex| mss_transport::cursor::unhex(hex).ok())
        .filter(|der| !der.is_empty())
        .context("invalid member certificate")?;
    let reach_key = reply["reach_key"]
        .as_str()
        .and_then(|hex| mss_transport::cursor::unhex(hex).ok())
        .and_then(|key| <[u8; 32]>::try_from(key).ok());
    let texts = |key: &str| -> Vec<String> {
        reply["hints"][key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect()
    };
    let hints = reach::Hints {
        saved: None,
        reach: texts("addresses")
            .iter()
            .chain(&texts("reported"))
            .filter_map(|a| a.parse().ok())
            .collect(),
        names: texts("names"),
        lan: Some(std::net::SocketAddr::from((
            mygs_discovery::find::MDNS_GROUP,
            mygs_discovery::find::MDNS_PORT,
        ))),
        reach_key,
    };
    Ok(Peer {
        certificate,
        hints,
        wake: texts("wake"),
    })
}

/// Keep what member `device`'s status reply reported of itself (its Tailscale names and Wake
/// addresses) in the host's reach hints, in the background. Best effort: a later status
/// reports them again.
pub(super) fn report(device: &str, status: &Value) {
    if status["ok"] != true {
        return;
    }
    let payload = json!({
        "device": device,
        "reach": status["reach"],
        "reach_names": status["reach_names"],
        "wake_interfaces": status["wake_interfaces"],
    });
    tokio::spawn(async move {
        if let Err(error) = control_within(payload, "group.reported", LOCAL).await {
            mygs_library::log::line("group", &format!("reported hints not kept: {error:#}"));
        }
    });
}

/// Member `device` answered on its kept link: this host shows it online.
pub(super) fn answered(device: &str) {
    let payload = json!({ "device": device });
    tokio::spawn(async move {
        let _ = control_within(payload, "group.reported", LOCAL).await;
    });
}

/// A member's refusal of this device, typed by its code (`removed`, `not-member`).
fn refused(reason: &str) -> anyhow::Error {
    TypedError {
        category: "unsupported".into(),
        code: reason.into(),
        message: format!("The device refused this device: {reason}"),
        choice: None,
        take_over: None,
    }
    .into()
}

/// `group.hello` with no group, then the member's verdict.
async fn hello(connection: &quinn::Connection) -> Result<Value> {
    tokio::time::timeout(HELLO, async {
        let (mut send, mut recv) = connection.open_bi().await?;
        mss_transport::write_json(
            &mut send,
            &json!({"type": "group.hello", "group": null, "digest": ""}),
        )
        .await?;
        send.finish()?;
        mss_transport::read_bounded::<Value>(&mut recv, MAX_VERDICT)
            .await?
            .context("no verdict")
    })
    .await
    .context("hello timed out")?
}

/// A connection to member `device` that it accepted. A `not-member` verdict (the member has
/// not heard of this device yet) asks this host to sync toward it, then tries once more. So
/// does `removed`: the sync brings this host the signed removal, or the member a newer add.
pub(super) async fn connect(
    device: &str,
    lan: bool,
) -> Result<(quinn::Endpoint, quinn::Connection)> {
    let mut synced = false;
    let mut removed = false;
    loop {
        let mut peer = match peer(device).await {
            Err(_) if removed => {
                forget_key();
                return Err(refused("removed"));
            }
            peer => peer?,
        };
        if !lan {
            peer.hints.lan = None;
        }
        let key = device_key().await?;
        let reached = reach::find_as(&peer.hints, &peer.certificate, FIND_DEADLINE, &key).await?;
        let verdict = hello(&reached.connection).await?;
        if verdict["ok"] == true {
            return Ok((reached.endpoint, reached.connection));
        }
        reached.connection.close(0u32.into(), b"done");
        let reason = verdict["reason"].as_str().unwrap_or("not-member");
        match reason {
            "not-member" | "removed" if !synced => {
                synced = true;
                removed = reason == "removed";
                // A sync that does not finish in time still leaves the retry to tell.
                let _ =
                    control_within(json!({ "device": device }), "group.sync", FIND_DEADLINE * 2)
                        .await;
                if removed {
                    // This host may have a new key now.
                    forget_key();
                }
            }
            "removed" | "update-required" | "not-member" => {
                forget_key();
                return Err(refused(reason));
            }
            _ => return Err(refused(reason)),
        }
    }
}

/// The other members of the group, as the app lists devices: `[{id, name}]`. Empty when
/// this device is alone, `None` when its host does not answer.
pub(super) async fn members() -> Option<Vec<Value>> {
    let status = control_within(json!({}), "group.status", LOCAL)
        .await
        .ok()?;
    close_absent(&status);
    let members = status["group"]["members"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|member| member["this"] != true)
        .filter_map(|member| {
            Some(json!({"id": member["id"].as_str()?, "name": member["name"].as_str()?}))
        })
        .collect();
    Some(members)
}

/// What `myclient` reads from stdin: the certificate it pins, this device's key and, for a
/// self-stream, its one-time grant. Never argv, never a file.
pub(super) async fn receiver_bootstrap(
    certificate: &[u8],
    grant: Option<Value>,
) -> Result<Vec<u8>> {
    let key = device_key().await?;
    let hex = mss_transport::cursor::hex;
    let mut bootstrap = json!({
        "certificate": hex(certificate),
        "identity": {
            "certificate": hex(key.certificate_der()),
            "key": hex(key.private_key_der()),
        },
    });
    if let Some(grant) = grant {
        bootstrap["grant"] = grant;
    }
    Ok(serde_json::to_vec(&bootstrap)?)
}
