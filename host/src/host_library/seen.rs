//! What a library reload saw and the host remembers: the marks each edition inherits, when
//! a game was added or installed, and Steam's play time. Taken under the library lock and
//! written after it, so a slow disk holds up nobody who reads the library.
use super::{ChangeFeed, HostLibrary, marks::Marks, play_record, play_record::PlayRecord};
use std::sync::Arc;

#[must_use = "`record` it once the library is free"]
pub(super) struct Seen {
    marks: Arc<Marks>,
    play: Arc<PlayRecord>,
    changes: Arc<ChangeFeed>,
    /// The reload changed the library.
    changed: bool,
    /// `None`: the marks are already given to each edition, or a source did not answer.
    titles: Option<Vec<Vec<String>>>,
    /// Each game and whether it is installed.
    games: Vec<(String, bool)>,
    steam_playtime: Vec<(String, u64)>,
    at: u64,
}

impl Seen {
    pub(super) fn of(
        library: &HostLibrary,
        changed: bool,
        complete: bool,
        steam_playtime: Vec<(String, u64)>,
    ) -> Self {
        let entries = library.entries.iter();
        Self {
            marks: library.marks.clone(),
            play: library.play.clone(),
            changes: library.changes(),
            changed,
            titles: complete.then(|| library.title_groups()).flatten(),
            games: entries
                .map(|e| (e.game_id.clone(), e.game.installed))
                .collect(),
            steam_playtime,
            at: play_record::now(),
        }
    }

    /// Blocks on the disk. Writes only what changed, and then moves the library revision, once for
    /// the whole reload: an app that reads the library for it finds the new dates too.
    pub(super) fn record(self) {
        let log = |what: &str, error: anyhow::Error| {
            mygs_library::log::line("host", &format!("myhost: {what}: {error:#}"));
            false
        };
        let mut changed = self.changed;
        if let Some(titles) = self.titles {
            let spread = self.marks.spread_once(&titles);
            if matches!(spread, Ok(true)) {
                let groups = titles.len();
                let line = format!("myhost: game marks given to each edition ({groups} groups)");
                mygs_library::log::line("host", &line);
            }
            changed |= spread.unwrap_or_else(|e| log("game marks", e));
        }
        let games = self.games.iter().map(|(id, on)| (id.as_str(), *on));
        let observed = self.play.observe_library(games, self.at);
        changed |= observed.unwrap_or_else(|e| log("library dates", e));
        // Writes only when a game gets its first figure, so a reload almost never does.
        let seeded = self.play.seed(&self.steam_playtime).map(|taken| taken > 0);
        changed |= seeded.unwrap_or_else(|e| log("Steam play time", e));
        if changed {
            self.changes.library_changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{HostLibrary, InProcessLibrary, LibraryInputs};
    use std::time::Duration;

    /// On one thread: a write that blocks it, or that holds the library, stops the test.
    #[tokio::test]
    async fn a_stalled_disk_holds_up_the_reload_but_not_the_library() {
        let temp = tempfile::tempdir().unwrap();
        let launcher_ini = temp.path().join("Kyty.ini");
        let none = temp.path().join("no-steam");
        let ini = format!("[Launcher]\nsteam_roots={}\n", none.display());
        std::fs::write(&launcher_ini, ini).unwrap();
        let inputs = LibraryInputs {
            launcher_ini,
            local_games: temp.path().join("config/mygs/local-games.json"),
            extensions: temp.path().join("extensions"),
            data_home: temp.path().join("data"),
        };
        let library = HostLibrary::new(inputs, mygs_extension::supervisor::Timeouts::default());
        let (play, changes) = (library.play.clone(), library.changes());
        let library = InProcessLibrary::new(library);
        let (stalled, stall) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let disk = std::thread::spawn({
            let play = play.clone();
            move || {
                let _stall = play.stall();
                stalled.send(()).unwrap();
                let _ = released.recv_timeout(Duration::from_secs(60));
            }
        });
        stall.recv().unwrap();
        let reload = tokio::spawn({
            let library = library.clone();
            async move { library.reload().await }
        });
        let read = async {
            while !library.0.lock().await.loaded() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            // What the library route reads of the record, too.
            assert_eq!(play.last_played("none"), None);
        };
        let read = tokio::time::timeout(Duration::from_secs(30), read).await;
        read.expect("the library waits for the disk");
        assert!(!reload.is_finished());
        let before = changes.since(None);
        release.send(()).unwrap();
        reload.await.unwrap();
        disk.join().unwrap();
        // One step for the new library and its dates together.
        let step = |feed: &serde_json::Value| feed["library"].as_u64().unwrap();
        assert_eq!(step(&before), 0);
        assert_eq!(step(&changes.since(None)), 1);
        library.reload().await;
        assert_eq!(step(&changes.since(None)), 1);
    }
}
