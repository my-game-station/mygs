//! What changed in the library since the app last looked: a revision that moves when the
//! catalogue snapshot changes (`library.changed`), and the games the background pass stored
//! new art for (`art.ready`). The app reads it with `library.changes` on its status poll.
use serde_json::{Value, json};
use std::collections::{BTreeSet, VecDeque};
use std::sync::Mutex;

/// Art notices kept for an app that looks late; an older cursor gets `complete: false`.
const ART_KEPT: usize = 512;

#[derive(Default)]
struct Inner {
    /// Moves on each snapshot change.
    library: u64,
    /// The last art notice's number.
    seq: u64,
    /// `(seq, game id, kinds)`, oldest first.
    art: VecDeque<(u64, String, BTreeSet<&'static str>)>,
}

#[derive(Default)]
pub struct ChangeFeed(Mutex<Inner>);

impl ChangeFeed {
    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The catalogue snapshot changed (`library.changed`).
    pub fn library_changed(&self) {
        self.inner().library += 1;
    }

    /// The background pass stored new art of `kinds` for the game `id` (`art.ready`).
    pub fn art_ready(&self, id: &str, kinds: BTreeSet<&'static str>) {
        if kinds.is_empty() {
            return;
        }
        let mut inner = self.inner();
        inner.seq += 1;
        let seq = inner.seq;
        inner.art.push_back((seq, id.to_owned(), kinds));
        while inner.art.len() > ART_KEPT {
            inner.art.pop_front();
        }
    }

    /// What changed after the art notice `after` (`None`: only where things stand, so a
    /// fresh app asks nothing again): `{library, seq, art: [{id, kinds}], complete}`. One
    /// entry per game, its kinds merged. `complete` is false when notices after `after` were
    /// dropped (the app then reads everything again).
    pub fn since(&self, after: Option<u64>) -> Value {
        let inner = self.inner();
        let Some(after) = after.filter(|after| *after <= inner.seq) else {
            return json!({"library": inner.library, "seq": inner.seq, "art": [], "complete": after.is_none()});
        };
        let complete = inner
            .art
            .front()
            .is_none_or(|(first, _, _)| *first <= after + 1);
        let mut games: Vec<(String, BTreeSet<&'static str>)> = Vec::new();
        for (_, id, kinds) in inner.art.iter().filter(|(seq, _, _)| *seq > after) {
            match games.iter_mut().find(|(known, _)| known == id) {
                Some((_, known)) => known.extend(kinds.iter().copied()),
                None => games.push((id.clone(), kinds.clone())),
            }
        }
        let art: Vec<Value> = games
            .into_iter()
            .map(|(id, kinds)| json!({"id": id, "kinds": kinds}))
            .collect();
        json!({"library": inner.library, "seq": inner.seq, "art": art, "complete": complete})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_after_a_cursor_name_each_game_once_with_its_kinds() {
        let feed = ChangeFeed::default();
        let first = feed.since(None);
        assert_eq!(
            first,
            json!({"library": 0, "seq": 0, "art": [], "complete": true})
        );
        feed.art_ready("a", ["cover"].into());
        feed.library_changed();
        feed.art_ready("b", ["background"].into());
        feed.art_ready("a", ["background"].into());
        feed.art_ready("c", BTreeSet::new());
        let all = feed.since(Some(0));
        assert_eq!(all["library"], 1);
        assert_eq!(all["seq"], 3);
        assert_eq!(all["complete"], true);
        assert_eq!(
            all["art"],
            json!([{"id": "a", "kinds": ["background", "cover"]}, {"id": "b", "kinds": ["background"]}])
        );
        assert_eq!(
            feed.since(Some(2))["art"],
            json!([{"id": "a", "kinds": ["background"]}])
        );
        assert_eq!(feed.since(Some(3))["art"], json!([]));
    }

    #[test]
    fn a_cursor_older_than_the_kept_notices_or_from_another_run_is_incomplete() {
        let feed = ChangeFeed::default();
        for n in 0..(ART_KEPT + 2) {
            feed.art_ready(&format!("g{n}"), ["cover"].into());
        }
        assert_eq!(feed.since(Some(0))["complete"], false);
        assert_eq!(feed.since(Some(2))["complete"], true);
        // A cursor from before a host restart (ahead of this run's numbers).
        assert_eq!(feed.since(Some(10_000))["complete"], false);
    }
}
