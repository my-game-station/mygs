//! The host's local sockets: control requests, replies and their typed errors.
use super::*;

pub(super) fn runtime() -> Result<PathBuf> {
    let p = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is unset")?)
        .join(crate::instance()?.daemon_directory);
    ensure!(p.is_absolute(), "invalid runtime path");
    Ok(p)
}
pub(super) fn check_socket(path: &Path) -> Result<()> {
    let uid = unsafe { libc::geteuid() };
    let mut current = PathBuf::new();
    for c in path.components() {
        ensure!(
            !matches!(c, std::path::Component::ParentDir),
            "socket traversal"
        );
        current.push(c);
        let m = std::fs::symlink_metadata(&current)?;
        ensure!(!m.file_type().is_symlink(), "socket symlink");
        if current == path {
            ensure!(
                m.file_type().is_socket() && m.uid() == uid && m.mode() & 0o077 == 0,
                "unsafe socket"
            )
        } else {
            ensure!(
                m.is_dir() && (m.mode() & 0o022 == 0 || m.mode() & 0o1000 != 0),
                "unsafe socket ancestor"
            )
        }
    }
    let m = std::fs::metadata(path.parent().context("socket parent missing")?)?;
    ensure!(
        m.uid() == uid && m.mode() & 0o077 == 0,
        "socket directory must be private"
    );
    Ok(())
}
#[derive(Deserialize)]
pub(super) struct LocalHeader {
    status: u16,
    content_type: String,
    length: u32,
    etag: Option<String>,
}
pub(super) async fn read_local<R: tokio::io::AsyncRead + Unpin>(
    r: &mut R,
) -> Result<FeatureResponse> {
    let h: LocalHeader = mss_transport::feature::read_header(r).await?;
    let header = FeatureReplyHeader {
        request_id: 1,
        status: h.status,
        content_type: h.content_type,
        length: h.length,
        etag: h.etag,
    };
    header.validate()?;
    let mut body = vec![0; header.length as usize];
    r.read_exact(&mut body).await?;
    let mut extra = [0];
    ensure!(
        r.read(&mut extra).await? == 0,
        "unexpected response trailer"
    );
    Ok(FeatureResponse { header, body })
}
pub(super) async fn local(socket: &str, request: Value) -> Result<FeatureResponse> {
    local_within(socket, request, Duration::from_secs(30)).await
}
pub(super) async fn local_within(
    socket: &str,
    request: Value,
    limit: Duration,
) -> Result<FeatureResponse> {
    local_within_owner(socket, request, limit, None).await
}

pub(super) async fn local_within_owner(
    socket: &str,
    request: Value,
    limit: Duration,
    expected_pid: Option<u32>,
) -> Result<FeatureResponse> {
    tokio::time::timeout(limit, async {
        let path = runtime()?.join(socket);
        check_socket(&path)?;
        let mut stream = tokio::net::UnixStream::connect(path).await?;
        ensure!(
            stream.peer_cred()?.uid() == unsafe { libc::geteuid() },
            "socket peer mismatch"
        );
        if let Some(pid) = expected_pid {
            ensure_owned_peer(&stream, pid)?;
        }
        let bytes = mss_transport::encode_control(&request)?;
        stream.write_all(&bytes).await?;
        stream.write_all(b"\n").await?;
        read_local(&mut stream).await
    })
    .await
    .context("local service timed out")?
}
pub(super) fn ensure_owned_peer(stream: &tokio::net::UnixStream, pid: u32) -> Result<()> {
    ensure!(
        stream
            .peer_cred()?
            .pid()
            .is_some_and(|peer| peer as u32 == pid),
        "backend is not owned by this application"
    );
    Ok(())
}
pub(super) fn decode(response: FeatureResponse) -> Result<Value> {
    decode_as(response, false)
}
/// `decode`; SVG is a picture only on the icon path (`svg_ok`), never for art.
pub(super) fn decode_as(response: FeatureResponse, svg_ok: bool) -> Result<Value> {
    decode_reply(response, svg_ok)
}

pub(super) async fn apply_live_settings(payload: &Value) -> Result<Value> {
    if payload["hostId"].as_str() != Some("local") {
        return Err(TypedError {
            category: "unsupported".into(),
            code: mygs_store_contract::codes::OWNER_ONLY.into(),
            message: "Only the host's owner can change this.".into(),
            choice: None,
            take_over: None,
        }
        .into());
    }
    let values = payload["values"].as_object().context(TypedError {
        category: "internal".into(),
        code: mygs_store_contract::codes::VALUE_INVALID.into(),
        message: "Invalid settings request.".into(),
        choice: None,
        take_over: None,
    })?;
    let response = local(
        "control.sock",
        json!({"type": "session.settings.apply", "values": values}),
    )
    .await
    .context(TypedError {
        category: "temporary".into(),
        code: mygs_store_contract::codes::CONNECTION_REQUIRED.into(),
        message: "Could not reach the host.".into(),
        choice: None,
        take_over: None,
    })?;
    decode_live_settings(response).context(TypedError {
        category: "internal".into(),
        code: mygs_store_contract::codes::STORE_FAILED.into(),
        message: "Could not read the host's settings reply.".into(),
        choice: None,
        take_over: None,
    })
}

fn decode_live_settings(response: FeatureResponse) -> Result<Value> {
    ensure!(
        response.header.status == 200,
        "unexpected live reply status"
    );
    ensure!(
        response.header.content_type == "application/json",
        "unexpected live reply content type"
    );
    let reply: Value = serde_json::from_slice(&response.body)?;
    let ok = reply["ok"].as_bool().context("missing live outcome")?;
    if !ok {
        ensure!(
            TypedError::from_reply(&reply).is_some(),
            "invalid live refusal"
        );
        if let Some(layer) = reply["error"].get("layer") {
            ensure!(
                matches!(
                    layer.as_str(),
                    Some("source" | "capture" | "device" | "encoder" | "game")
                ),
                "invalid live refusal layer"
            );
        }
    }
    // A pre-apply refusal has no result maps. An acknowledged transaction carries
    // all three, even after a partial refusal or a later error.
    let maps = ["applied", "values", "refused"];
    if ok || maps.iter().any(|key| reply.get(key).is_some()) {
        ensure!(
            maps.iter().all(|key| reply[*key].is_object()),
            "invalid live result maps"
        );
        ensure!(
            reply["refused"]
                .as_object()
                .is_some_and(|refused| refused.values().all(Value::is_string)),
            "invalid live refusal reasons"
        );
    }
    Ok(reply)
}

pub(super) fn decode_reply(response: FeatureResponse, svg_ok: bool) -> Result<Value> {
    let h = response.header;
    // Not modified (a request with `if_none_match`): nothing to read, whatever its type.
    if h.status == 304 {
        return Ok(Value::Null);
    }
    if h.status >= 400 {
        let message = format!(
            "host returned {}: {}",
            h.status,
            String::from_utf8_lossy(&response.body)
                .chars()
                .take(512)
                .collect::<String>()
        );
        // A 404 is typed by its status: older hosts answer it with a plain string body
        // (`{"error":"not-found"}`), which `TypedError::from_reply` does not read.
        if h.status == 404 {
            return Err(TypedError {
                category: "unsupported".into(),
                code: "not-found".into(),
                message,
                choice: None,
                take_over: None,
            }
            .into());
        }
        if h.status == 409
            && serde_json::from_slice::<Value>(&response.body)
                .is_ok_and(|body| body["error"] == "in-game")
        {
            return Err(TypedError {
                category: "conflict".into(),
                code: "in-game".into(),
                message,
                choice: None,
                take_over: None,
            }
            .into());
        }
        if let Ok(body) = serde_json::from_slice::<Value>(&response.body)
            && let Some(typed) = TypedError::from_reply(&body)
        {
            return Err(typed.into());
        }
        bail!("{message}")
    }
    if h.content_type.starts_with("image/") {
        ensure!(
            matches!(
                h.content_type.as_str(),
                "image/png" | "image/jpeg" | "image/webp"
            ) || (svg_ok && h.content_type == "image/svg+xml"),
            "unsupported image type"
        );
        return Ok(
            json!({"dataUrl":format!("data:{};base64,{}",h.content_type,base64::engine::general_purpose::STANDARD.encode(response.body)),"etag":h.etag}),
        );
    }
    if response.body.is_empty() {
        return Ok(Value::Null);
    }
    let v: Value = serde_json::from_slice(&response.body)?;
    if v["ok"] == false
        && let Some(typed) = TypedError::from_reply(&v)
    {
        return Err(typed.into());
    }
    ensure!(
        v["ok"] != false,
        "{}",
        v["error"]
            .as_str()
            .or(v["message"].as_str())
            .unwrap_or("backend rejected request")
    );
    Ok(v)
}
/// A host failure with its store code: `errors.rs` of the host writes
/// `{"ok":false,"message","error":{"category","code","message"},"choice"?}`. The desktop gets
/// `{message, code, category, choice?}` (`error_value`); the detail never leaves the host.
#[derive(Debug, Clone)]
pub(crate) struct TypedError {
    pub(crate) category: String,
    pub(crate) code: String,
    pub(crate) message: String,
    pub(crate) choice: Option<Value>,
    pub(crate) take_over: Option<Value>,
}
impl TypedError {
    pub(super) fn from_reply(reply: &Value) -> Option<Self> {
        let error = reply["error"].as_object()?;
        let word = |key: &str| {
            error
                .get(key)?
                .as_str()
                .filter(|word| {
                    !word.is_empty()
                        && word.len() <= 64
                        && word
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b == b'-' || b == b'_')
                })
                .map(str::to_owned)
        };
        let code = word("code")?;
        let take_over = match code.as_str() {
            mygs_store_contract::codes::GAME_WAITING
            | mygs_store_contract::codes::GAME_ON_OTHER_SCREEN
            | mygs_store_contract::codes::GAME_RUNNING_ELSEWHERE => error
                .get("game")
                .and_then(Value::as_str)
                .zip(error.get("device").and_then(Value::as_str))
                .map(|(game, device)| {
                    let mut details = json!({"game": game, "device": device});
                    if let (Some(game_id), Some(device_id)) = (
                        error.get("game_id").and_then(Value::as_str),
                        error.get("device_id").and_then(Value::as_str),
                    ) {
                        details["gameId"] = json!(game_id);
                        details["deviceId"] = json!(device_id);
                    }
                    // The host would admit this device to watch the game now.
                    if error.get("watchable") == Some(&json!(true)) {
                        details["watchable"] = json!(true);
                    }
                    // A host listing `join-v1`: the device offers Join, not Watch.
                    if error.get("joinable") == Some(&json!(true)) {
                        details["joinable"] = json!(true);
                    }
                    details
                }),
            _ => None,
        };
        let question = launch_question(&code, error);
        Some(Self {
            category: word("category")?,
            code,
            message: mss_transport::QualityRefusal::from_wire(&reply["error"])
                .map(|reason| reason.message())
                .or_else(|| reply["message"].as_str())
                .or(error.get("message").and_then(Value::as_str))
                .unwrap_or("The host could not complete this request")
                .to_owned(),
            choice: reply
                .get("choice")
                .filter(|choice| choice.is_object())
                .cloned()
                .or(question),
            take_over,
        })
    }
    fn value(&self, message: &str) -> Value {
        let mut value = json!({"message": message, "code": self.code, "category": self.category});
        if let Some(choice) = &self.choice {
            value["choice"] = choice.clone();
        }
        if let Some(take_over) = &self.take_over {
            value["takeOver"] = take_over.clone();
        }
        value
    }
}
/// The Cloud or route question a host asks a paired device with its refusal: the allowed
/// actions and, for a conflict, both sides and which answers keep a copy. Only the named keys pass; the desktop checks
/// each value (`cloudRecovery.ts`). An older host sends no actions and so no question.
fn launch_question(code: &str, error: &serde_json::Map<String, Value>) -> Option<Value> {
    use mygs_store_contract::codes;
    if !matches!(
        code,
        codes::CLOUD_CONFLICT | codes::CLOUD_UNAVAILABLE | codes::STANDALONE_FAILED
    ) {
        return None;
    }
    let mut question =
        json!({"choice": "paired_launch", "actions": error.get("actions")?.as_array()?});
    if let Some(reason) = error.get("reason").filter(|reason| reason.is_string()) {
        question["reason"] = reason.clone();
    }
    if let Some(backup) = error.get("backup").filter(|ids| ids.is_array()) {
        question["backup"] = backup.clone();
    }
    if let Some(sides) = error.get("choice").and_then(Value::as_object) {
        for key in ["local", "remote", "account"] {
            if let Some(value) = sides.get(key) {
                question[key] = value.clone();
            }
        }
    }
    Some(question)
}
impl std::fmt::Display for TypedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for TypedError {}

/// A failure that reached the desktop as text: a launcher's or a remote host's refusal
/// through the receiver, or an older host's reply. The store that wrote the launch code
/// types it; older hosts and the receiver name a held host and an open progress choice only
/// in text, so those few sentences are typed here, in one place.
pub(crate) fn text_error(text: &str) -> Option<TypedError> {
    // Launch failures carry the older Steam and Epic wire codes.
    if let Some((error, choice)) = mygs_store_steam::contract::launch_failure(text)
        .or_else(|| mygs_store_epic::launch_failure(text))
    {
        return Some(TypedError {
            category: serde_json::to_value(error.category)
                .ok()?
                .as_str()?
                .to_owned(),
            code: error.code,
            message: error.message,
            choice,
            take_over: None,
        });
    }
    // (sentence, category, code): the host before typed replies, the receiver's startup reply
    // and the host API's 409 code, and the progress choice of hosts before 12 November 2026.
    const OLDER: &[(&str, &str, &str)] = &[
        ("already owns this host", "conflict", "host-busy"),
        ("host busy", "conflict", "host-busy"),
        ("host-busy", "conflict", "host-busy"),
        // The host's bare reason while any device tests its connection; errors.ts has its words.
        ("connection-test-busy", "conflict", "connection-test-busy"),
        (
            "Choose which progress to keep",
            "conflict",
            "progress-unknown",
        ),
    ];
    OLDER
        .iter()
        .find(|(sentence, _, _)| text.contains(sentence))
        .map(|(_, category, code)| TypedError {
            category: (*category).into(),
            code: (*code).into(),
            message: text.into(),
            choice: None,
            take_over: None,
        })
}

/// The desktop's error for `error`: `{message, code, category, choice?}` when the host or
/// the store typed it, otherwise the plain sentence.
pub(crate) fn error_value(error: &anyhow::Error) -> Value {
    if let Some(failure) = error.downcast_ref::<crate::lifecycle::Failure>() {
        return failure.value();
    }
    let message = format!("{error:#}");
    match error
        .downcast_ref::<TypedError>()
        .cloned()
        .or_else(|| text_error(&message))
    {
        Some(typed) => typed.value(&message),
        None => Value::String(message),
    }
}

pub async fn control(payload: Value, kind: &str) -> Result<Value> {
    control_within(payload, kind, control_limit(kind)).await
}
pub(super) fn control_limit(kind: &str) -> Duration {
    if kind == "ask.answer" {
        return mss_transport::feature::ASK_ANSWER_TIMEOUT;
    }
    Duration::from_secs(
        if matches!(kind, "local.disc.mount" | "local.disc.unmount") {
            90
        } else if matches!(kind, "identity.art" | "identity.set") {
            // The host downloads the images these name.
            120
        } else if matches!(kind, "stop-game" | "cancel-local-preparation") {
            // The host waits up to 105 s for a local game's cleanup and Cloud upload.
            110
        } else if kind.starts_with("game.saves.") {
            // The host hashes the saves, and copies up to 2 GiB of them twice.
            300
        } else if kind == "start-local-game" {
            // The host first gives running downloads up to 20 s to reach a checkpoint.
            60
        } else {
            30
        },
    )
}
/// Match the socket peer PID to our Child, even if another daemon replaced its socket.
pub(super) async fn owned_control(kind: &str, pid: u32, limit: Duration) -> Result<Value> {
    decode(local_within_owner("control.sock", json!({"type":kind}), limit, Some(pid)).await?)
}
pub(super) fn owned_backend_pid() -> Result<u32> {
    let mut state = lock()?;
    let child = state
        .backend
        .as_mut()
        .context("backend is not owned by this application")?;
    ensure!(child.try_wait()?.is_none(), "owned backend has exited");
    child.id().context("owned backend has no PID")
}
pub(crate) async fn control_within(
    mut payload: Value,
    kind: &str,
    limit: Duration,
) -> Result<Value> {
    payload
        .as_object_mut()
        .context("object required")?
        .insert("type".into(), json!(kind));
    let response = local_within("control.sock", payload, limit).await?;
    match refusal_reply(kind, &response) {
        Some(reply) => Ok(reply),
        None => decode(response),
    }
}
/// The served pages, sources and store refuse with a code as text, beside fields the screen
/// needs (`installed`): that refusal is a normal reply (`API.md`). `decode` would keep the
/// text alone. A typed refusal (`error` an object) stays an error, as for every other op.
fn refusal_reply(kind: &str, response: &FeatureResponse) -> Option<Value> {
    let family = kind == "extensions.install"
        || ["settings.page.", "extensions.sources.", "extensions.store."]
            .iter()
            .any(|family| kind.starts_with(family));
    if !family || response.header.status >= 300 {
        return None;
    }
    let reply: Value = serde_json::from_slice(&response.body).ok()?;
    (reply["ok"] == false && reply["error"].is_string()).then_some(reply)
}
pub(super) fn allowed_control(kind: &str) -> bool {
    // The group ops have their own actions; `group.device-key`, `group.peer` and
    // `group.sync` are the bridge's own and never pass through here.
    matches!(
        kind,
        "status"
            | "reload-library"
            | "start-local-game"
            | "stop-game"
            | "cancel-local-preparation"
            | "hosting.enable"
            | "hosting.disable"
            // The settings registry; the host checks every write.
            | "settings.definitions"
            | "settings.resolve"
            | "settings.set"
            | "settings.page.list"
            | "settings.page.get"
            | "settings.page.set"
            // Game information sources; a key is never in a reply.
            | "metadata.status"
            | "metadata.set_key"
            | "metadata.clear_key"
            | "metadata.set_enabled"
            | "metadata.set_order"
            | "metadata.test"
            | "settings.changes"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pad_test_conflict_keeps_the_hosts_error_code() {
        let body = br#"{"error":"in-game"}"#.to_vec();
        let error = decode(FeatureResponse {
            header: FeatureReplyHeader {
                request_id: 1,
                status: 409,
                content_type: "application/json".into(),
                length: body.len() as u32,
                etag: None,
            },
            body,
        })
        .unwrap_err();
        assert_eq!(error_value(&error)["code"], "in-game");
    }
}
