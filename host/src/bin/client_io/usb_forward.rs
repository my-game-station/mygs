//! `--forward-usb BUS_ID`: this device's USB device attaches to the host for the stream
//! (build list 107), to a host listing `usb-forward-v1`. The device must already be bound to
//! `usbip-host` (`sudo usbip bind -b BUS_ID`); nothing here needs or asks for root.
use anyhow::{Context, Result, bail, ensure};
use mss_transport::{feature, quinn, write_json};
use mss_usbip_relay::{CAPABILITY, ROUTE, USB_DEVICES, UsbDevice};
use mygs_host::{Action, Reply, Request, StreamGrant};
use std::path::Path;
use std::time::Duration;

/// How long the host's owner has to answer the prompt.
const ANSWER_WITHIN: Duration = Duration::from_secs(120);

pub fn supported(server: &[String]) -> bool {
    server.iter().any(|capability| capability == CAPABILITY)
}

/// `--list-usb`: the devices that could be forwarded, one per line.
pub fn list(devices: &Path) -> String {
    UsbDevice::list(devices)
        .iter()
        .map(|device| format!("{}\t{}\n", device.bus_id, device.label()))
        .collect()
}

/// The owner's answer to one ask, from the route's reply.
fn answer(status: u16, body: &[u8]) -> Result<bool> {
    let value: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    ensure!(
        status == 200,
        "the host refused ({})",
        value["error"].as_str().unwrap_or("unknown")
    );
    match value["state"].as_str() {
        Some("allowed") => Ok(true),
        Some("waiting") => Ok(false),
        _ => bail!("the host's owner did not allow this device"),
    }
}

async fn ask(
    connection: &quinn::Connection,
    credential: &StreamGrant,
    device: &UsbDevice,
) -> Result<bool> {
    let request = feature::FeatureRequest {
        request_id: 1,
        method: "POST".into(),
        path: ROUTE.into(),
        body: Some(serde_json::to_value(device)?),
        if_none_match: None,
    };
    let (mut send, mut recv) = connection.open_bi().await?;
    write_json(
        &mut send,
        &Request {
            version: 1,
            credential: credential.clone(),
            action: Action::Feature { request },
        },
    )
    .await?;
    send.finish()?;
    let reply =
        tokio::time::timeout(feature::FEATURE_TIMEOUT, feature::read_response(&mut recv)).await??;
    answer(reply.header.status, &reply.body)
}

/// Forwards `bus_id` until the connection or the session ends.
pub async fn run(
    connection: quinn::Connection,
    credential: StreamGrant,
    bus_id: String,
) -> Result<()> {
    let devices = Path::new(USB_DEVICES);
    let device = UsbDevice::read(devices, &bus_id)?;
    device.validate()?;
    // Before the owner is asked: a device not bound to usbip-host could never be forwarded.
    ensure!(
        devices.join(&bus_id).join("usbip_status").exists(),
        "bind the device first: sudo usbip bind -b {bus_id}"
    );
    let deadline = tokio::time::Instant::now() + ANSWER_WITHIN;
    let mut waiting = false;
    while !ask(&connection, &credential, &device).await? {
        if !waiting {
            eprintln!(
                "MyGS USB: waiting for Allow on the host for {}",
                device.label()
            );
            waiting = true;
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "nobody answered on the host"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let (kernel, local) = mss_usbip_relay::local_socket_pair()?;
    let (mut send, mut recv) = connection.open_bi().await?;
    write_json(
        &mut send,
        &Request {
            version: 1,
            credential,
            action: Action::SessionUsbAttach {
                device: device.clone(),
            },
        },
    )
    .await?;
    let reply: Reply = tokio::time::timeout(mss_transport::CONTROL_TIMEOUT, async {
        mss_transport::decode_reply(mss_transport::read_json(&mut recv).await?)
    })
    .await
    .context("the host did not answer")??;
    ensure!(reply.ok, "{}", reply.message);
    let exported = mss_usbip_relay::export(devices, &device, kernel)?;
    eprintln!("MyGS USB: {} is attached to the host", device.label());
    // The sender lives as long as this call: the relay ends with the stream or the host.
    let (_keep, cancel) = tokio::sync::watch::channel(false);
    let ended = mss_usbip_relay::relay(local, send, recv, cancel).await;
    drop(exported);
    ended.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_is_allowed_waiting_or_a_refusal() {
        assert!(answer(200, br#"{"state":"allowed"}"#).unwrap());
        assert!(!answer(200, br#"{"state":"waiting"}"#).unwrap());
        assert!(answer(200, br#"{"state":"denied"}"#).is_err());
        let off = answer(403, br#"{"error":"usb-forwarding-off"}"#).unwrap_err();
        assert!(off.to_string().contains("usb-forwarding-off"));
        // An older host answers an unknown route with 400.
        assert!(answer(400, b"{}").is_err());
    }

    #[test]
    fn the_wire_action_round_trips_and_the_capability_gates_it() {
        let device: UsbDevice = serde_json::from_value(serde_json::json!({
            "bus_id": "1-2", "busnum": 1, "devnum": 7, "vendor": 1133, "product": 49743,
            "speed": "high", "class": 0, "name": "Wheel"
        }))
        .unwrap();
        let wire = serde_json::to_value(Action::SessionUsbAttach {
            device: device.clone(),
        })
        .unwrap();
        assert_eq!(wire["type"], "session.usb_attach");
        let back: Action = serde_json::from_value(wire).unwrap();
        assert!(matches!(back, Action::SessionUsbAttach { device: d } if d == device));
        assert!(supported(&[CAPABILITY.into()]));
        assert!(!supported(&["clipboard-v1".into()]));
    }

    #[test]
    fn the_list_names_devices_by_bus_id() {
        let dir = tempfile::tempdir().unwrap();
        let wheel = dir.path().join("3-1.2");
        std::fs::create_dir_all(&wheel).unwrap();
        for (name, value) in [
            ("busnum", "3"),
            ("devnum", "9"),
            ("idVendor", "046d"),
            ("idProduct", "c24f"),
            ("speed", "12"),
            ("bDeviceClass", "00"),
            ("product", "Wheel"),
        ] {
            std::fs::write(wheel.join(name), value).unwrap();
        }
        assert_eq!(list(dir.path()), "3-1.2\tWheel\n");
    }
}
