//! Serve a separate cursor stream to a screen watching the shared picture.
use super::{Host, live_events, roster};
use mss_transport::{
    cursor::{CursorDraw, MAX_CURSOR_EVENT},
    quinn, read_event_json_or_end, write_bounded, write_json,
};
use mygs_host::{Reply, cursor_apart::CursorSession, runtime::CursorSubscription};
use mygs_store_contract::codes;
use std::time::Duration;
use tokio::sync::MutexGuard;

const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) async fn open(
    h: MutexGuard<'_, Host>,
    connection: usize,
    device: &str,
    mut send: quinn::SendStream,
    recv: quinn::RecvStream,
) -> anyhow::Result<()> {
    // A screen staged by Play here opens its cursor before it leads (no role yet).
    let cursor = h.running.as_ref().and_then(|running| {
        (roster::role(&h, device, connection).is_some() || running.staged_on(connection))
            .then(|| running.open_cursor(connection))?
    });
    drop(h);
    let Some(cursor) = cursor else {
        let reply = live_events::refusal(codes::NOT_PLAYING, "No cursor for this session");
        write_json(&mut send, &reply).await?;
        send.finish()?;
        return Ok(());
    };
    let reply = Reply {
        ok: true,
        message: "ok".into(),
        ..Reply::default()
    };
    write_json(&mut send, &reply).await?;
    tokio::spawn(async move {
        if let Err(error) = serve(send, recv, cursor).await {
            mygs_library::log::line("video", &format!("cursor stream ended: {error:#}"));
        }
    });
    Ok(())
}

async fn serve(
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    cursor: CursorSubscription,
) -> anyhow::Result<()> {
    let reader = async {
        while let Some(draw) = read_event_json_or_end::<CursorDraw>(&mut recv).await? {
            cursor.draw(draw.draw);
        }
        anyhow::Ok(())
    };
    let writer = async {
        let (mut snapshots, mut apart) = (cursor.snapshots.clone(), cursor.apart.clone());
        let mut session = CursorSession::default();
        loop {
            session.draw(*apart.borrow_and_update());
            let snapshot = snapshots.borrow_and_update().clone();
            for event in session.events(&snapshot) {
                tokio::time::timeout(
                    WRITE_TIMEOUT,
                    write_bounded(&mut send, &event, MAX_CURSOR_EVENT),
                )
                .await??;
            }
            tokio::select! {
                changed = apart.changed() => if changed.is_err() { break },
                changed = snapshots.changed() => if changed.is_err() { break },
            }
        }
        anyhow::Ok(())
    };
    let result = tokio::select! {
        result = reader => result,
        result = writer => result,
        () = cursor.cancelled() => Ok(()),
    };
    let _ = send.finish();
    result
}
