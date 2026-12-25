//! One cursor mode for the shared picture. Each screen has its own cursor stream and
//! write budget, while one worker serializes changes to the compositor's root property.
use crate::ClientCapabilities;
use mss_media::{NestedDisplay, cursor::CursorSnapshot};
use mss_transport::cursor::CURSOR_APART_CAPABILITY;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;

pub(super) fn capable(capabilities: &ClientCapabilities) -> bool {
    capabilities
        .receiver_capabilities
        .iter()
        .any(|c| c == CURSOR_APART_CAPABILITY)
}

#[derive(Clone)]
pub(super) struct Group {
    screens: Arc<Mutex<HashMap<usize, Screen>>>,
    requested: watch::Sender<bool>,
    applied: watch::Receiver<bool>,
}

struct Screen {
    token: Arc<()>,
    capable: bool,
    stream: Option<watch::Sender<()>>,
    draw: bool,
}

impl Default for Group {
    fn default() -> Self {
        Self::new(None)
    }
}

impl Group {
    pub(super) fn new(display: Option<NestedDisplay>) -> Self {
        let (requested, rx) = watch::channel(false);
        let (applied, mode) = watch::channel(false);
        if let Some(display) = display {
            tokio::spawn(apply_mode(display, rx, applied));
        }
        Self {
            screens: Arc::default(),
            requested,
            applied: mode,
        }
    }

    fn edit<T>(&self, edit: impl FnOnce(&mut HashMap<usize, Screen>) -> T) -> T {
        let mut screens = self.screens.lock().unwrap();
        let result = edit(&mut screens);
        let apart =
            !screens.is_empty() && screens.values().all(|screen| screen.capable && screen.draw);
        self.requested.send_if_modified(|current| {
            let changed = *current != apart;
            *current = apart;
            changed
        });
        result
    }

    pub(super) fn add(&self, connection: usize, capable: bool) -> Member {
        let token = Arc::new(());
        self.edit(|screens| {
            // The same screen in a new role (a staged lane that now leads, or a lead after a
            // rebuild) keeps its open cursor stream; the old role's member no longer owns it.
            let (stream, draw) = match screens.remove(&connection) {
                Some(screen) if capable => (screen.stream, screen.draw),
                _ => (None, false),
            };
            screens.insert(
                connection,
                Screen {
                    token: token.clone(),
                    capable,
                    stream,
                    draw,
                },
            );
        });
        Member {
            group: self.clone(),
            connection,
            token,
        }
    }

    #[cfg(test)]
    pub(super) fn apart_requested(&self) -> bool {
        *self.requested.borrow()
    }

    pub(super) fn open(
        &self,
        connection: usize,
        snapshots: watch::Receiver<CursorSnapshot>,
    ) -> Option<CursorSubscription> {
        let current = self.edit(|screens| {
            let screen = screens
                .get_mut(&connection)
                .filter(|screen| screen.capable)?;
            let (tx, rx) = watch::channel(());
            screen.stream = Some(tx);
            screen.draw = false;
            Some(rx)
        })?;
        Some(CursorSubscription {
            group: self.clone(),
            connection,
            current,
            snapshots,
            apart: self.applied.clone(),
        })
    }
}

pub(super) struct Member {
    group: Group,
    connection: usize,
    token: Arc<()>,
}

impl Drop for Member {
    fn drop(&mut self) {
        self.group.edit(|screens| {
            if screens
                .get(&self.connection)
                .is_some_and(|screen| Arc::ptr_eq(&screen.token, &self.token))
            {
                screens.remove(&self.connection);
            }
        });
    }
}

pub struct CursorSubscription {
    group: Group,
    connection: usize,
    current: watch::Receiver<()>,
    pub snapshots: watch::Receiver<CursorSnapshot>,
    pub apart: watch::Receiver<bool>,
}

impl CursorSubscription {
    pub fn draw(&self, draw: bool) {
        self.update(|screen| screen.draw = draw);
    }

    pub async fn cancelled(&self) {
        let _ = self.current.clone().changed().await;
    }

    fn update(&self, edit: impl FnOnce(&mut Screen)) {
        self.group.edit(|screens| {
            if let Some(screen) = screens.get_mut(&self.connection)
                && screen
                    .stream
                    .as_ref()
                    .is_some_and(|tx| tx.subscribe().same_channel(&self.current))
            {
                edit(screen);
            }
        });
    }
}

impl Drop for CursorSubscription {
    fn drop(&mut self) {
        self.update(|screen| {
            screen.stream = None;
            screen.draw = false;
        });
    }
}

async fn apply_mode(
    display: NestedDisplay,
    mut requested: watch::Receiver<bool>,
    applied: watch::Sender<bool>,
) {
    let mut property_may_be_set = false;
    'requests: while requested.changed().await.is_ok() {
        let apart = *requested.borrow_and_update();
        if apart {
            property_may_be_set = true;
            if set_property(&display, true).await.is_ok() {
                applied.send_replace(*requested.borrow());
                continue;
            }
            mygs_library::log::line("video", "could not set MYGS_CURSOR_APART");
        }
        // A failed enable may still have reached Xwayland. Clear in that case too.
        applied.send_replace(false);
        while property_may_be_set {
            if set_property(&display, false).await.is_ok() {
                property_may_be_set = false;
                break;
            }
            mygs_library::log::line("video", "could not clear MYGS_CURSOR_APART");
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(1)) => {},
                result = requested.changed() => {
                    if result.is_err() {
                        break 'requests;
                    }
                    requested.mark_changed();
                    continue 'requests;
                }
            }
        }
    }
    if property_may_be_set {
        let _ = set_property(&display, false).await;
    }
}

async fn set_property(display: &NestedDisplay, apart: bool) -> anyhow::Result<()> {
    use std::process::Stdio;
    let mut child = crate::gamescope_env::display_command("xprop", display)
        .args(["-root", "-f", "MYGS_CURSOR_APART", "32c", "-set"])
        .args(["MYGS_CURSOR_APART", if apart { "1" } else { "0" }])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    anyhow::ensure!(
        tokio::time::timeout(Duration::from_secs(2), child.wait())
            .await??
            .success(),
        "xprop failed"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn all_screens_must_be_ready_and_a_legacy_screen_forces_the_picture() {
        let group = Group::default();
        let lead = group.add(1, true);
        let (_, snapshots) = watch::channel(CursorSnapshot::default());
        let screen = group.open(1, snapshots.clone()).unwrap();
        assert!(!*group.requested.borrow());
        screen.draw(true);
        assert!(*group.requested.borrow());

        let joined = group.add(2, true);
        assert!(!*group.requested.borrow());
        let joined_cursor = group.open(2, snapshots.clone()).unwrap();
        joined_cursor.draw(true);
        assert!(*group.requested.borrow());

        let legacy = group.add(3, false);
        assert!(group.open(3, snapshots).is_none());
        assert!(!*group.requested.borrow());
        drop(legacy);
        assert!(*group.requested.borrow());

        drop(lead); // The joined screen becomes lead and keeps its stream.
        screen.cancelled().await;
        assert!(*group.requested.borrow());
        drop(joined);
        joined_cursor.cancelled().await;
        assert!(!*group.requested.borrow());
    }

    #[tokio::test]
    async fn reopening_a_channel_retires_its_old_writer() {
        let group = Group::default();
        let _lead = group.add(1, true);
        let (_, snapshots) = watch::channel(CursorSnapshot::default());
        let old = group.open(1, snapshots.clone()).unwrap();
        let new = group.open(1, snapshots).unwrap();
        old.cancelled().await;
        old.draw(true);
        assert!(!*group.requested.borrow());
        new.draw(true);
        drop(old);
        assert!(*group.requested.borrow());
        drop(new);
        assert!(!*group.requested.borrow());
    }
}
