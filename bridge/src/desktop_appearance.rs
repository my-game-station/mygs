//! Read-only appearance settings from the desktop portal.
use std::collections::HashMap;
use zbus::{Connection, Proxy, zvariant::OwnedValue};

pub async fn reduced_motion() -> Option<bool> {
    static SESSION: tokio::sync::OnceCell<Connection> = tokio::sync::OnceCell::const_new();
    const APPEARANCE: &str = "org.freedesktop.appearance";
    let connection = SESSION.get_or_try_init(Connection::session).await.ok()?;
    let proxy = Proxy::new(
        connection,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Settings",
    )
    .await
    .ok()?;
    let settings: HashMap<String, HashMap<String, OwnedValue>> =
        proxy.call("ReadAll", &([APPEARANCE],)).await.ok()?;
    let value = settings.get(APPEARANCE)?.get("reduced-motion")?;
    Some(u32::try_from(value).ok()? == 1)
}
