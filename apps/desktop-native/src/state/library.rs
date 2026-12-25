//! The library (port of `lib/state/library.ts` and the sort in `lib/model.ts`): every host's
//! games, the shelf with its filters (`filters.rs`), search and sort, Hide and favourites kept
//! with the host (`marks.rs`), and the play record's summary for its sort and
//! filter. No iced types: the view reads it.
use super::filters::{
    FilterRow, Filters, filter_rows, hidden_matches, play_matches, status_matches,
};
use super::kept::{INPUTS, Kept, Titles, Tracked};
use super::marks::{Effects, MarkPut, Pending, host_marks, keys, pending_json, pending_marks};
use super::now_playing::NowPlaying;
use super::titles::{self, Game, Mark, PlaysFirst, Title, shelf_rank};
use crate::i18n::tr;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashSet;

/// What the empty shelf says and offers (`Empty` in `Library.svelte`).
#[derive(Clone, Debug, PartialEq)]
pub enum EmptyAction {
    /// The app did not start: ask for everything again.
    StartAgain,
    ShowVisible,
    ClearFilters,
    BrowseLibrary,
    PairDevice,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EmptyState {
    pub icon: &'static str,
    /// The words, or their key.
    pub line: &'static str,
    pub action: &'static str,
    pub on: EmptyAction,
}

#[derive(Clone, Debug, Default)]
pub struct Library {
    /// Every host's games, this host first, then paired hosts in their saved order.
    pub games: Tracked<Vec<Game>>,
    /// Paired hosts as `(id, name)`, from `bootstrap`'s profiles.
    pub profiles: Tracked<Vec<(String, String)>>,
    pub local_name: String,
    pub local_available: bool,
    /// Hosts whose last read said they are online.
    pub connected: Vec<String>,
    /// Hosts that removed this device.
    pub revoked: Vec<String>,
    pub favorites: Tracked<Vec<String>>,
    pub hidden: Tracked<Vec<String>>,
    /// This device's own recently played keys (`settings.recent`).
    pub recent: Tracked<Vec<String>>,
    pub play_first: Tracked<Vec<String>>,
    pub pending: Vec<Pending>,
    pub filters: Tracked<Filters>,
    pub query: Tracked<String>,
    /// Games with a download job (downloading, queued, paused or failed), by key; filled by
    /// the downloads group. They rank 1.
    pub downloading: Tracked<HashSet<String>>,
    /// Settings › Appearance › Library layout is Shelf.
    pub shelf_view: bool,
    /// The focused tile's title key.
    pub focused: Option<String>,
    pub detail: Option<String>,
    pub context: Option<String>,
    pub embedded: bool,
    pub executables: std::collections::HashMap<String, String>,
    pub live_detail: Option<String>,
    pub focus_epoch: u64,
    pub add: super::add_game::Form,
    pub refresh_pending: usize,
    pub refresh_failed: bool,
    /// The last refresh found this host down, and its return has not been acted on.
    pub host_down: bool,
    /// The first read has not ended yet: the shelf shows placeholders.
    pub loading: bool,
    /// The app could not start: nothing was read, and nothing will come by itself.
    pub start_failed: bool,
    /// A host answered: the kept lists are not drawn any more.
    answered: bool,
    /// The group's now-playing snapshot; once known it decides every game's `running`.
    pub now_playing: NowPlaying,
    /// The Library's list, the Favorites' and every title, kept until an input changes.
    kept: RefCell<[Kept; 3]>,
}

impl Library {
    /// Before the first read: the shelf shows placeholders.
    pub fn loading() -> Self {
        Self {
            loading: true,
            ..Self::default()
        }
    }

    /// `bootstrap`'s settings and paired hosts (`applyBoot`). Hosts no longer saved leave
    /// with their games.
    pub fn apply_boot(&mut self, boot: &Value) {
        self.apply_lists(&boot["settings"]);
        self.apply_hosts(boot);
    }

    /// This device's own lists, as its settings keep them.
    fn apply_lists(&mut self, settings: &Value) {
        self.favorites.set(keys(&settings["favorites"]));
        self.hidden.set(keys(&settings["hidden"]));
        self.recent.set(keys(&settings["recent"]));
        self.play_first.set(keys(&settings["playFirst"]));
        self.pending = pending_marks(&settings["marksPending"]);
        self.shelf_view = settings["view"] == "shelf";
    }

    /// The hosts of a `bootstrap` reply. Null profiles: this host did not say who is in the
    /// group, so the devices known before stay with their games.
    pub fn apply_hosts(&mut self, boot: &Value) {
        self.start_failed = false;
        if let Some(profiles) = boot["profiles"].as_array() {
            let profiles = profiles
                .iter()
                .filter_map(|p| {
                    let id = p["id"].as_str()?.to_owned();
                    let name = p["name"].as_str().unwrap_or(tr("Remote host")).to_owned();
                    Some((id, name))
                })
                .collect();
            self.profiles.set(profiles);
        }
        self.local_available = boot["localAvailable"].as_bool().unwrap_or(false);
        self.local_name = boot["localHostName"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let hosts = self.hosts();
        self.games.retain(|g| hosts.contains(&g.host_id));
        self.connected.retain(|id| hosts.contains(id));
        self.revoked.retain(|id| hosts.contains(id));
    }

    /// The hosts to read: this one first, then the paired hosts.
    pub fn hosts(&self) -> Vec<String> {
        std::iter::once("local".to_owned())
            .chain(self.profiles.iter().map(|(id, _)| id.clone()))
            .collect()
    }

    pub fn host_name(&self, id: &str) -> String {
        if id == "local" {
            return if self.local_name.is_empty() {
                tr("This host").into()
            } else {
                self.local_name.clone()
            };
        }
        self.profiles
            .iter()
            .find(|(p, _)| p == id)
            .map_or_else(|| tr("Remote host").into(), |(_, name)| name.clone())
    }

    /// The game's `shelf_rank`. One whose setup runs still needs it.
    pub fn rank(&self, game: &Game) -> u8 {
        let near = game.installed() || game.needs_setup();
        if near && !game.online {
            shelf_rank::AWAY
        } else if game.installed() {
            shelf_rank::PLAYABLE
        } else if near {
            shelf_rank::NEEDS_SETUP
        } else if self.downloading.contains(&game.key()) {
            shelf_rank::DOWNLOADING
        } else {
            shelf_rank::NOT_INSTALLED
        }
    }

    /// Whether the title waits for the setup of the copy it shows, and no other copy plays.
    pub fn title_needs_setup(&self, title: &Title) -> bool {
        self.title_rank(title) == shelf_rank::NEEDS_SETUP
    }

    /// The rank of the copy it shows. A copy that needs setup, chosen by the owner, does not
    /// take a title away from the playable ones.
    fn title_rank(&self, title: &Title) -> u8 {
        let rank = |i: usize| self.rank(&self.games[i]);
        let playable = |&i: &usize| rank(i) == shelf_rank::PLAYABLE;
        match rank(title.first) {
            shelf_rank::NEEDS_SETUP if title.variants.iter().any(playable) => shelf_rank::PLAYABLE,
            shown => shown,
        }
    }

    /// One host's `library` reply (`applyHost`). Its games replace that host's games, in host
    /// order; an offline host that sent none keeps the ones shown, marked offline (not one
    /// that removed this device). A host that keeps marks decides this device's keys of its
    /// games, except changes it has not confirmed, which are sent to it again.
    pub fn apply_host(&mut self, host_id: &str, data: &Value) -> Effects {
        self.answered = true;
        let online = data["online"] == true;
        let revoked = data["revoked"] == true;
        let listed = titles::normalize_games(data, host_id, online);
        let mut next = listed.clone();
        let before: Vec<Game> = self
            .games
            .iter()
            .filter(|g| g.host_id == host_id)
            .cloned()
            .collect();
        if !online && next.is_empty() && !before.is_empty() && !revoked {
            next = before
                .into_iter()
                .map(|game| Game {
                    online: false,
                    ..game
                })
                .collect();
        }
        self.games.retain(|g| g.host_id != host_id);
        self.games.extend(next);
        let order = self.hosts();
        let at = |id: &str| order.iter().position(|h| h == id).unwrap_or(order.len());
        self.games.sort_by_key(|g| at(&g.host_id));
        self.now_playing.mark(&mut self.games);
        let toggle = |list: &mut Vec<String>, on: bool| {
            list.retain(|id| id != host_id);
            if on {
                list.push(host_id.to_owned());
            }
        };
        toggle(&mut self.connected, online);
        toggle(&mut self.revoked, revoked);

        let mut effects = Effects::default();
        let keeps = listed.iter().any(|g| g.mark(Mark::Favorite).is_some());
        if revoked || !online || !keeps {
            return effects;
        }
        let shown: Vec<_> = listed.iter().collect();
        for pending in &self.pending {
            if let Some(game) = listed.iter().find(|g| g.key() == pending.key) {
                effects.puts.push(MarkPut {
                    host_id: host_id.to_owned(),
                    game_id: game.id.clone(),
                    mark: pending.mark,
                    on: pending.on,
                });
            }
        }
        for mark in Mark::ALL {
            let held: Vec<&str> = self
                .pending
                .iter()
                .filter(|p| p.mark == mark)
                .map(|p| p.key.as_str())
                .collect();
            let list = host_marks(self.list(mark), host_id, &shown, mark, &held);
            if &list != self.list(mark) {
                effects.saves.push(json!({mark.list(): list}));
                *self.list_mut(mark) = list;
            }
        }
        effects
    }

    /// This host's control `status`: the game in its own window, or the one a device streams,
    /// is running; every other local game is not.
    /// Once the group's snapshot is known it decides instead.
    pub fn apply_host_status(&mut self, status: &Value) {
        let Some(local) = status["local_game_running"].as_bool() else {
            return;
        };
        if self.now_playing.known {
            return;
        }
        let streamed = status["stream_game_running"] == true;
        for i in 0..self.games.len() {
            let g = &self.games[i];
            let running = (local && status["local_game_id"] == g.id)
                || (streamed && status["running_game_id"] == g.id);
            // The same answer comes every few seconds: only a new one is written.
            if g.host_id == "local" && g.raw["running"] != running {
                self.games[i].raw["running"] = Value::Bool(running);
            }
        }
    }

    /// `drawKept`: the lists the bridge kept from the last run, drawn while no host answered.
    /// Nothing is known to be running; a paired host's games are drawn as reachable.
    pub fn apply_kept(&mut self, host_id: &str, data: &Value) {
        if self.answered || self.games.iter().any(|g| g.host_id == host_id) {
            return;
        }
        let online = host_id != "local" || self.local_available;
        let kept: Vec<Game> = titles::normalize_games(data, host_id, online)
            .into_iter()
            .map(|mut game| {
                game.raw["running"] = Value::Bool(false);
                game
            })
            .collect();
        self.games.extend(kept);
        self.now_playing.mark(&mut self.games);
    }

    /// A now-playing snapshot: every game of every host is running exactly when it is listed.
    pub fn apply_now_playing(&mut self, snapshot: &Value) {
        self.now_playing.apply(snapshot);
        if !self.now_playing.marked(&self.games) {
            self.now_playing.mark(&mut self.games);
        }
    }

    fn list(&self, mark: Mark) -> &Vec<String> {
        match mark {
            Mark::Favorite => &self.favorites,
            Mark::Hidden => &self.hidden,
        }
    }

    fn list_mut(&mut self, mark: Mark) -> &mut Vec<String> {
        match mark {
            Mark::Favorite => &mut self.favorites,
            Mark::Hidden => &mut self.hidden,
        }
    }

    /// A game this device's host can download (the plays-first rule's last step).
    // shortcut: reads the game's declared capabilities only, not the store list (installation.ts `installSource`); the stores group adds it.
    fn downloadable(game: &Game) -> bool {
        let declared = game.raw["install_capabilities"].as_array();
        game.online
            && game.host_id == "local"
            && !game.installed()
            && declared.is_none_or(|kinds| kinds.iter().any(|k| k == "install"))
    }

    fn plays_first_with<T>(&self, work: impl FnOnce(&PlaysFirst) -> T) -> T {
        let rank = |g: &Game| self.rank(g);
        let downloadable = Self::downloadable;
        work(&PlaysFirst {
            play_first: &self.play_first,
            rank: &rank,
            downloadable: Some(&downloadable),
        })
    }

    /// Everything `shelf` and `titles` depend on, and what they don't. This is the one place
    /// that says so: each field must be named here, so a new one does not compile until it is
    /// put on its side. A value on the left has to be `Tracked`.
    ///
    /// `games` carries what a host says of each game: that the host is online, installed,
    /// playing now, title, edition and family, store, kind, and the play record's summary.
    /// A host's name and order are in `profiles`. Of a download only that there is one counts,
    /// not how far it is. Not in the library at all, and not used by the list: the language,
    /// the clock, the window's size, the scroll position and the covers.
    fn inputs(&self) -> [u64; INPUTS] {
        let Self {
            games,
            profiles,
            favorites,
            hidden,
            recent,
            play_first,
            filters,
            query,
            downloading,
            // Marks a game's `raw`, which counts.
            now_playing: _,
            // Kept beside `games`, whose `online` counts.
            connected: _,
            revoked: _,
            local_name: _,
            local_available: _,
            pending: _,
            shelf_view: _,
            focused: _,
            detail: _,
            context: _,
            embedded: _,
            executables: _,
            live_detail: _,
            focus_epoch: _,
            add: _,
            refresh_pending: _,
            refresh_failed: _,
            host_down: _,
            loading: _,
            start_failed: _,
            answered: _,
            kept: _,
        } = self;
        #[allow(unused_mut)]
        let mut numbers = [
            games.number(),
            profiles.number(),
            favorites.number(),
            hidden.number(),
            recent.number(),
            play_first.number(),
            filters.number(),
            query.number(),
            downloading.number(),
        ];
        #[cfg(test)]
        if let Some(i) = tests::UNSEEN.get() {
            numbers[i] = 0;
        }
        numbers
    }

    /// Drops the kept lists, so a test can hold them against new ones.
    #[cfg(test)]
    pub fn forget(&mut self) {
        self.kept = Default::default();
    }

    /// The titles of every host's games.
    pub fn titles(&self) -> Titles {
        self.kept.borrow_mut()[2].get(self.inputs(), || self.build_titles())
    }

    fn build_titles(&self) -> Vec<Title> {
        self.plays_first_with(|ctx| titles::build_titles(&self.games, ctx))
    }

    fn host_value(&self) -> String {
        let host = &self.filters.host;
        if host == "all" || self.hosts().contains(host) {
            host.clone()
        } else {
            "all".into()
        }
    }

    /// The shelf, one entry per title (`libraryGames`). Hidden and Favorites go by the title;
    /// search, Source, Host, Status and Play status by variant: a title stays when any
    /// variant passes and shows the passing variant that plays first. Sorted by the shown
    /// variants, the shelf rank first in every order; running titles go first. A family's
    /// titles then follow its first one.
    pub fn shelf(&self, favorites: bool) -> Titles {
        self.kept.borrow_mut()[usize::from(favorites)]
            .get(self.inputs(), || self.build_shelf(favorites))
    }

    fn build_shelf(&self, favorites: bool) -> Vec<Title> {
        let f = &*self.filters;
        let host = self.host_value();
        let query = titles::Query::new(&self.query);
        let passes = |g: &Game| {
            (f.extras || !g.demo_or_test())
                && (query.is_blank()
                    || query.matches(&format!(
                        "{} {}",
                        g.title,
                        g.text("serial").unwrap_or_default()
                    )))
                && (f.source == "all" || g.source == f.source)
                && (host == "all" || g.host_id == host)
                && status_matches(&f.status, self.rank(g))
                && play_matches(&f.play, g.play_status())
        };
        let mut shown: Vec<Title> = self.plays_first_with(|ctx| {
            titles::build_titles(&self.games, ctx)
                .into_iter()
                .filter(|t| hidden_matches(&f.hidden, self.marked(t, Mark::Hidden)))
                .filter(|t| !favorites || self.marked(t, Mark::Favorite))
                .filter_map(|title| {
                    let passing: Vec<usize> = title
                        .variants
                        .iter()
                        .copied()
                        .filter(|&i| passes(&self.games[i]))
                        .collect();
                    if passing.is_empty() {
                        return None;
                    }
                    let first = if passing.len() == title.variants.len() {
                        title.first
                    } else {
                        titles::plays_first(&self.games, &passing, ctx)
                    };
                    Some(Title { first, ..title })
                })
                .collect()
        });
        let recent = |t: &Title| {
            t.variants
                .iter()
                .filter_map(|&i| {
                    let key = self.games[i].key();
                    self.recent.iter().position(|k| *k == key)
                })
                .min()
        };
        // For you: the title played last leads its group, then the host's score. Both count
        // every copy, as on the TV and the phone.
        let last_played = |t: &Title| {
            let copies = t.variants.iter().map(|&i| &self.games[i]);
            copies.filter_map(Game::last_played).fold(0.0, f64::max)
        };
        let latest = shown.iter().map(last_played).fold(0.0, f64::max);
        let pinned = shown
            .iter()
            .find(|t| latest > 0.0 && last_played(t) == latest)
            .map(|t| t.key.clone());
        let order = |t: &Title| -> f64 {
            let game = &self.games[t.first];
            match f.sort.as_str() {
                "recent" => match (game.last_played(), recent(t)) {
                    (Some(at), _) => -at,
                    (None, Some(rank)) => 1e13 + rank as f64,
                    (None, None) => f64::INFINITY,
                },
                "for-you" if pinned.as_ref() == Some(&t.key) => f64::NEG_INFINITY,
                "for-you" => -t
                    .variants
                    .iter()
                    .map(|&i| self.games[i].for_you())
                    .fold(0.0, f64::max),
                "play-time" => -game.play_secs(),
                "rating" => -game.play_rating(),
                _ => 0.0,
            }
        };
        let rows: Vec<(bool, u8, f64, titles::NameKey)> = shown
            .iter()
            .map(|t| {
                (
                    !t.variants.iter().any(|&i| self.games[i].running()),
                    if f.playable_first {
                        self.title_rank(t)
                    } else {
                        0
                    },
                    order(t),
                    titles::NameKey::new(&titles::title_name(&self.games, t, t.first)),
                )
            })
            .collect();
        let mut index: Vec<usize> = (0..shown.len()).collect();
        index.sort_by(|&a, &b| {
            let (a, b) = (&rows[a], &rows[b]);
            a.0.cmp(&b.0)
                .then(a.1.cmp(&b.1))
                .then(a.2.partial_cmp(&b.2).unwrap_or(Ordering::Equal))
                .then_with(|| {
                    let name = a.3.order(&b.3);
                    if f.sort == "title-desc" {
                        name.reverse()
                    } else {
                        name
                    }
                })
        });
        // A family stays together only inside one running and one Playable first group.
        let groups: std::collections::HashMap<String, (bool, u8)> = shown
            .iter()
            .zip(&rows)
            .map(|(t, row)| (t.key.clone(), (row.0, row.1)))
            .collect();
        let mut sorted: Vec<Option<Title>> = shown.drain(..).map(Some).collect();
        titles::families_together(
            index.into_iter().filter_map(|i| sorted[i].take()).collect(),
            |t| groups[&t.key],
        )
    }

    /// A title is a favourite, or hidden, when any of its variants is (marks.ts).
    pub fn marked(&self, title: &Title, mark: Mark) -> bool {
        let list = self.list(mark);
        title
            .variants
            .iter()
            .any(|&i| list.contains(&self.games[i].key()))
    }

    pub fn has_filters(&self) -> bool {
        let f = &self.filters;
        !self.query.is_empty()
            || f.status != "all"
            || f.play != "all"
            || f.source != "all"
            || f.host != "all"
            || f.hidden != "visible"
    }

    /// `onlyHiddenView`: only hidden games are listed and nothing else narrows them.
    pub fn only_hidden_view(&self, favorites: bool) -> bool {
        let f = &self.filters;
        f.hidden == "hidden"
            && !favorites
            && self.query.is_empty()
            && f.status == "all"
            && f.play == "all"
            && f.source == "all"
            && f.host == "all"
    }

    pub fn empty_state(&self, favorites: bool) -> EmptyState {
        let (icon, line, action, on) = if self.start_failed {
            (
                "circle-alert",
                "start.failed",
                "common.retry",
                EmptyAction::StartAgain,
            )
        } else if self.only_hidden_view(favorites) {
            (
                "eye-off",
                tr("No hidden games"),
                tr("Show visible games"),
                EmptyAction::ShowVisible,
            )
        } else if self.has_filters() {
            (
                "library",
                tr("No matching games"),
                tr("Clear filters"),
                EmptyAction::ClearFilters,
            )
        } else if favorites {
            (
                "heart",
                tr("No favorites yet"),
                tr("Browse library"),
                EmptyAction::BrowseLibrary,
            )
        } else {
            (
                "library",
                tr("No games yet"),
                tr("Pair a device"),
                EmptyAction::PairDevice,
            )
        };
        EmptyState {
            icon,
            line,
            action,
            on,
        }
    }

    /// The filter value as its row shows it; a host no longer listed reads as All hosts.
    pub fn filter_value(&self, key: &str) -> String {
        let f = &self.filters;
        match key {
            "status" => f.status.clone(),
            "play" => f.play.clone(),
            "source" => f.source.clone(),
            "host" => self.host_value(),
            "hidden" => f.hidden.clone(),
            "extras" => f.extras.to_string(),
            "playable" => f.playable_first.to_string(),
            _ => f.sort.clone(),
        }
    }

    /// A filter row changed; the shelf follows at once.
    pub fn set_filter(&mut self, key: &str, value: &str) {
        let f = &mut self.filters;
        let value = value.to_owned();
        match key {
            "status" => f.status = value,
            "play" => f.play = value,
            "source" => f.source = value,
            "host" => f.host = value,
            "hidden" => f.hidden = value,
            "sort" => f.sort = value,
            "extras" => f.extras = value == "true",
            "playable" => f.playable_first = value == "true",
            _ => {}
        }
    }

    /// The pad's Left and Right on a filter row: the previous or next value, kept in range;
    /// a switch flips.
    pub fn step_filter(&mut self, key: &str, by: isize) {
        if key == "extras" {
            self.filters.extras = !self.filters.extras;
            return;
        }
        if key == "playable" {
            self.filters.playable_first = !self.filters.playable_first;
            return;
        }
        let (sort, show) = self.filter_rows();
        let Some(row) = sort.iter().chain(&show).find(|r| r.key == key) else {
            return;
        };
        let current = self.filter_value(key);
        let at = row
            .values
            .iter()
            .position(|(v, _)| *v == current)
            .unwrap_or(0);
        let next = (at as isize + by).clamp(0, row.values.len() as isize - 1) as usize;
        if let Some((value, _)) = row.values.get(next) {
            let value = value.clone();
            self.set_filter(key, &value);
        }
    }

    /// A click or A on a filter row: the next value, the first after the last.
    pub fn cycle_filter(&mut self, key: &str) {
        let (sort, show) = self.filter_rows();
        let count = sort
            .iter()
            .chain(&show)
            .find(|r| r.key == key)
            .map_or(0, |r| r.values.len());
        let current = self.filter_value(key);
        let last = sort
            .iter()
            .chain(&show)
            .find(|r| r.key == key)
            .and_then(|r| r.values.last())
            .is_some_and(|(v, _)| *v == current);
        if count > 0 && last {
            self.step_filter(key, -(count as isize));
        } else {
            self.step_filter(key, 1);
        }
    }

    pub fn reset_filters(&mut self) {
        self.filters.set(Filters::default());
    }

    pub fn clear_filters(&mut self) {
        self.query.clear();
        self.reset_filters();
    }

    /// The column's rows from the sources and hosts there are now.
    pub fn filter_rows(&self) -> (Vec<FilterRow>, Vec<FilterRow>) {
        let mut sources = vec![("all".to_owned(), tr("All sources").to_owned())];
        for game in &self.games {
            if !sources.iter().skip(1).any(|(id, _)| *id == game.source) {
                sources.push((game.source.clone(), game.source_name().to_owned()));
            }
        }
        let hosts = std::iter::once(("all".to_owned(), tr("All hosts").to_owned()))
            .chain(self.hosts().into_iter().map(|id| {
                let name = self.host_name(&id);
                (id, name)
            }))
            .collect();
        filter_rows(sources, hosts)
    }

    /// Favourite, or Hide and Show, for a title (`setMark`): every variant gets the title's
    /// new state. This device's keys change at once; each host that keeps marks is told, and
    /// until it confirms the change waits in the pending list, saved with the keys.
    pub fn set_mark(&mut self, title: &Title, mark: Mark) -> Effects {
        let on = !self.marked(title, mark);
        let variants: Vec<Game> = title
            .variants
            .iter()
            .map(|&i| self.games[i].clone())
            .collect();
        let keys: Vec<String> = variants.iter().map(Game::key).collect();
        let list = self.list_mut(mark);
        if on {
            for key in &keys {
                if !list.contains(key) {
                    list.push(key.clone());
                }
            }
        } else {
            list.retain(|k| !keys.contains(k));
        }
        let mut save = json!({mark.list(): self.list(mark)});
        let mut effects = Effects::default();
        let told: Vec<&Game> = variants.iter().filter(|g| g.mark(mark).is_some()).collect();
        for copy in &told {
            let key = copy.key();
            self.pending.retain(|p| !(p.key == key && p.mark == mark));
            self.pending.push(Pending { key, mark, on });
            // A host that did not answer its last read is told with its next one.
            if copy.online {
                effects.puts.push(MarkPut {
                    host_id: copy.host_id.clone(),
                    game_id: copy.id.clone(),
                    mark,
                    on,
                });
            }
        }
        if !told.is_empty() {
            save["marksPending"] = pending_json(&self.pending);
        }
        effects.saves.push(save);
        effects
    }

    /// The host confirmed a mark: the game says so, and the change leaves the pending list.
    pub fn mark_confirmed(&mut self, put: &MarkPut) -> Effects {
        let key = format!("{}:{}", put.host_id, put.game_id);
        if let Some(game) = self.games.iter_mut().find(|g| g.key() == key) {
            game.raw[put.mark.field()] = Value::Bool(put.on);
        }
        let before = self.pending.len();
        self.pending
            .retain(|p| !(p.key == key && p.mark == put.mark && p.on == put.on));
        let mut effects = Effects::default();
        if self.pending.len() != before {
            effects
                .saves
                .push(json!({"marksPending": pending_json(&self.pending)}));
        }
        effects
    }

    /// Hidden titles this device knows of.
    pub fn hidden_count(&self) -> usize {
        if self.hidden.is_empty() {
            return 0;
        }
        self.titles()
            .iter()
            .filter(|t| {
                self.marked(t, Mark::Hidden)
                    && (self.filters.extras
                        || t.variants.iter().any(|&i| !self.games[i].demo_or_test()))
            })
            .count()
    }

    /// The focused tile in `shelf`: the remembered title while it is there, else the first.
    pub fn focused_in(&self, shelf: &[Title]) -> Option<usize> {
        let key = self.focused.as_deref();
        shelf
            .iter()
            .position(|t| Some(t.key.as_str()) == key)
            .or_else(|| (!shelf.is_empty()).then_some(0))
    }
}

#[cfg(test)]
#[path = "library_tests.rs"]
mod tests;
