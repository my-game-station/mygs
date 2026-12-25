//! Games and titles (port of `lib/model.ts` games, `lib/titles.ts` and `lib/search.ts`): the
//! games of every host grouped into one entry per game, the variant each title plays first,
//! the name and caption its tile draws, the search match and the title order.
use crate::i18n::tr;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::HashMap;

/// One game as a host lists it. The typed fields are the ones every screen reads; the rest
/// stays in `raw`, as the web app keeps the host's whole record.
#[derive(Clone, Debug, PartialEq)]
pub struct Game {
    pub id: String,
    pub host_id: String,
    pub title: String,
    pub source: String,
    pub online: bool,
    pub raw: Value,
}

/// A favourite or hidden mark (`marks.ts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mark {
    Favorite,
    Hidden,
}

impl Mark {
    pub const ALL: [Mark; 2] = [Mark::Favorite, Mark::Hidden];
    /// The field on a host's game and the body key of `PUT games/<id>/marks`.
    pub fn field(self) -> &'static str {
        match self {
            Mark::Favorite => "favorite",
            Mark::Hidden => "hidden",
        }
    }
    /// The setting that holds this device's keys of the mark.
    pub fn list(self) -> &'static str {
        match self {
            Mark::Favorite => "favorites",
            Mark::Hidden => "hidden",
        }
    }
}

impl Game {
    /// `gameKey`: `<hostId>:<game id>`.
    pub fn key(&self) -> String {
        format!("{}:{}", self.host_id, self.id)
    }
    pub fn text(&self, field: &str) -> Option<&str> {
        self.raw[field].as_str().filter(|value| !value.is_empty())
    }
    pub fn number(&self, field: &str) -> Option<f64> {
        self.raw[field].as_f64()
    }
    /// `gameInstalled`: anything but an explicit `installed: false`.
    pub fn installed(&self) -> bool {
        self.raw["installed"] != Value::Bool(false)
    }
    /// What its source is called: our name for it, else the one the extension gives itself.
    pub fn source_name(&self) -> &str {
        let ours = source_name(&self.source);
        let own = self.text("source_name").map(str::trim);
        own.filter(|own| !own.is_empty() && ours == self.source.trim())
            .unwrap_or(ours)
    }
    /// The logo of its source, in colour once the game is installed.
    pub fn source_icon(&self) -> &'static str {
        let icon = source_icon(&self.source);
        if self.installed() {
            icon
        } else {
            plain_icon(icon)
        }
    }
    /// A recomp that cannot play yet: its game file is not chosen, or it was never set up.
    pub fn needs_setup(&self) -> bool {
        let state = self.raw["install_state"].as_str();
        !self.installed() && matches!(state, Some("needs_input" | "not_built"))
    }
    pub fn running(&self) -> bool {
        self.raw["running"] == Value::Bool(true)
    }
    /// A demo or a test build (the host's `variant_kind`), not a game the owner bought.
    pub fn demo_or_test(&self) -> bool {
        matches!(self.text("variant_kind"), Some("demo" | "test"))
    }
    /// The host's word on a mark; `None` from a host that keeps no marks.
    pub fn mark(&self, mark: Mark) -> Option<bool> {
        self.raw[mark.field()].as_bool()
    }
    /// The play record's summary on the library entry.
    pub fn last_played(&self) -> Option<f64> {
        self.number("last_played").filter(|at| *at > 0.0)
    }
    pub fn play_secs(&self) -> f64 {
        self.number("play_secs").unwrap_or_default()
    }
    /// The host's For you score; none from an older host is 0.
    pub fn for_you(&self) -> f64 {
        self.number("for_you").unwrap_or_default().max(0.0)
    }
    pub fn play_rating(&self) -> f64 {
        self.number("play_rating").unwrap_or_default()
    }
    pub fn play_status(&self) -> Option<&str> {
        self.text("play_status")
    }
}

/// `normalizeGames`: a host's `library` reply as games of `host_id`.
pub fn normalize_games(raw: &Value, host_id: &str, online: bool) -> Vec<Game> {
    let items = raw
        .as_array()
        .or_else(|| raw["games"].as_array())
        .or_else(|| raw["entries"].as_array());
    let pick = |game: &Value, fields: [&str; 2], fallback: &str| {
        fields
            .iter()
            .find_map(|field| game[*field].as_str().filter(|v| !v.is_empty()))
            .unwrap_or(fallback)
            .to_owned()
    };
    items
        .into_iter()
        .flatten()
        .filter_map(|game| {
            Some(Game {
                id: game["id"].as_str()?.to_owned(),
                host_id: host_id.to_owned(),
                title: pick(game, ["title", "name"], tr("Untitled game")),
                source: pick(game, ["source", "platform"], tr("Unknown")),
                online,
                raw: game.clone(),
            })
        })
        .collect()
}

/// A game with its variants, as indices into the game list. `key` is the smallest variant
/// key (string order): it stays the same when the plays-first variant changes. `first` plays
/// first. `family` is the key of the first title of its family: a game, its remasters,
/// remakes and editions, listed side by side.
#[derive(Clone, Debug, PartialEq)]
pub struct Title {
    pub key: String,
    pub variants: Vec<usize>,
    pub first: usize,
    pub family: String,
}

/// The shelf rank of a game (`Library::rank`): how near it is to playing here.
pub mod shelf_rank {
    /// Installed, and its host is online.
    pub const PLAYABLE: u8 = 0;
    pub const NEEDS_SETUP: u8 = 1;
    pub const DOWNLOADING: u8 = 2;
    /// Installed, or waiting for its setup, on a host that is offline.
    pub const AWAY: u8 = 3;
    pub const NOT_INSTALLED: u8 = 4;
}
use shelf_rank::{AWAY, NOT_INSTALLED, PLAYABLE};

/// What picking a title's plays-first variant needs (`PlaysFirstContext`).
pub struct PlaysFirst<'a> {
    /// Variant keys the owner set to play first.
    pub play_first: &'a [String],
    /// Its `shelf_rank`.
    pub rank: &'a dyn Fn(&Game) -> u8,
    /// Among variants not installed anywhere, one that can be downloaded plays first.
    pub downloadable: Option<&'a dyn Fn(&Game) -> bool>,
}

/// A game's link keys: its variant id, the host's title key and its matched identity. A demo
/// or test build has only its variant id.
fn link_keys(game: &Game) -> Vec<String> {
    let mut keys = vec![format!("id:{}", game.id)];
    if !game.demo_or_test() {
        keys.extend(game.text("title_key").map(str::to_owned));
        keys.extend(game.text("identity_key").map(str::to_owned));
    }
    keys
}

/// A game's family keys: the host's `family`, or for a host from before this change its title and
/// identity keys, which then joined editions.
fn family_keys(game: &Game) -> Vec<String> {
    match game.raw["family"].as_array() {
        Some(keys) => keys
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        None => ["title_key", "identity_key"]
            .into_iter()
            .filter_map(|field| game.text(field).map(str::to_owned))
            .collect(),
    }
}

fn find(parent: &mut [usize], mut index: usize) -> usize {
    let mut root = index;
    while parent[root] != root {
        root = parent[root];
    }
    while parent[index] != root {
        let next = parent[index];
        parent[index] = root;
        index = next;
    }
    root
}

/// The smaller index stays the root, so a group's root is its first member.
fn join(parent: &mut [usize], one: usize, other: usize) {
    let (a, b) = (find(parent, one), find(parent, other));
    if a != b {
        parent[a.max(b)] = a.min(b);
    }
}

fn store_id(game: &Game, id: Option<&str>) -> Option<String> {
    Some(format!("{}:{}", game.source, id?))
}

/// `groupTitles`: games that share any link key are one title, and each demo joins its full
/// game (same store, any host, `source_id` equal to the demo's `parent_id`). Groups keep the
/// order of their first game.
pub fn group_titles(games: &[Game]) -> Vec<Vec<usize>> {
    let mut parent: Vec<usize> = (0..games.len()).collect();
    let mut owner: HashMap<String, usize> = HashMap::new();
    let mut full: HashMap<String, usize> = HashMap::new();
    for (index, game) in games.iter().enumerate() {
        if !game.demo_or_test()
            && let Some(id) = store_id(game, game.text("source_id"))
        {
            full.entry(id).or_insert(index);
        }
        for key in link_keys(game) {
            match owner.get(&key) {
                Some(&seen) => join(&mut parent, seen, index),
                None => {
                    owner.insert(key, index);
                }
            }
        }
    }
    for (index, game) in games.iter().enumerate() {
        if game.text("variant_kind") != Some("demo") {
            continue;
        }
        if let Some(&full_game) =
            store_id(game, game.text("parent_id")).and_then(|id| full.get(&id))
        {
            join(&mut parent, full_game, index);
        }
    }
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut at: HashMap<usize, usize> = HashMap::new();
    for index in 0..games.len() {
        let root = find(&mut parent, index);
        match at.get(&root) {
            Some(&group) => groups[group].push(index),
            None => {
                at.insert(root, groups.len());
                groups.push(vec![index]);
            }
        }
    }
    groups
}

/// `playsFirst`: the owner's choice, else installed on this host, else installed on an
/// online host, else the lowest rank, else the first. A variant on an offline host plays
/// first only when no variant is online; a demo or test build only when no full variant is
/// installed or can be.
pub fn plays_first(games: &[Game], variants: &[usize], ctx: &PlaysFirst) -> usize {
    if variants.len() == 1 {
        return variants[0];
    }
    let rank = |i: usize| (ctx.rank)(&games[i]);
    let online: Vec<usize> = variants
        .iter()
        .copied()
        .filter(|&i| games[i].online && rank(i) != AWAY)
        .collect();
    let mut candidates = if online.is_empty() {
        variants.to_vec()
    } else {
        online
    };
    let full: Vec<usize> = candidates
        .iter()
        .copied()
        .filter(|&i| !games[i].demo_or_test())
        .collect();
    let can_download = |i: usize| ctx.downloadable.is_none_or(|can| can(&games[i]));
    if full.len() < candidates.len()
        && full
            .iter()
            .any(|&i| rank(i) != NOT_INSTALLED || can_download(i))
    {
        candidates = full;
    }
    let chosen = candidates
        .iter()
        .copied()
        .filter_map(|i| {
            let key = games[i].key();
            ctx.play_first
                .iter()
                .position(|k| *k == key)
                .map(|at| (at, i))
        })
        .min();
    if let Some((_, i)) = chosen {
        return i;
    }
    let installed: Vec<usize> = candidates
        .iter()
        .copied()
        .filter(|&i| rank(i) == PLAYABLE)
        .collect();
    if let Some(&here) = installed
        .iter()
        .find(|&&i| games[i].host_id == "local")
        .or(installed.first())
    {
        return here;
    }
    let lowest = candidates
        .iter()
        .copied()
        .min_by_key(|&i| rank(i))
        .unwrap_or(variants[0]);
    // Nothing installed: the first that can be downloaded keeps the tile's Download.
    if rank(lowest) == NOT_INSTALLED
        && let Some(can) = ctx.downloadable
    {
        return candidates
            .iter()
            .copied()
            .find(|&i| rank(i) == NOT_INSTALLED && can(&games[i]))
            .unwrap_or(lowest);
    }
    lowest
}

/// `buildTitles`: one title per group, each with its plays-first variant and its family:
/// titles whose games share a family key are one family.
pub fn build_titles(games: &[Game], ctx: &PlaysFirst) -> Vec<Title> {
    let groups = group_titles(games);
    let keys: Vec<String> = groups
        .iter()
        .map(|variants| {
            variants
                .iter()
                .map(|&i| games[i].key())
                .min()
                .unwrap_or_default()
        })
        .collect();
    let mut parent: Vec<usize> = (0..groups.len()).collect();
    let mut owner: HashMap<String, usize> = HashMap::new();
    for (at, variants) in groups.iter().enumerate() {
        for key in variants.iter().flat_map(|&i| family_keys(&games[i])) {
            let seen = *owner.entry(key).or_insert(at);
            join(&mut parent, seen, at);
        }
    }
    groups
        .into_iter()
        .enumerate()
        .map(|(at, variants)| Title {
            key: keys[at].clone(),
            family: keys[find(&mut parent, at)].clone(),
            first: plays_first(games, &variants, ctx),
            variants,
        })
        .collect()
}

/// Titles in their sorted order, each family's later titles in the same `group` (the
/// running and Playable first group, which the sort already orders) moved up to follow its
/// first one there, in the same order among themselves.
pub fn families_together<G: std::hash::Hash + Eq>(
    titles: Vec<Title>,
    group: impl Fn(&Title) -> G,
) -> Vec<Title> {
    let mut at: HashMap<(String, G), usize> = HashMap::new();
    let mut runs: Vec<Vec<Title>> = Vec::new();
    for title in titles {
        let key = (title.family.clone(), group(&title));
        match at.get(&key) {
            Some(&run) => runs[run].push(title),
            None => {
                at.insert(key, runs.len());
                runs.push(vec![title]);
            }
        }
    }
    runs.into_iter().flatten().collect()
}

/// `titleName`: the shown variant's name without its edition words, for a title whose
/// variants name different editions. A title of one edition, or an edition not at the end of
/// the name, keeps the whole name, so an edition's own tile never reads as the original's.
pub fn title_name(games: &[Game], title: &Title, shown: usize) -> String {
    let game = &games[shown];
    let name = game.title.as_str();
    let mixed = |edition: &str| {
        title
            .variants
            .iter()
            .any(|&i| games[i].text("edition") != Some(edition))
    };
    match game.text("edition") {
        Some(edition) if mixed(edition) && name.ends_with(edition) => {
            let rest = name[..name.len() - edition.len()]
                .trim_end_matches(|c: char| c.is_whitespace() || c == ':' || c == '-');
            if rest.is_empty() { name } else { rest }.to_owned()
        }
        _ => name.to_owned(),
    }
}

/// What a cover with several variants shows bottom left (`titleMarker`).
#[derive(Clone, Debug, PartialEq)]
pub struct Marker {
    pub sources: Vec<String>,
    pub more: usize,
    pub hosts: usize,
}

fn distinct<'a>(values: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut seen = Vec::new();
    for value in values {
        if !seen.contains(&value) {
            seen.push(value);
        }
    }
    seen
}

/// `titleMarker`: the logos of up to two different stores and `+N` for the variants not shown;
/// several copies from one store are one logo. `None` for a single variant.
pub fn title_marker(games: &[Game], title: &Title) -> Option<Marker> {
    if title.variants.len() < 2 {
        return None;
    }
    let of = |i: &usize| &games[*i];
    let sources = distinct(title.variants.iter().map(|i| of(i).source.as_str()));
    let hosts = distinct(title.variants.iter().map(|i| of(i).host_id.as_str())).len();
    if sources.len() == 1 {
        return Some(Marker {
            sources: vec![sources[0].to_owned()],
            more: 0,
            hosts,
        });
    }
    let shown: Vec<String> = sources.iter().take(2).map(|s| (*s).to_owned()).collect();
    Some(Marker {
        more: title.variants.len() - shown.len(),
        sources: shown,
        hosts: 0,
    })
}

/// `hostCount`: how many hosts have the title, shown at the right of its cover only when
/// several do.
pub fn host_count(games: &[Game], title: &Title) -> Option<String> {
    let hosts = distinct(title.variants.iter().map(|i| games[*i].host_id.as_str())).len();
    (hosts > 1).then(|| hosts.to_string())
}

/// `titleSubtitle`: the title's stores, then the host count when it spans several; one store
/// on several hosts names the hosts instead, two at most then `+N`.
pub fn title_subtitle(games: &[Game], title: &Title, host_name: &dyn Fn(&str) -> String) -> String {
    let stores = distinct(title.variants.iter().map(|i| games[*i].source_name()));
    let hosts = distinct(title.variants.iter().map(|i| games[*i].host_id.as_str()));
    if stores.len() == 1 && hosts.len() > 1 {
        let named: Vec<String> = hosts.iter().take(2).map(|h| host_name(h)).collect();
        let more = if hosts.len() > 2 {
            format!(" +{}", hosts.len() - 2)
        } else {
            String::new()
        };
        return named.join(", ") + &more;
    }
    let count = if hosts.len() > 1 {
        format!(
            " · {}",
            crate::i18n::count(hosts.len(), "1 host", "{n} hosts")
        )
    } else {
        String::new()
    };
    stores.join(", ") + &count
}

/// Reserved identities from storeIdentity.ts. An extension cannot supply
/// the service name in a built-in account's waiting label.
pub fn built_in_store(source: &str) -> bool {
    matches!(
        source_key(source).as_str(),
        "steam" | "epic" | "gog" | "amazon"
    )
}

fn source_key(source: &str) -> String {
    source
        .to_ascii_lowercase()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

/// A source's name as shown (`storeIdentity.ts`, the one table that names stores, for
/// presentation only). Keys are lower case with punctuation removed.
// shortcut: a store the host lists by its own name (`rememberedStore`) reads as its id here; read `store.list` with the stores group.
pub fn source_name(source: &str) -> &str {
    let key = source_key(source);
    match key.as_str() {
        "steam" => "Steam",
        "epic" | "epicgames" | "epicgamesstore" | "epiccloud" => "Epic Games",
        "gog" => "GOG",
        "amazon" => "Amazon Games",
        "ps5" | "kytyps5" => "KytyPS5",
        "astroport" => "AstroPort",
        "mygs" => "MyGS",
        "local" => tr("Added by you"),
        _ if source.trim().is_empty() => tr("Other source"),
        _ => source.trim(),
    }
}

/// The icon file of a source in `apps/desktop/public/sources`, by `storeIdentity.ts` icons.
pub fn source_icon(source: &str) -> &'static str {
    match source_name(source) {
        "Steam" => "steam",
        "Epic Games" => "epicgames",
        "GOG" => "gog",
        "Amazon Games" => "amazon",
        "KytyPS5" => "kytyps5",
        "AstroPort" => "astroport",
        "MyGS" => "mygs",
        _ => "other",
    }
}

/// The icon of a source without its colour, for games that are not installed (chosen by hand for each
/// logo's style). The plain controller has no colour to lose.
pub fn plain_icon(icon: &'static str) -> &'static str {
    match icon {
        "steam" => "steam-plain",
        "epicgames" => "epicgames-plain",
        "gog" => "gog-plain",
        "amazon" => "amazon-plain",
        "kytyps5" => "kytyps5-plain",
        "astroport" => "astroport-plain",
        icon => icon,
    }
}

/// Letters folded for search and order: lower case, Latin accents dropped (`normalize`'s
/// NFD and mark strip for the Latin-1 and Latin Extended-A letters).
// shortcut: accents outside U+00C0 to U+017F are kept; add unicode-normalization if a title needs more.
fn fold(c: char) -> char {
    const FROM: &str =
        "àáâãäåāăąçćĉċčďđèéêëēĕėęěĝğġģĥħìíîïĩīĭįıĵķĺļľŀłñńņňòóôõöøōŏőŕŗřśŝşšţťŧùúûüũūŭůűųŵýÿŷźżž";
    const TO: &str =
        "aaaaaaaaacccccddeeeeeeeeegggghhiiiiiiiiijklllllnnnnooooooooorrrsssstttuuuuuuuuuuwyyyzzz";
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    let lower = c.to_lowercase().next().unwrap_or(c);
    FROM.chars()
        .position(|f| f == lower)
        .and_then(|at| TO.chars().nth(at))
        .unwrap_or(lower)
}

/// `normalize`: folded words of letters and digits, one space apart.
fn normalize(value: &str) -> String {
    value
        .chars()
        .map(|c| if c.is_alphanumeric() { fold(c) } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Edit distance with adjacent swaps (`distance` in `search.ts`).
fn distance(a: &[char], b: &[char]) -> usize {
    let mut rows = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in rows[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            rows[i][j] = (rows[i - 1][j] + 1)
                .min(rows[i][j - 1] + 1)
                .min(rows[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                rows[i][j] = rows[i][j].min(rows[i - 2][j - 2] + 1);
            }
        }
    }
    rows[a.len()][b.len()]
}

/// Every letter of `term` in order inside `word`.
fn skips(word: &str, term: &[char]) -> bool {
    let mut index = 0;
    for c in word.chars() {
        if index < term.len() && c == term[index] {
            index += 1;
        }
    }
    index == term.len()
}

/// A search text made ready once for every title it is held against.
pub struct Query(Vec<(String, Vec<char>)>);

impl Query {
    pub fn new(query: &str) -> Self {
        let words = normalize(query);
        let terms = words.split_whitespace();
        Self(terms.map(|t| (t.to_owned(), t.chars().collect())).collect())
    }

    /// Without a letter or digit it matches everything.
    pub fn is_blank(&self) -> bool {
        self.0.is_empty()
    }

    /// `fuzzyMatch`: words, omitted letters (inside one word) and small typos, without
    /// reordering the shelf.
    pub fn matches(&self, title: &str) -> bool {
        let text = normalize(title);
        let words: Vec<&str> = text.split(' ').collect();
        self.0.iter().all(|(term, chars)| {
            if text.contains(term) {
                return true;
            }
            if chars.len() >= 3 && words.iter().any(|word| skips(word, chars)) {
                return true;
            }
            chars.len() >= 4
                && words.iter().any(|word| {
                    let word: Vec<char> = word.chars().collect();
                    distance(chars, &word) <= 2.min(chars.len() / 4)
                })
        })
    }
}

/// A name split for the title order of `Intl.Collator(undefined, {numeric: true, sensitivity:
/// "base"})`: case and Latin accents ignored, digit runs compared as numbers.
pub struct NameKey(Vec<(bool, String)>);

impl NameKey {
    pub fn new(name: &str) -> Self {
        let mut out: Vec<(bool, String)> = Vec::new();
        for c in name.chars() {
            let digit = c.is_ascii_digit();
            match out.last_mut() {
                Some((was, piece)) if *was == digit => piece.push(fold(c)),
                _ => out.push((digit, fold(c).to_string())),
            }
        }
        Self(out)
    }

    pub fn order(&self, other: &Self) -> Ordering {
        for (x, y) in self.0.iter().zip(&other.0) {
            let order = match (x, y) {
                ((true, x), (true, y)) => {
                    let (x, y) = (x.trim_start_matches('0'), y.trim_start_matches('0'));
                    x.len().cmp(&y.len()).then_with(|| x.cmp(y))
                }
                ((_, x), (_, y)) => x.cmp(y),
            };
            if order != Ordering::Equal {
                return order;
            }
        }
        self.0.len().cmp(&other.0.len())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;

    /// A test game: `extra` adds host fields (`title_key`, `installed`, ...).
    pub fn game(id: &str, host: &str, extra: Value) -> Game {
        let mut raw = json!({"id": id, "title": id, "source": "steam"});
        if let (Some(raw), Some(extra)) = (raw.as_object_mut(), extra.as_object()) {
            raw.extend(extra.clone());
        }
        let mut games = normalize_games(&json!([raw]), host, true);
        let mut game = games.remove(0);
        if extra["online"] == json!(false) {
            game.online = false;
        }
        game
    }

    fn keys(games: &[Game], groups: &[Vec<usize>]) -> Vec<Vec<String>> {
        groups
            .iter()
            .map(|g| g.iter().map(|&i| games[i].key()).collect())
            .collect()
    }

    #[test]
    fn same_id_on_two_hosts_and_shared_keys_are_one_title_and_links_carry_across() {
        let games = [
            game("steam:1", "local", json!({})),
            game("steam:1", "remote", json!({})),
        ];
        assert_eq!(
            keys(&games, &group_titles(&games)),
            [["local:steam:1", "remote:steam:1"]]
        );
        let games = [
            game("a", "local", json!({})),
            game("c", "local", json!({"title_key": "name:quest"})),
            game("other", "local", json!({})),
            game("a", "remote", json!({"title_key": "name:quest"})),
        ];
        assert_eq!(
            keys(&games, &group_titles(&games)),
            vec![vec!["local:a", "local:c", "remote:a"], vec!["local:other"]]
        );
        let games = [
            game(
                "steam:1",
                "local",
                json!({"title_key": "name:quest", "identity_key": "igdb:7"}),
            ),
            game(
                "local:quest-hd",
                "local",
                json!({"title_key": "name:quest hd", "identity_key": "igdb:7"}),
            ),
            game("x", "local", json!({"title_key": "name:doom"})),
        ];
        assert_eq!(group_titles(&games).len(), 2);
    }

    #[test]
    fn a_demo_joins_its_full_game_by_parent_id_and_never_by_name() {
        let games = [
            game(
                "steam:10",
                "local",
                json!({"source_id": "10", "title_key": "name:hl"}),
            ),
            game(
                "steam:11",
                "local",
                json!({"variant_kind": "demo", "parent_id": "10", "title_key": "name:other"}),
            ),
            game(
                "steam:12",
                "local",
                json!({"variant_kind": "test", "title_key": "name:hl"}),
            ),
        ];
        assert_eq!(
            keys(&games, &group_titles(&games)),
            vec![
                vec!["local:steam:10", "local:steam:11"],
                vec!["local:steam:12"]
            ]
        );
    }

    #[test]
    fn plays_first_order_choice_and_downloadable() {
        let games = [
            game("x", "remote", json!({})),
            game("x", "local", json!({})),
            game("x", "third", json!({})),
            game("x", "offline", json!({"online": false})),
        ];
        let ranks = std::cell::RefCell::new(HashMap::<String, u8>::new());
        let rank = |g: &Game| *ranks.borrow().get(&g.key()).unwrap_or(&NOT_INSTALLED);
        let pick = |variants: &[usize], play_first: &[String]| {
            plays_first(
                &games,
                variants,
                &PlaysFirst {
                    play_first,
                    rank: &rank,
                    downloadable: None,
                },
            )
        };
        assert_eq!(pick(&[0, 1, 2], &[]), 0, "nothing known: the first");
        ranks
            .borrow_mut()
            .insert("third:x".into(), shelf_rank::DOWNLOADING);
        assert_eq!(pick(&[0, 1, 2], &[]), 2, "the lowest rank");
        ranks.borrow_mut().insert("remote:x".into(), 0);
        assert_eq!(pick(&[0, 1, 2], &[]), 0, "installed on an online host");
        ranks.borrow_mut().insert("local:x".into(), 0);
        assert_eq!(pick(&[0, 1, 2], &[]), 1, "installed here wins");
        assert_eq!(pick(&[1, 0], &["remote:x".into()]), 0, "the owner's choice");
        ranks.borrow_mut().clear();
        ranks.borrow_mut().insert("offline:x".into(), AWAY);
        assert_eq!(
            pick(&[3, 0], &["offline:x".into()]),
            0,
            "a choice on an offline host gives way"
        );

        let games = [
            game(
                "epic:rl",
                "local",
                json!({"installed": false, "source": "epic"}),
            ),
            game("steam:rl", "local", json!({"installed": false})),
        ];
        let steam_only = |g: &Game| g.source == "steam";
        let ctx = PlaysFirst {
            play_first: &[],
            rank: &|_| NOT_INSTALLED,
            downloadable: Some(&steam_only),
        };
        assert_eq!(plays_first(&games, &[0, 1], &ctx), 1);
    }

    #[test]
    fn the_title_key_is_the_smallest_variant_key_whatever_plays_first() {
        let games = [
            game("x", "remote", json!({})),
            game("x", "local", json!({})),
        ];
        let rank = |g: &Game| u8::from(g.host_id != "local") * NOT_INSTALLED;
        let ctx = PlaysFirst {
            play_first: &[],
            rank: &rank,
            downloadable: None,
        };
        let titles = build_titles(&games, &ctx);
        assert_eq!((titles[0].key.as_str(), titles[0].first), ("local:x", 1));
    }

    #[test]
    fn title_name_drops_the_shown_edition_only_on_a_merged_title() {
        let games = [
            game(
                "steam:1",
                "local",
                json!({"title": "Grand Theft Auto V Enhanced", "edition": "Enhanced"}),
            ),
            game(
                "steam:2",
                "local",
                json!({"title": "Grand Theft Auto V: Legacy", "edition": "Legacy"}),
            ),
            game(
                "steam:3",
                "local",
                json!({"title": "Grand Theft Auto V Enhanced Demo", "edition": "Enhanced"}),
            ),
            game(
                "steam:4",
                "local",
                json!({"title": "Enhanced", "edition": "Enhanced"}),
            ),
            game(
                "steam:4",
                "remote",
                json!({"title": "Enhanced", "edition": "Enhanced"}),
            ),
        ];
        let title = |variants: Vec<usize>| Title {
            key: "k".into(),
            first: variants[0],
            variants,
            family: "k".into(),
        };
        assert_eq!(
            title_name(&games, &title(vec![0, 1]), 0),
            "Grand Theft Auto V"
        );
        assert_eq!(
            title_name(&games, &title(vec![0, 1]), 1),
            "Grand Theft Auto V"
        );
        assert_eq!(
            title_name(&games, &title(vec![0]), 0),
            "Grand Theft Auto V Enhanced"
        );
        assert_eq!(
            title_name(&games, &title(vec![2, 1]), 2),
            "Grand Theft Auto V Enhanced Demo"
        );
        assert_eq!(title_name(&games, &title(vec![3, 1]), 3), "Enhanced");
        // One edition on two hosts is that edition's own title: the whole name.
        assert_eq!(
            title_name(&games, &title(vec![0, 4]), 0),
            "Grand Theft Auto V Enhanced"
        );
    }

    #[test]
    fn subtitle_names_hosts_for_one_store_and_the_marker_counts() {
        let host_name = |id: &str| {
            match id {
                "local" => "This host",
                "h1" => "Living room",
                "h2" => "Deck",
                _ => "Office",
            }
            .to_owned()
        };
        let on = |host: &str, source: &str| game("steam:620", host, json!({"source": source}));
        let games = [
            on("local", "steam"),
            on("h1", "steam"),
            on("h2", "steam"),
            on("h3", "steam"),
            on("h1", "epic"),
            on("local", "epic"),
        ];
        let title = |variants: Vec<usize>| Title {
            key: "k".into(),
            first: variants[0],
            variants,
            family: "k".into(),
        };
        assert_eq!(
            title_subtitle(&games, &title(vec![0, 1]), &host_name),
            "This host, Living room"
        );
        assert_eq!(
            title_subtitle(&games, &title(vec![0, 1, 2, 3]), &host_name),
            "This host, Living room +2"
        );
        assert_eq!(
            title_subtitle(&games, &title(vec![0, 4]), &host_name),
            "Steam, Epic Games · 2 hosts"
        );
        assert_eq!(
            title_subtitle(&games, &title(vec![0, 5]), &host_name),
            "Steam, Epic Games"
        );
        assert_eq!(title_marker(&games, &title(vec![0])), None);
        assert_eq!(
            title_marker(&games, &title(vec![0, 1, 2])),
            Some(Marker {
                sources: vec!["steam".into()],
                more: 0,
                hosts: 3
            })
        );
        let twice_here = title_marker(&games, &title(vec![0, 0])).unwrap();
        assert_eq!((twice_here.sources.len(), twice_here.more), (1, 0));
        assert_eq!(
            title_marker(&games, &title(vec![0, 5, 1])),
            Some(Marker {
                sources: vec!["steam".into(), "epic".into()],
                more: 1,
                hosts: 0
            })
        );
    }

    #[test]
    fn host_count_shows_only_for_several_hosts() {
        let on = |host: &str, source: &str| game("steam:620", host, json!({"source": source}));
        let games = [
            on("local", "steam"),
            on("local", "epic"),
            on("h1", "steam"),
            on("h2", "epic"),
        ];
        let title = |variants: Vec<usize>| Title {
            key: "k".into(),
            first: variants[0],
            variants,
            family: "k".into(),
        };
        assert_eq!(host_count(&games, &title(vec![0])), None);
        assert_eq!(host_count(&games, &title(vec![0, 1])), None);
        assert_eq!(host_count(&games, &title(vec![0, 2])), Some("2".into()));
        assert_eq!(
            host_count(&games, &title(vec![0, 1, 2, 3])),
            Some("3".into())
        );
    }

    fn fuzzy_match(title: &str, query: &str) -> bool {
        Query::new(query).matches(title)
    }

    fn title_order(a: &str, b: &str) -> Ordering {
        NameKey::new(a).order(&NameKey::new(b))
    }

    #[test]
    fn search_matches_words_omitted_letters_typos_and_accents() {
        assert!(fuzzy_match("Portal 2", "PORTAL"));
        assert!(fuzzy_match("Portal 2", "poratl"), "a swap");
        assert!(fuzzy_match("The Legend of Zelda", "zlda"));
        assert!(!fuzzy_match("Assassins Creed Odyssey Tower", "atr"));
        assert!(fuzzy_match("Assassins Creed Odyssey Tower", "asn"));
        assert!(fuzzy_match("アストロボット", "アストロ"));
        assert!(fuzzy_match("Привет", "Привет"));
        assert!(!fuzzy_match("アストロボット", "別のゲーム"));
        assert!(fuzzy_match("Pokémon", "pokemon"));
        assert!(fuzzy_match("anything", ""), "an empty search matches all");
        assert!(Query::new("?!").is_blank(), "so does one of signs only");
        assert_eq!(normalize("Ŝtūdiø ĞÅMĘ"), "studio game");
    }

    #[test]
    fn titles_sort_by_base_letters_and_numbers() {
        assert_eq!(title_order("Doom 2", "doom 10"), Ordering::Less);
        assert_eq!(title_order("éclair", "Eclair"), Ordering::Equal);
        assert_eq!(title_order("Alpha", "beta"), Ordering::Less);
        assert_eq!(source_name("Epic Games Store"), "Epic Games");
        assert_eq!(source_name("rpcs3"), "rpcs3");
        let named = |source: &str, own: Value| {
            let game = game("x", "local", json!({"source": source, "source_name": own}));
            game.source_name().to_owned()
        };
        assert_eq!(named("rpcs3", json!("The RPCS3")), "The RPCS3");
        assert_eq!(named("rpcs3", json!(" ")), "rpcs3");
        assert_eq!(named("rpcs3", Value::Null), "rpcs3", "an older host");
        assert_eq!(
            named("astroport", json!("Other")),
            "AstroPort",
            "ours first"
        );
    }
}
