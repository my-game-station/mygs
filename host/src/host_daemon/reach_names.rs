//! Status `reach_names`: this host's Tailscale name, `name:port`, cached for a minute. A hint,
//! never identity: a caller still checks the certificate of whatever answers.
use serde_json::Value;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const NAME_CACHE: Duration = Duration::from_secs(60);

/// A DNS host name, as `tokio::net::lookup_host` takes it.
fn host_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// This host's Tailscale name from `tailscale status --json`: `Self.DNSName` without the
/// trailing dot, only while `Self.Online`.
pub fn tailscale_name(status: &Value) -> Option<String> {
    let me = status.get("Self")?;
    if me.get("Online")?.as_bool() != Some(true) {
        return None;
    }
    let name = me.get("DNSName")?.as_str()?.trim_end_matches('.');
    host_name(name).then(|| name.to_owned())
}

static NAME: Mutex<Option<(Instant, Option<String>)>> = Mutex::new(None);

/// Status `reach_names`: `["<tailscale name>:<port>"]`, empty without Tailscale.
pub async fn reach_names(port: u16) -> Vec<String> {
    let cached = super::lock(&NAME)
        .as_ref()
        .filter(|(at, _)| at.elapsed() < NAME_CACHE)
        .map(|(_, name)| name.clone());
    let name = match cached {
        Some(name) => name,
        None => {
            let status =
                crate::route_path::query("tailscale", &["status", "--json", "--peers=false"]).await;
            let name = status.as_ref().and_then(tailscale_name);
            *super::lock(&NAME) = Some((Instant::now(), name.clone()));
            name
        }
    };
    name.map(|name| format!("{name}:{port}"))
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_tailscale_name_is_read_only_while_online() {
        let status = json!({"BackendState": "Running", "Self": {
            "DNSName": "gamingpc.tail1234.ts.net.", "Online": true,
            "TailscaleIPs": ["100.64.0.3"]}});
        assert_eq!(
            tailscale_name(&status).as_deref(),
            Some("gamingpc.tail1234.ts.net")
        );
        let mut offline = status.clone();
        offline["Self"]["Online"] = json!(false);
        assert_eq!(tailscale_name(&offline), None);
        let mut bad = status.clone();
        bad["Self"]["DNSName"] = json!("a b.ts.net.");
        assert_eq!(tailscale_name(&bad), None);
        assert_eq!(tailscale_name(&json!({})), None);
    }
}
