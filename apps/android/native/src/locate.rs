//! `Native.locate`: find a member host from its stored hints with the shared finder
//! (`mss_transport::reach`), proving this device's key. Hints are checked here; every winner
//! passed the pinned handshake.
use std::net::SocketAddr;
use std::time::Duration;

use anyhow::Result;
use mss_transport::reach::{self, Hints};
use serde::Deserialize;
use serde_json::{Value, json};

/// The app sends at most 8 stored addresses and 4 names, more when other devices add theirs.
const MAX_REACH: usize = 16;
const MAX_NAMES: usize = 8;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Given {
    #[serde(default)]
    reach: Vec<String>,
    #[serde(default)]
    names: Vec<String>,
    /// The host's paired name, tried as its Tailscale name (`reach::tailnet_names`).
    #[serde(default)]
    label: String,
    #[serde(default)]
    port: u16,
}

fn invalid() -> anyhow::Error {
    crate::group::refused("invalid")
}

/// Same rule as the host's `member_reach::name_hint`: a DNS name and a non-zero port.
fn name_hint(s: &str) -> bool {
    s.rsplit_once(':').is_some_and(|(host, port)| {
        !host.is_empty()
            && host.len() <= 253
            && host.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
            && port.parse::<u16>().is_ok_and(|port| port != 0)
    })
}

/// `saved` is "" (none), "ip:port" or "name:port"; `given` is `{"reach":[],"names":[]}`;
/// `reach_key` names the group's members in the LAN search.
pub(crate) fn hints(
    saved: &str,
    given: &str,
    lan: Option<SocketAddr>,
    reach_key: Option<[u8; 32]>,
) -> Result<Hints> {
    if given.len() > 8192 {
        return Err(invalid());
    }
    let given: Given = serde_json::from_str(given).map_err(|_| invalid())?;
    let saved = match saved {
        "" => None,
        s if s.parse::<SocketAddr>().is_ok() || name_hint(s) => Some(s.to_owned()),
        _ => return Err(invalid()),
    };
    if given.reach.len() > MAX_REACH || given.names.len() > MAX_NAMES {
        return Err(invalid());
    }
    let reach = given
        .reach
        .iter()
        .map(|a| a.parse::<SocketAddr>().map_err(|_| invalid()))
        .collect::<Result<Vec<_>>>()?;
    if !given.names.iter().all(|n| name_hint(n)) {
        return Err(invalid());
    }
    if given.label.len() > 64 {
        return Err(invalid());
    }
    let mut names = given.names;
    for name in reach::tailnet_names(&given.label, given.port) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    Ok(Hints {
        saved,
        reach,
        names,
        lan,
        reach_key,
    })
}

/// `{"ok":true,"address":"ip:port"}` for the first hint that answered with the pinned
/// certificate, or `{"ok":false}` when none did in `timeout`.
pub(crate) async fn locate(
    hints: &Hints,
    certificate: &[u8],
    me: &mss_transport::ServerIdentity,
    timeout: Duration,
) -> Value {
    match reach::find_as(hints, certificate, timeout, me).await {
        Ok(reached) => {
            reached.connection.close(0u32.into(), b"located");
            json!({"ok":true,"address":reached.address.to_string()})
        }
        Err(_) => json!({"ok":false}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mss_transport::{ServerIdentity, bind_server};

    #[test]
    fn malformed_hints_are_refused() {
        let too_many = json!({"reach": vec!["10.0.0.2:48189"; MAX_REACH + 1]}).to_string();
        for (saved, given) in [
            ("", "not json"),
            ("", r#"{"reach":[],"other":[]}"#),
            ("", r#"{"reach":["host.ts.net:48189"]}"#),
            ("", r#"{"names":["host.ts.net"]}"#),
            ("", r#"{"names":["host.ts.net:0"]}"#),
            ("", r#"{"names":["-bad.ts.net:48189"]}"#),
            ("", too_many.as_str()),
            ("not an address", "{}"),
        ] {
            let error = hints(saved, given, None, None).unwrap_err();
            assert_eq!(crate::group::failure(&error)["code"], "invalid", "{given}");
        }
    }

    #[test]
    fn well_formed_hints_carry_the_lan_names() -> Result<()> {
        let hints = hints(
            "host.ts.net:48189",
            r#"{"reach":["10.0.0.2:48189","[fd7a::1]:48189"],"names":["host.ts.net:48189"]}"#,
            None,
            None,
        )?;
        assert_eq!(hints.saved.as_deref(), Some("host.ts.net:48189"));
        assert_eq!(hints.reach.len(), 2);
        assert_eq!(hints.names, ["host.ts.net:48189"]);
        assert!(hints.lan.is_none());
        Ok(())
    }

    #[test]
    fn the_paired_name_is_tried_as_a_tailscale_name() -> Result<()> {
        let hints = hints(
            "192.168.7.3:49188",
            r#"{"label":"GamingPc","port":49188}"#,
            None,
            None,
        )?;
        assert_eq!(hints.names, ["gamingpc:49188"]);
        let long = json!({"label": "x".repeat(65), "port": 1}).to_string();
        assert!(hints_refused(&long));
        Ok(())
    }

    fn hints_refused(given: &str) -> bool {
        hints("", given, None, None).is_err()
    }

    #[tokio::test]
    async fn a_reach_address_with_the_pinned_certificate_is_located() -> Result<()> {
        let identity = ServerIdentity::generate()?;
        let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
        let live = server.local_addr()?;
        tokio::spawn(async move {
            while let Some(incoming) = server.accept().await {
                if let Ok(connection) = incoming.await {
                    tokio::spawn(async move { connection.closed().await });
                }
            }
        });
        let given = json!({"reach":[live.to_string()]}).to_string();
        let hints = hints("", &given, None, None)?;
        let me = ServerIdentity::generate()?;
        let reply = locate(
            &hints,
            identity.certificate_der(),
            &me,
            Duration::from_secs(5),
        )
        .await;
        assert_eq!(reply, json!({"ok":true,"address":live.to_string()}));
        let other = ServerIdentity::generate()?;
        let reply = locate(&hints, other.certificate_der(), &me, Duration::from_secs(2)).await;
        assert_eq!(reply, json!({"ok":false}));
        Ok(())
    }
}
