//! Wi-Fi tuning for one stream turn (setting `streaming.wifi_guard`): power save off and the
//! access point locked so NetworkManager stops background scans, which showed up as a short
//! drop every 304 s. Changes go through `nmcli device modify`, which edits only the applied
//! connection, so the saved profile never changes and a reconnect also undoes them. The guard
//! restores what it changed when it drops, error paths included. Where NetworkManager is
//! absent (iwd alone) or refuses, the client prints a one-time hint instead.
use std::process::{Command, Stdio};

/// One `nmcli` call: its standard output, or why it failed.
pub trait NetworkManager {
    fn run(&mut self, args: &[&str]) -> Result<String, String>;
}

/// The real `nmcli`, which talks to NetworkManager over D-Bus.
pub struct Nmcli;

impl NetworkManager for Nmcli {
    fn run(&mut self, args: &[&str]) -> Result<String, String> {
        let output = Command::new("nmcli")
            .args(["--wait", "3"])
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("nmcli: {error}"))?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
        }
    }
}

const POWERSAVE: &str = "802-11-wireless.powersave";
const BSSID: &str = "802-11-wireless.bssid";

pub struct WifiGuard<N: NetworkManager> {
    nm: N,
    device: String,
    restore: Vec<(&'static str, String)>,
}

impl<N: NetworkManager> Drop for WifiGuard<N> {
    fn drop(&mut self) {
        for (property, value) in self.restore.drain(..).rev() {
            if let Err(error) = self
                .nm
                .run(&["device", "modify", &self.device, property, &value])
            {
                mygs_library::log::line("wifi", &format!("could not restore {property}: {error}"));
            }
        }
    }
}

/// Turns the tuning on for the connected Wi-Fi device. Returns the guard when anything
/// changed, and a hint when something could not be changed. No Wi-Fi in use is neither.
pub fn engage<N: NetworkManager>(mut nm: N) -> (Option<WifiGuard<N>>, Option<String>) {
    let devices = match nm.run(&["-t", "-f", "DEVICE,TYPE,STATE", "device"]) {
        Ok(devices) => devices,
        Err(error) => return (None, Some(format!("NetworkManager unavailable ({error})"))),
    };
    let Some(device) = devices.lines().find_map(|line| {
        let fields = terse_fields(line);
        (fields.len() == 3 && fields[1] == "wifi" && fields[2] == "connected")
            .then(|| fields[0].clone())
    }) else {
        return (None, None);
    };
    let mut refused = Vec::new();
    let mut restore = Vec::new();
    let profile = nm
        .run(&["-g", "GENERAL.CONNECTION", "device", "show", &device])
        .map(|name| unescape(name.trim_end_matches('\n')))
        .and_then(|name| {
            nm.run(&[
                "-g",
                &format!("{POWERSAVE},{BSSID}"),
                "connection",
                "show",
                "id",
                &name,
            ])
        });
    match profile {
        Err(error) => refused.push(error),
        Ok(profile) => {
            let mut lines = profile.lines();
            let powersave = lines
                .next()
                .and_then(|value| value.split_whitespace().next())
                .unwrap_or("default")
                .to_owned();
            let locked = lines.next().is_some_and(|bssid| !bssid.is_empty());
            let bssid = (!locked).then(|| current_bssid(&mut nm, &device));
            let mut modify = |property: &'static str, value: &str, back: String| match nm
                .run(&["device", "modify", &device, property, value])
            {
                Ok(_) => restore.push((property, back)),
                Err(error) => refused.push(error),
            };
            if powersave != "2" && powersave != "disable" {
                modify(POWERSAVE, "disable", powersave);
            }
            match bssid {
                Some(Some(bssid)) => modify(BSSID, &bssid, String::new()),
                Some(None) => refused.push("no access point".into()),
                None => {}
            }
        }
    }
    let hint = (!refused.is_empty()).then(|| refused.join("; "));
    let guard = (!restore.is_empty()).then(|| WifiGuard {
        nm,
        device,
        restore,
    });
    (guard, hint)
}

fn current_bssid(nm: &mut impl NetworkManager, device: &str) -> Option<String> {
    let list = nm
        .run(&[
            "-t",
            "-f",
            "ACTIVE,BSSID",
            "device",
            "wifi",
            "list",
            "ifname",
            device,
            "--rescan",
            "no",
        ])
        .ok()?;
    list.lines().find_map(|line| {
        let fields = terse_fields(line);
        (fields.len() == 2 && fields[0] == "yes" && !fields[1].is_empty())
            .then(|| fields[1].clone())
    })
}

/// Splits one `nmcli -t` line on unescaped colons.
fn terse_fields(line: &str) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => fields.last_mut().unwrap().extend(chars.next()),
            ':' => fields.push(String::new()),
            c => fields.last_mut().unwrap().push(c),
        }
    }
    fields
}

fn unescape(value: &str) -> String {
    terse_fields(value).join(":")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// NetworkManager as a script: answers by command, records every call.
    #[derive(Clone, Default)]
    struct FakeNm {
        calls: Arc<Mutex<Vec<String>>>,
        powersave: &'static str,
        bssid: &'static str,
        refuse_modify: bool,
        absent: bool,
    }

    impl NetworkManager for FakeNm {
        fn run(&mut self, args: &[&str]) -> Result<String, String> {
            let call = args.join(" ");
            self.calls.lock().unwrap().push(call.clone());
            if self.absent {
                return Err("No such file or directory".into());
            }
            Ok(match args {
                [.., "device"] => "lo:loopback:connected (externally)\n\
                     enp3s0:ethernet:unavailable\nwlan0:wifi:connected\n"
                    .into(),
                [.., "device", "show", "wlan0"] => "Home\\:5G\n".into(),
                [_, _, "connection", "show", "id", "Home:5G"] => {
                    format!("{}\n{}\n", self.powersave, self.bssid)
                }
                [.., "wifi", "list", "ifname", "wlan0", "--rescan", "no"] => {
                    "no:11\\:22\\:33\\:44\\:55\\:66\nyes:AA\\:BB\\:CC\\:DD\\:EE\\:FF\n".into()
                }
                ["device", "modify", ..] if self.refuse_modify => {
                    return Err("Error: Reapply failed".into());
                }
                ["device", "modify", ..] => String::new(),
                _ => return Err(format!("unexpected {call}")),
            })
        }
    }

    fn modifies(nm: &FakeNm) -> Vec<String> {
        let calls = nm.calls.lock().unwrap();
        calls
            .iter()
            .filter(|call| call.starts_with("device modify"))
            .cloned()
            .collect()
    }

    #[test]
    fn turns_off_power_save_and_scans_and_restores_on_drop() {
        let nm = FakeNm {
            powersave: "0 (default)",
            ..Default::default()
        };
        let (guard, hint) = engage(nm.clone());
        assert_eq!(hint, None);
        assert_eq!(
            modifies(&nm),
            [
                "device modify wlan0 802-11-wireless.powersave disable",
                "device modify wlan0 802-11-wireless.bssid AA:BB:CC:DD:EE:FF",
            ]
        );
        drop(guard);
        assert_eq!(
            modifies(&nm)[2..],
            [
                "device modify wlan0 802-11-wireless.bssid ",
                "device modify wlan0 802-11-wireless.powersave 0",
            ]
        );
    }

    #[test]
    fn restores_on_an_error_path() {
        let nm = FakeNm {
            powersave: "enable",
            bssid: "AA\\:BB\\:CC\\:DD\\:EE\\:FF",
            ..Default::default()
        };
        let failing = || -> Result<(), String> {
            let _guard = engage(nm.clone()).0;
            Err("stream failed".into())
        };
        assert!(failing().is_err());
        // A locked profile already has no background scans; only power save changed.
        assert_eq!(
            modifies(&nm),
            [
                "device modify wlan0 802-11-wireless.powersave disable",
                "device modify wlan0 802-11-wireless.powersave enable",
            ]
        );
    }

    #[test]
    fn refused_or_absent_network_manager_gives_a_hint_and_changes_nothing() {
        let refused = FakeNm {
            powersave: "default",
            refuse_modify: true,
            ..Default::default()
        };
        let (guard, hint) = engage(refused.clone());
        assert!(guard.is_none());
        assert!(hint.unwrap().contains("Reapply failed"));
        assert_eq!(modifies(&refused).len(), 2);
        let absent = FakeNm {
            absent: true,
            ..Default::default()
        };
        let (guard, hint) = engage(absent.clone());
        assert!(guard.is_none() && hint.is_some());
        assert!(modifies(&absent).is_empty());
    }

    #[test]
    fn already_tuned_wifi_needs_no_change() {
        let nm = FakeNm {
            powersave: "2 (disable)",
            bssid: "AA\\:BB\\:CC\\:DD\\:EE\\:FF",
            ..Default::default()
        };
        assert!(matches!(engage(nm.clone()), (None, None)));
        assert!(modifies(&nm).is_empty());
    }

    #[test]
    fn terse_lines_keep_escaped_colons() {
        assert_eq!(terse_fields("yes:AA\\:BB"), ["yes", "AA:BB"]);
        assert_eq!(unescape("Home\\:5G"), "Home:5G");
    }
}
