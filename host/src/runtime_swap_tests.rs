//! Swap players through the devices (`runtime_slots_swap`).
use super::*;
use crate::controller_seats::{ABSENT_PLAYER, STALE_ROSTER};

/// Devices that log like `Rig`'s; the `fail`th one built fails to build.
fn rig(fail: usize) -> Rig {
    let log = Log::default();
    let made = log.clone();
    let next = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let make: MakeEmulator = Arc::new(move |kind, slot| {
        let id = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        made.lock()
            .unwrap()
            .push(format!("{id}:make:{kind:?}:{slot}"));
        ensure!(id != fail, "no uinput");
        Ok(Box::new(Pad {
            log: made.clone(),
            id,
            kind,
            broken: Arc::default(),
        }))
    });
    Rig {
        log,
        broken: Arc::default(),
        c: Controllers::new("s", vec![], make),
    }
}
fn refused(swap: Result<Option<SwapPending>>) -> String {
    swap.err().map_or("swapped".into(), |e| e.to_string())
}
async fn two(rig: &mut Rig, second: ControllerType) -> Result<(Holder, Holder)> {
    let (a, b) = (peer("a"), peer("b"));
    join(
        &mut rig.c,
        &a,
        vec![arrival(0, 1, ControllerType::Xbox, "aa")],
    )
    .await?;
    join(&mut rig.c, &b, vec![arrival(0, 1, second, "bb")]).await?;
    rig.c.pads(&a, &pads(&[(0, 1, 1)]), None)?;
    rig.c.pads(&b, &pads(&[(0, 1, 2)]), None)?;
    rig.events();
    Ok((a, b))
}

#[tokio::test]
async fn same_kind_players_swap_by_moving_the_sources() -> Result<()> {
    let mut rig = rig(0);
    let (a, b) = two(&mut rig, ControllerType::Xbox).await?;
    let roster = rig.c.roster();
    assert_eq!(refused(rig.c.swap(0, 2, roster)), ABSENT_PLAYER);
    assert_eq!(refused(rig.c.swap(0, 1, roster + 1)), STALE_ROSTER);
    assert!(rig.c.swap(1, 0, roster)?.is_none(), "done at once");
    assert_eq!(
        rig.events(),
        ["1:release", "2:release"],
        "no device changes"
    );
    assert_eq!(
        refused(rig.c.swap(0, 1, roster)),
        STALE_ROSTER,
        "the roster it was chosen from changed"
    );
    // Queued feedback was the old holder's: nothing reaches anyone until they play.
    assert!(routed(&mut rig.c).is_empty());
    rig.c.pads(&a, &pads(&[(0, 1, 4)]), None)?;
    rig.c.pads(&b, &pads(&[(0, 1, 8)]), None)?;
    assert_eq!(rig.events(), ["2:buttons:4", "1:buttons:8"]);
    assert_eq!(routed(&mut rig.c), [(b, 0, 1), (a, 0, 1)]);
    Ok(())
}

#[tokio::test]
async fn same_kind_swap_moves_each_pads_substitutions_with_it() -> Result<()> {
    const START_SELECT: u32 = 1 << 7 | 1 << 6;
    const GUIDE: u32 = 1 << 8;
    let mut rig = rig(0);
    // A forced virtual pad gives an Xbox pad and a generic one (no Guide) the same kind.
    rig.c.set_virtual_pad(Some(EmulatorKind::Xbox));
    let (a, b) = two(&mut rig, ControllerType::Generic).await?;
    assert!(rig.c.swap(0, 1, rig.c.roster())?.is_none(), "done at once");
    rig.events();
    // The generic pad's Start+Select is still Guide on its new seat; the Xbox pad's is not.
    rig.c.pads(&b, &pads(&[(0, 1, START_SELECT)]), None)?;
    rig.c.pads(&a, &pads(&[(0, 1, START_SELECT)]), None)?;
    assert_eq!(
        rig.events(),
        [
            format!("1:buttons:{GUIDE}"),
            format!("2:buttons:{START_SELECT}")
        ]
    );
    Ok(())
}

#[tokio::test]
async fn different_kinds_are_rebuilt_in_the_new_order() -> Result<()> {
    let mut rig = rig(0);
    let (a, b) = two(&mut rig, ControllerType::Dualsense).await?;
    let pending = rig.c.swap(0, 1, rig.c.roster())?.expect("devices to build");
    assert_eq!(
        rig.events(),
        ["1:release", "2:release", "1:drop", "2:drop"],
        "both unplugged before either arrives"
    );
    // While building, their input reaches nothing.
    rig.c.pads(&a, &pads(&[(0, 1, 1)]), None)?;
    let built = pending.build().await;
    rig.c.finish_swap(built)?;
    assert_eq!(rig.events(), ["3:make:Dualsense:0", "4:make:Xbox:1"]);
    rig.c.pads(&a, &pads(&[(0, 1, 4)]), None)?;
    rig.c.pads(&b, &pads(&[(0, 1, 8)]), None)?;
    assert_eq!(rig.events(), ["4:buttons:4", "3:buttons:8"]);
    assert_eq!(routed(&mut rig.c), [(b, 0, 1), (a, 0, 1)]);
    Ok(())
}

#[tokio::test]
async fn a_failed_build_puts_both_players_back() -> Result<()> {
    let mut rig = rig(3);
    let (a, b) = two(&mut rig, ControllerType::Dualsense).await?;
    let pending = rig.c.swap(0, 1, rig.c.roster())?.expect("devices to build");
    let built = pending.build().await;
    assert!(rig.c.finish_swap(built).is_err());
    let events = rig.events();
    assert_eq!(
        &events[4..],
        ["3:make:Dualsense:0", "4:make:Xbox:0", "5:make:Dualsense:1"],
        "the originals again, in their order"
    );
    rig.c.pads(&a, &pads(&[(0, 1, 4)]), None)?;
    rig.c.pads(&b, &pads(&[(0, 1, 8)]), None)?;
    assert_eq!(rig.events(), ["4:buttons:4", "5:buttons:8"]);
    assert_eq!(routed(&mut rig.c), [(a, 0, 1), (b, 0, 1)]);
    // The roster changed: a swap chosen before is refused, a fresh one works.
    let roster = rig.c.roster();
    assert!(rig.c.swap(0, 1, roster)?.is_some());
    Ok(())
}

#[tokio::test]
async fn a_holder_leaving_during_the_build_keeps_the_other_swap() -> Result<()> {
    let mut rig = rig(0);
    let (a, b) = two(&mut rig, ControllerType::Dualsense).await?;
    let pending = rig.c.swap(0, 1, rig.c.roster())?.expect("devices to build");
    rig.c.leave(&a)?;
    let built = pending.build().await;
    rig.c.finish_swap(built)?;
    rig.c.pads(&b, &pads(&[(0, 1, 8)]), None)?;
    let events = rig.events();
    assert!(events.contains(&"4:drop".to_owned()), "{events:?}");
    assert_eq!(events.last().unwrap(), "3:buttons:8");
    assert_eq!(routed(&mut rig.c), [(b, 0, 1)]);
    Ok(())
}

#[tokio::test]
async fn another_games_swap_is_refused() -> Result<()> {
    let (mut first, mut second) = (rig(0), rig(0));
    two(&mut first, ControllerType::Dualsense).await?;
    two(&mut second, ControllerType::Dualsense).await?;
    let pending = first
        .c
        .swap(0, 1, first.c.roster())?
        .expect("devices to build");
    let roster = second.c.roster();
    assert!(second.c.finish_swap(pending.build().await).is_err());
    assert_eq!(second.c.roster(), roster, "untouched");
    Ok(())
}

// A changed controller type rebuilds devices the way a swap of two kinds does.

#[tokio::test]
async fn a_changed_controller_type_rebuilds_each_player_on_its_seat() -> Result<()> {
    let mut rig = rig(0);
    let (a, b) = two(&mut rig, ControllerType::Dualsense).await?;
    assert!(rig.c.retype(None)?.is_none(), "Automatic: every pad fits");
    let pending = rig
        .c
        .retype(Some(EmulatorKind::Xbox))?
        .expect("a device to build");
    assert_eq!(
        rig.events(),
        ["2:release", "2:drop"],
        "only the DualSense player's device goes"
    );
    rig.c.finish_retype(pending.build().await)?;
    assert_eq!(rig.events(), ["3:make:Xbox:1"]);
    rig.c.pads(&a, &pads(&[(0, 1, 4)]), None)?;
    rig.c.pads(&b, &pads(&[(0, 1, 8)]), None)?;
    assert_eq!(
        rig.events(),
        ["1:buttons:4", "3:buttons:8"],
        "each keeps its seat"
    );
    assert_eq!(routed(&mut rig.c), [(a.clone(), 0, 1), (b.clone(), 0, 1)]);
    // Back to Automatic: the DualSense player gets a DualSense again; later pads follow it.
    let pending = rig.c.retype(None)?.expect("a device to build");
    rig.c.finish_retype(pending.build().await)?;
    assert_eq!(rig.events(), ["3:release", "3:drop", "4:make:Dualsense:1"]);
    assert!(rig.c.reconcile()?.is_none());
    Ok(())
}

#[tokio::test]
async fn automatic_during_play_goes_back_to_the_games_list() -> Result<()> {
    let mut rig = rig(0);
    rig.c.set_supported(vec![EmulatorKind::Xbox]);
    rig.c.set_virtual_pad(Some(EmulatorKind::Dualsense));
    let _ = two(&mut rig, ControllerType::Dualsense).await?;
    rig.events();
    // Automatic: the listed Xbox pad, not the DualSense each player holds.
    let pending = rig.c.retype(None)?.expect("devices to build");
    rig.c.finish_retype(pending.build().await)?;
    let made = rig.events();
    assert_eq!(
        made.iter().filter(|e| e.contains(":make:Xbox:")).count(),
        2,
        "{made:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_failed_controller_type_change_keeps_the_old_kinds() -> Result<()> {
    let mut rig = rig(3);
    let (a, b) = two(&mut rig, ControllerType::Dualsense).await?;
    let pending = rig
        .c
        .retype(Some(EmulatorKind::Xbox))?
        .expect("a device to build");
    assert!(rig.c.finish_retype(pending.build().await).is_err());
    assert_eq!(
        &rig.events()[2..],
        ["3:make:Xbox:1", "4:make:Dualsense:1"],
        "the original kind again"
    );
    assert_eq!(
        rig.c.virtual_pad(),
        None,
        "later pads match the kept devices"
    );
    rig.c.pads(&a, &pads(&[(0, 1, 4)]), None)?;
    rig.c.pads(&b, &pads(&[(0, 1, 8)]), None)?;
    assert_eq!(rig.events(), ["1:buttons:4", "4:buttons:8"]);
    assert_eq!(routed(&mut rig.c), [(a, 0, 1), (b, 0, 1)]);
    Ok(())
}

#[tokio::test]
async fn a_player_leaving_during_a_type_change_drops_the_new_device() -> Result<()> {
    let mut rig = rig(0);
    let (_, b) = two(&mut rig, ControllerType::Dualsense).await?;
    let pending = rig
        .c
        .retype(Some(EmulatorKind::Xbox))?
        .expect("a device to build");
    rig.c.leave(&b)?;
    rig.c.finish_retype(pending.build().await)?;
    let events = rig.events();
    assert!(
        events.ends_with(&["3:make:Xbox:1".into(), "3:drop".into()]),
        "{events:?}"
    );
    Ok(())
}
