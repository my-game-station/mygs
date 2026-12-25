//! Other devices of the group: the QUIC connection and feature requests (`links` keeps it).
use super::*;

/// A connection to member `device` that accepted this device (`group::connect`). The LAN is
/// not searched again within a minute of a miss, unless this device moved.
pub(super) async fn connection(
    device: &str,
) -> Result<(
    mss_transport::quinn::Endpoint,
    mss_transport::quinn::Connection,
)> {
    connect(device, true).await
}
/// [`connection`]; a miss counts as "not found" only with `waited`, when the user waits for it.
async fn connect(
    device: &str,
    waited: bool,
) -> Result<(
    mss_transport::quinn::Endpoint,
    mss_transport::quinn::Connection,
)> {
    let here = local_addresses();
    let now = std::time::Instant::now();
    let lan = !absent_recently(device, now, &here);
    match group::connect(device, lan).await {
        Ok(connected) => Ok(connected),
        Err(error) => {
            if waited && lan && error.downcast_ref::<TypedError>().is_none() {
                mark_absent(device, now, here);
            }
            Err(error)
        }
    }
}
/// A request on a member connection: the action alone, the caller is its certificate.
pub(super) fn request(action: Value) -> Value {
    json!({"version": 1, "action": action})
}
/// Members not found by a LAN search, when, and this device's addresses then. A member
/// found absent is not asked for again for a minute on the same network, so a library with
/// offline hosts does not wait on each one.
pub(super) static ABSENT: Mutex<Vec<(String, std::time::Instant, Vec<std::net::IpAddr>)>> =
    Mutex::new(vec![]);
pub(super) const ABSENT_FOR: Duration = Duration::from_secs(60);
/// This device's interface addresses, sorted: a change means it joined or left a network.
pub(super) fn local_addresses() -> Vec<std::net::IpAddr> {
    let mut addresses: Vec<_> = mygs_discovery::find::interfaces()
        .into_iter()
        .map(|i| i.ip)
        .collect();
    addresses.sort_unstable();
    addresses
}
pub(super) fn absent_recently(
    id: &str,
    now: std::time::Instant,
    here: &[std::net::IpAddr],
) -> bool {
    let Ok(mut absent) = ABSENT.lock() else {
        return false;
    };
    absent.retain(|(_, at, _)| now.saturating_duration_since(*at) < ABSENT_FOR);
    absent
        .iter()
        .any(|(host, _, then)| host == id && then.as_slice() == here)
}
pub(super) fn clear_absent(id: &str) {
    if let Ok(mut absent) = ABSENT.lock() {
        absent.retain(|(host, _, _)| host != id);
    }
}
pub(super) fn mark_absent(id: &str, now: std::time::Instant, here: Vec<std::net::IpAddr>) {
    if let Ok(mut absent) = ABSENT.lock() {
        absent.retain(|(host, _, _)| host != id);
        if absent.len() < 64 {
            absent.push((id.to_owned(), now, here));
        }
    }
}
pub(super) async fn remote(device: &str, action: Value) -> Result<Value> {
    let reply = remote_reply(device, action, Duration::from_secs(30)).await?;
    ensure!(
        reply["ok"] == true,
        "{}",
        reply["message"].as_str().unwrap_or("remote request failed")
    );
    Ok(reply)
}
/// Read `device`'s status for what it reports of itself, with nobody waiting for it.
async fn background_status(device: &str) -> Result<()> {
    let (_endpoint, connection) = connect(device, false).await?;
    let status = request(json!({"type": "status"}));
    let reply: Value = mss_transport::request(&connection, &status).await?;
    connection.close(0u32.into(), b"done");
    super::group::report(device, &reply);
    Ok(())
}
/// One action on member `device` and its reply as sent, refusals included.
pub(super) async fn remote_reply(device: &str, action: Value, limit: Duration) -> Result<Value> {
    tokio::time::timeout(limit, async {
        let status = action["type"] == "status";
        let (_endpoint, connection) = connection(device).await?;
        let reply: Value = mss_transport::request(&connection, &request(action)).await?;
        connection.close(0u32.into(), b"done");
        if status {
            super::group::report(device, &reply);
        }
        Ok(reply)
    })
    .await
    .context("host timed out")?
}

pub(super) async fn feature(payload: &Value) -> Result<Value> {
    let image = payload["method"] == "GET" && payload["path"].as_str().is_some_and(is_art_path);
    if !image {
        return feature_uncached(payload).await;
    }
    let key = Sha256::digest(format!("{}:{}", host(payload), payload["path"]))
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let dir = root().join("art");
    let file = dir.join(format!("{key}.json"));
    art_cache::trim_when_due(&dir);
    match payload["cache"].as_str() {
        Some("first") => {
            if let Some(value) = art_cache::first(&file) {
                return Ok(value);
            }
        }
        // The host is offline: only what is kept, never a wait for its search.
        Some("only") => {
            return art_cache::first(&file).context("art not kept while its host is offline");
        }
        Some("revalidate") => {
            let kept = art_cache::kept(&file);
            let mut asked = payload.clone();
            if let Some(etag) = kept.as_ref().and_then(|kept| kept["etag"].as_str()) {
                asked["if_none_match"] = json!(etag);
            }
            return art_cache::revalidated(&dir, &file, kept, feature_uncached(&asked).await);
        }
        // Downloaded to its file only: the app asks for it when its tile is seen.
        Some("warm") => {
            if !file.exists() {
                art_reply(&dir, &file, feature_uncached(payload).await)?;
            }
            return Ok(Value::Null);
        }
        _ => {}
    }
    art_reply(&dir, &file, feature_uncached(payload).await)
}
/// The art cache around one fetch: a fetched image is kept in `file`; a failed fetch is
/// answered from it, so an offline host still shows its art, except a definite not-found,
/// which removes the entry.
pub(super) fn art_reply(
    dir: &std::path::Path,
    file: &std::path::Path,
    fetched: Result<Value>,
) -> Result<Value> {
    match fetched {
        Ok(value) => {
            if value["dataUrl"].is_string() {
                // Cache failures must not discard a successfully fetched image.
                let _ = (|| -> Result<()> {
                    use std::io::Write;
                    std::fs::create_dir_all(dir)?;
                    ensure!(
                        !std::fs::symlink_metadata(dir)?.file_type().is_symlink(),
                        "unsafe art directory"
                    );
                    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
                    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
                    temp.as_file()
                        .set_permissions(std::fs::Permissions::from_mode(0o600))?;
                    temp.write_all(&serde_json::to_vec(&value)?)?;
                    temp.persist(file)?;
                    Ok(())
                })();
            }
            Ok(value)
        }
        Err(error) => {
            // The host answered that it has no such picture: the cached one is stale (a
            // stand-in it no longer serves), so it goes, and the app is told.
            if error
                .downcast_ref::<TypedError>()
                .is_some_and(|typed| typed.code == "not-found")
            {
                let _ = std::fs::remove_file(file);
                return Err(error);
            }
            if let Ok(bytes) = private_read(file, 45 * 1024 * 1024)
                && let Ok(mut value) = serde_json::from_slice::<Value>(&bytes)
            {
                value["cached"] = json!(true);
                return Ok(value);
            }
            Err(error)
        }
    }
}
/// `/mygs/v1/controllers/<id>/test`: a controller test page reads this many times a second.
pub(super) fn is_pad_test_path(path: &str) -> bool {
    path.strip_prefix("/mygs/v1/controllers/")
        .is_some_and(|rest| rest.ends_with("/test"))
}

pub(super) fn is_art_path(path: &str) -> bool {
    path.starts_with("/mygs/v1/art/")
}

/// `/mygs/v1/extensions/<id>/icon/<key>`: the one route whose reply may be an SVG.
pub(super) fn is_icon_path(path: &str) -> bool {
    path.strip_prefix("/mygs/v1/extensions/")
        .is_some_and(|rest| rest.split('/').nth(1) == Some("icon"))
}
/// The job routes whose refusals carry a contract code in `error`: the generic jobs, an
/// extension's item jobs, and a paired device's install, uninstall, resume and cancel.
pub(super) fn is_job_path(path: &str) -> bool {
    path.starts_with("/mygs/v1/jobs")
        || path.starts_with("/mygs/v1/jobs/")
        || (path.starts_with("/mygs/v1/games/") && path.contains("/jobs/"))
}

pub(super) fn decode_job_feature(response: FeatureResponse) -> Result<Value> {
    let status = response.header.status;
    if status < 400 {
        return decode(response);
    }
    let reply: Value = serde_json::from_slice(&response.body).context("invalid job refusal")?;
    let code = reply["error"].as_str().context("invalid job refusal")?;
    let category = match code {
        "not-found" if status == 404 => "unsupported",
        "not-found" => bail!("host returned {status} for the job request"),
        "owner-only"
        | "bad-body"
        | "body-too-large"
        | "remote-install-off"
        | "remote-uninstall-off" => "unsupported",
        "extension-unavailable" => "temporary",
        "extension-disabled" | "update-required" | "action-failed" | "busy" | "job-active"
        | "job-refused" => "conflict",
        _ => "internal",
    };
    let error = TypedError::from_reply(&json!({
        "message": reply["message"].as_str().unwrap_or("The host could not complete the job request"),
        "error": {"code": code, "category": category}
    })).context("invalid job refusal")?;
    Err(error.into())
}

pub(super) async fn feature_uncached(payload: &Value) -> Result<Value> {
    let request = FeatureRequest {
        request_id: 1,
        method: text(payload, "method")?.into(),
        path: text(payload, "path")?.into(),
        body: payload.get("body").cloned(),
        if_none_match: payload["if_none_match"].as_str().map(str::to_owned),
    };
    request.validate()?;
    let job = is_job_path(&request.path);
    let decode = |reply| {
        if job {
            decode_job_feature(reply)
        } else {
            decode_as(reply, is_icon_path(&request.path))
        }
    };
    let test = is_pad_test_path(&request.path);
    if host(payload) == "local" {
        // Absent client uses the daemon's legitimate local desktop scope.
        let payload = json!({
            "method": request.method,
            "path": request.path,
            "body": request.body,
            "if_none_match": request.if_none_match,
        });
        let deadline = request.deadline().max(Duration::from_secs(30));
        let reply = decode(local_within("api.sock", payload, deadline).await?);
        // Only a live pad is under test. One that is gone or in a game must not keep the
        // others from leaving the page.
        if test && reply.as_ref().is_ok_and(|r| r["state"] == "live") {
            crate::navigation::hold_for_test();
        }
        return reply;
    }
    // Only paired hosts share the permits: an offline one holds its permit for the whole
    // search, and this device's own host must not wait behind it. An answer can take minutes
    // and has a connection of its own, so it takes none from the others.
    let permits = FEATURES.get_or_init(|| tokio::sync::Semaphore::new(4));
    let _permit = if request.answers_question() {
        None
    } else {
        Some(permits.acquire().await?)
    };
    let device = host(payload);
    // A controller test shows live input: a late reading is dropped and the next one asked for.
    let (limit, reply_limit, late) = if test {
        let seconds = Duration::from_secs;
        (seconds(7), seconds(2), "host timed out")
    } else {
        (request.deadline(), request.deadline(), "feature timed out")
    };
    let payload = &self::request(json!({"type": "feature", "request": request}));
    let exchange = |connection: mss_transport::quinn::Connection| async move {
        let exchange = async {
            let (mut send, mut recv) = connection.open_bi().await?;
            mss_transport::write_json(&mut send, payload).await?;
            send.finish()?;
            let reply = mss_transport::feature::read_response(&mut recv).await?;
            ensure!(reply.header.request_id == 1, "feature correlation mismatch");
            Ok::<_, anyhow::Error>(reply)
        };
        tokio::time::timeout(reply_limit, exchange)
            .await
            .context(late)?
    };
    let asked = async {
        if request.method == "GET" {
            return links::read(device, exchange).await;
        }
        // The host ends a whole connection when one request on it fails in some ways, which
        // must not stop a change half way: each has its own.
        let (_endpoint, connection) = connection(device).await?;
        let reply = exchange(connection.clone()).await;
        connection.close(0u32.into(), b"done");
        reply
    };
    let reply = tokio::time::timeout(limit, asked).await.context(late)??;
    if request.path == "/mygs/v1/library" && matches!(reply.header.status, 200 | 304) {
        // Wake details off the critical path: the library returns now, the status probe follows.
        let device = device.to_owned();
        tokio::spawn(async move {
            // It connects first, which takes a while over a VPN; nobody waits for this.
            let limit = Duration::from_secs(8);
            let _ = tokio::time::timeout(limit, background_status(&device)).await;
        });
    }
    decode(reply)
}

pub(super) async fn test_connection(device: &str) -> Result<Value> {
    use mss_transport::connection_test;
    let (_endpoint, peer) =
        tokio::time::timeout(Duration::from_secs(8), connection(device)).await??;
    let status: Value = mss_transport::request(&peer, &request(json!({"type":"status"}))).await?;
    ensure!(
        connection_test::supported(&status, connection_test::CAPABILITY),
        "connection-test-unavailable"
    );
    let report = connection_test::run(&peer, &Value::Null).await;
    peer.close(0u32.into(), b"done");
    let reply = match report {
        Ok(report) => json!({"ok":true,"report":report}),
        Err(error) => {
            let reason = error
                .downcast_ref::<connection_test::Refusal>()
                .copied()
                .unwrap_or(connection_test::Refusal::ConnectionTestUnavailable)
                .code();
            json!({"ok":false,"reason":reason})
        }
    };
    Ok(reply)
}
