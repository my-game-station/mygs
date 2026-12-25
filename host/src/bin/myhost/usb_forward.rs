//! `session.usb_attach`: the device playing here attaches one of its USB devices to this host
//! through vhci-hcd. Only after the owner allowed that device (asked again here, on the
//! host); there is no host switch. The attachment ends with the
//! stream, the session or this process, whichever comes first.
use super::{Host, live_events};
use mss_transport::{feature::FeatureRequest, quinn, write_json};
use mss_usbip_relay::UsbDevice;
use mygs_host::Reply;
use mygs_store_contract::codes;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, MutexGuard};

/// A standalone host has no owner to ask and keeps it off.
pub(super) fn allowed(h: &Host) -> bool {
    h.config.integration.is_some()
}

fn off() -> Reply {
    live_events::refusal(codes::UNSUPPORTED, "USB forwarding is off on this host")
}

async fn refuse(mut send: quinn::SendStream, reply: Reply) -> anyhow::Result<()> {
    write_json(&mut send, &reply).await?;
    send.finish()?;
    Ok(())
}

/// Whether the owner's answer to this device's ask is Allow.
fn owner_allowed(status: u16, body: &[u8]) -> bool {
    status == 200
        && serde_json::from_slice::<serde_json::Value>(body)
            .is_ok_and(|answer| answer["state"] == "allowed")
}

pub(super) async fn handle(
    host: &Arc<Mutex<Host>>,
    h: MutexGuard<'_, Host>,
    connection: usize,
    device: &str,
    usb: UsbDevice,
    send: quinn::SendStream,
    recv: quinn::RecvStream,
) -> anyhow::Result<()> {
    if !allowed(&h) {
        drop(h);
        return refuse(send, off()).await;
    }
    let instance = h
        .running
        .as_ref()
        .map(|running| running.instance_id.clone());
    let (Some(instance), true) = (instance, live_events::owns_session(&h, connection, device))
    else {
        drop(h);
        return refuse(send, live_events::not_playing()).await;
    };
    let client = h.management.clients.get(device).cloned();
    let socket = h
        .management
        .active
        .as_ref()
        .unwrap_or(&h.config)
        .integration
        .as_ref()
        .map(|integration| integration.api_socket.clone());
    drop(h);
    let (Some(client), Some(socket)) = (client, socket) else {
        return refuse(send, off()).await;
    };
    let ask = FeatureRequest {
        request_id: 1,
        method: "POST".into(),
        path: mss_usbip_relay::ROUTE.into(),
        body: Some(serde_json::to_value(&usb)?),
        if_none_match: None,
    };
    let answered = mygs_host::feature::forward(&socket, &client, &ask).await;
    if !answered.is_ok_and(|answer| owner_allowed(answer.header.status, &answer.body)) {
        return refuse(
            send,
            live_events::refusal(
                codes::OWNER_ONLY,
                "The host's owner has not allowed this USB device",
            ),
        )
        .await;
    }
    let attached = mss_usbip_relay::local_socket_pair().and_then(|(kernel, local)| {
        Ok((
            mss_usbip_relay::import(Path::new(mss_usbip_relay::VHCI), &usb, kernel)?,
            local,
        ))
    });
    let (imported, local) = match attached {
        Ok(attached) => attached,
        Err(error) => {
            mygs_library::log::line("host", &format!("usb forward unavailable: {error:#}"));
            return refuse(
                send,
                live_events::refusal(
                    codes::UNSUPPORTED,
                    "USB forwarding is not set up on this host",
                ),
            )
            .await;
        }
    };
    let mut send = send;
    write_json(
        &mut send,
        &Reply {
            ok: true,
            message: "ok".into(),
            ..Reply::default()
        },
    )
    .await?;
    mygs_library::log::line(
        "host",
        &format!("usb forward attached on port {}", imported.port),
    );
    let (host, device) = (host.clone(), device.to_owned());
    tokio::spawn(async move {
        // Dropped on every way out of this task, which detaches the port.
        let mut imported = imported;
        let (cancel, cancelled) = tokio::sync::watch::channel(false);
        let relay = mss_usbip_relay::relay(local, send, recv, cancelled);
        tokio::pin!(relay);
        let mut check = tokio::time::interval(Duration::from_secs(1));
        // The other machine chooses what this kernel enumerates, and a keyboard needs only
        // a moment: looked at far more often than the session.
        let mut verify = tokio::time::interval(Duration::from_millis(10));
        verify.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let ended = loop {
            tokio::select! {
                ended = &mut relay => break ended,
                _ = verify.tick() => {
                    if let Err(error) = imported.check(
                        Path::new(mss_usbip_relay::USB_DEVICES),
                        Path::new(mss_usbip_relay::INPUT_DEVICES),
                    ) {
                        break Err(error);
                    }
                }
                _ = check.tick() => {
                    let h = host.lock().await;
                    let live = allowed(&h)
                        && live_events::owns_session(&h, connection, &device)
                        && h.running.as_ref().is_some_and(|running| running.instance_id == instance);
                    drop(h);
                    if !live {
                        let _ = cancel.send(true);
                    }
                }
            }
        };
        let port = imported.port;
        drop(imported);
        let how = match ended {
            Ok(stats) => format!("{:?}", stats.ended),
            Err(error) => format!("{error:#}"),
        };
        mygs_library::log::line("host", &format!("usb forward detached port {port}: {how}"));
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_owners_allow_attaches_and_a_refusal_carries_a_code() {
        assert!(owner_allowed(200, br#"{"state":"allowed"}"#));
        for (status, body) in [
            (200, &br#"{"state":"waiting"}"#[..]),
            (200, br#"{"state":"denied"}"#),
            (403, br#"{"error":"usb-forwarding-off"}"#),
            (403, br#"{"state":"allowed"}"#),
            (200, b"allowed"),
        ] {
            assert!(!owner_allowed(status, body));
        }
        let reply = off();
        assert!(!reply.ok);
        assert_eq!(reply.error.unwrap()["code"], "unsupported");
    }
}
