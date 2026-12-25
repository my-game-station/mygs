//! Store operations. Every account, library and install call goes to the host as `store.*`
//! with the store's id (`store_dispatch`); the app adds only what is its own: the web sign-in
//! window, whether it is starting or receiving a game, and a paired host's install route.
use super::*;

/// Calls a host operation for the sign-in window (`store.sign-in` and its steps).
pub type Requester = Arc<
    dyn Fn(
            &'static str,
            Value,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value>> + Send>>
        + Send
        + Sync,
>;

/// The sign-in of a store's `WebPage` step (the app's window) or `BrowserCapture` step (an
/// installed browser the app drives); `method` is the step's method word. Replies are the
/// attempt's snapshots as JSON.
pub trait WebSignIn: Send + Sync {
    fn start(
        &self,
        request: Requester,
        store: String,
        name: String,
        method: String,
    ) -> futures_util::future::BoxFuture<'_, Result<Value>>;
    fn status(&self, id: &str) -> Result<Value>;
    fn cancel<'a>(&'a self, id: &'a str) -> futures_util::future::BoxFuture<'a, Result<Value>>;
    /// Closes a window still open, if any.
    fn cancel_active(&self) -> futures_util::future::BoxFuture<'_, ()>;
    /// MyGS is closing: close the window and refuse new ones.
    fn shutdown(&self);
}

static WEB_SIGN_IN: OnceLock<Box<dyn WebSignIn>> = OnceLock::new();

/// Called once by the app that can show a sign-in window; later calls are ignored.
pub fn set_web_sign_in(window: Box<dyn WebSignIn>) {
    let _ = WEB_SIGN_IN.set(window);
}

fn web_sign_in() -> Result<&'static dyn WebSignIn> {
    WEB_SIGN_IN
        .get()
        .map(|window| window.as_ref())
        .context("Sign-in pages are unavailable in this app")
}

/// Closes the sign-in window when MyGS closes; nothing to do when none can open.
pub(crate) fn shutdown_web_sign_in() {
    if let Some(window) = WEB_SIGN_IN.get() {
        window.shutdown();
    }
}

/// A store id as the host checks it (`StoreId`): 1 to 32 of `a-z`, `0-9` and `-`.
pub(super) fn store_id(p: &Value) -> Result<&str> {
    let id = p["store"].as_str().context("Choose a store")?;
    ensure!(valid_store_id(id), "Choose a store");
    Ok(id)
}

pub fn valid_store_id(id: &str) -> bool {
    (1..=32).contains(&id.len())
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// A sign-out request with whether this app is starting or receiving a game; the host
/// refuses it for a store that needs an idle host.
pub(super) fn sign_out_request(p: &Value, starting: bool, receiver: bool) -> Value {
    let mut request = p.clone();
    request["clientPlaying"] = json!(starting || receiver);
    request
}

pub(super) async fn store_dispatch(op: &str, p: &Value) -> Result<Value> {
    if matches!(op, "store.install" | "store.uninstall") && host(p) != "local" {
        return feature(&remote_jobs_request(op, p)?).await;
    }
    ensure!(
        host(p) == "local",
        "Store accounts and downloads are managed on this device only"
    );
    match op {
        "store.web-sign-in.status" => web_sign_in()?.status(token(p, "id")?),
        "store.web-sign-in.cancel" => web_sign_in()?.cancel(token(p, "id")?).await,
        "store.sign-out" => {
            store_id(p)?;
            // A sign-in window still open belongs to the account going away.
            if let Ok(window) = web_sign_in() {
                window.cancel_active().await;
            }
            let request = sign_out_request(
                p,
                STARTING_GAME.load(std::sync::atomic::Ordering::SeqCst),
                receiver_active(),
            );
            forward(op, &request).await
        }
        "store.list" | "store.account" | "store.sign-in" | "store.library" | "store.sync"
        | "store.install" | "store.update" | "store.verify" | "store.repair" | "store.move"
        | "store.uninstall" | "store.import" => {
            if op != "store.list" {
                store_id(p)?;
            }
            forward(op, p).await
        }
        // The saves answer of an uninstall names the library game, not a store.
        _ => bail!("Unknown store action"),
    }
}

/// The built-in stores and their support downloads (`stores.available`): this device only.
pub(super) async fn added_stores_dispatch(op: &str, p: &Value) -> Result<Value> {
    ensure!(host(p) == "local", "Stores are managed on this device only");
    forward(op, p).await
}

/// Opens a store's sign-in page in this app's window (`store.web-sign-in.start`).
pub async fn start_web_sign_in(p: Value) -> Result<Value> {
    ensure!(
        host(&p) == "local",
        "Store accounts are managed on this device only"
    );
    let store = store_id(&p)?.to_owned();
    let name = p["name"].as_str().unwrap_or_default().to_owned();
    let method = p["method"]
        .as_str()
        .unwrap_or(crate::sign_in_helper::METHODS[0]);
    ensure!(
        crate::sign_in_helper::METHODS.contains(&method),
        "Choose a sign-in method"
    );
    let method = method.to_owned();
    // The window is ours; the host's store checks the account and reads the finish address.
    let request: Requester =
        Arc::new(|op, payload| Box::pin(async move { forward(op, &payload).await }));
    web_sign_in()?.start(request, store, name, method).await
}

/// "Manage in Steam" opens Steam in the desktop session that requested the game page.
pub(super) async fn desktop_page_run(key: &str, id: &str, item: &str) -> Result<Option<Value>> {
    if (key, item) != ("game", "open-client") {
        return Ok(None);
    }
    let reply = control(json!({key: id}), "page.get").await?;
    open_described_client(key, id, item, reply, open_official_client)
}

pub(super) fn open_described_client(
    key: &str,
    id: &str,
    item: &str,
    reply: Value,
    opener: impl FnOnce() -> Result<()>,
) -> Result<Option<Value>> {
    let page = &reply["page"];
    if page["source"]["kind"] != "store" || page["source"]["id"] != "steam" {
        return Ok(None);
    }
    let matching_target = (key, item) == ("game", "open-client") && page["game"] == id;
    let available = matching_target
        && page["sections"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|section| section["surface"] == "menu")
            .flat_map(|section| section["items"].as_array().into_iter().flatten())
            .any(|button| {
                button["id"] == item
                    && button["kind"] == "button"
                    && button["remote"] != true
                    && button["launch"] != true
                    && button["job"] != true
                    && button["disabled_reason"].is_null()
            });
    ensure!(available, "This store action is unavailable");
    opener()?;
    Ok(Some(reply))
}

/// The official Steam client, started in this desktop session.
fn open_official_client() -> Result<()> {
    let launch = mygs_store_steam::policy::installed_command().context("Steam is not installed")?;
    let mut command = Command::new(launch.executable);
    for (name, _) in crate::webview_gpu::not_for_children() {
        command.env_remove(name);
    }
    let mut child = command
        .args(
            launch
                .arguments
                .iter()
                .filter(|arg| arg.as_str() != "-silent"),
        )
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("Steam could not start")?;
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    Ok(())
}

/// The Steam operations that launch and its recovery still use (the launch route,
/// pending Cloud progress, the runtime, native saves, environment preparation). Accounts,
/// library and installs go through `store_dispatch`.
pub(super) async fn steam_dispatch(op: &str, p: &Value) -> Result<Value> {
    ensure!(
        host(p) == "local",
        "Steam accounts and downloads are managed on this device only"
    );
    let operation = op.strip_prefix("steam.").context("Unknown Steam action")?;
    if operation.starts_with("native-saves.") {
        return crate::native_save_migration::dispatch(op, p).await;
    }
    forward(op, p).await
}
