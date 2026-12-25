//! Opt-in: a relay of each new raw family binds the kernel's playstation driver.
use anyhow::{Result, ensure};
use myinput::{raw_family::Layout, rawhid::DualSenseHidOffer, uhid::UhidDualSense};
use std::{path::Path, time::Duration};

fn session() -> String {
    format!(
        "{:016x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64
    )
    .repeat(4)
}
fn dualshock4() -> DualSenseHidOffer {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/dualshock4");
    let features = ["usb-feature-02.bin", "usb-feature-12.bin", "feature-a3.bin"]
        .map(|name| std::fs::read(dir.join(name)).unwrap())
        .into_iter()
        .map(|report| (report[0], report))
        .collect();
    DualSenseHidOffer {
        session_id: session(),
        vendor: 0x054c,
        product: 0x09cc,
        usb_version: 0x100,
        descriptor: Layout::DualShock4.usb_descriptor().to_vec(),
        features,
    }
}
fn edge() -> DualSenseHidOffer {
    let mut offer = myinput::virtual_dualsense::synthetic_offer(session(), [2, 0, 0, 0, 0, 43]);
    offer.product = 0x0df2;
    offer
}

#[tokio::test]
#[ignore = "creates owned UHID relays; requires hid_playstation and /dev/uhid access"]
async fn dualshock4_and_edge_relays_bind_the_playstation_driver() -> Result<()> {
    ensure!(
        Path::new("/sys/module/hid_playstation").exists(),
        "the native driver must already be loaded; this test loads no module"
    );
    for (offer, layout) in [
        (dualshock4(), Layout::DualShock4),
        (edge(), Layout::DualSense),
    ] {
        offer.validate()?;
        let mut relay = UhidDualSense::create_relay(offer, 200)?;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let _ = relay.poll_outputs()?;
                let ready = relay.readiness()?;
                if ready.driver.as_deref() == Some("playstation")
                    && !ready.event_nodes.is_empty()
                    && !ready.hidraw_nodes.is_empty()
                {
                    return Ok::<_, anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await??;
        relay.send_input(&layout.neutral_input())?;
        drop(relay);
    }
    Ok(())
}
