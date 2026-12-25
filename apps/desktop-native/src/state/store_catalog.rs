//! What the Store shows of the host's listing: the recommended mix of its front, and each
//! category's games or entries. It is worked out once, when the listing, the search or a filter
//! changes, and only read after that.
use super::ext_store::text;
use super::platforms;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// How many games stand before something else in the recommended mix.
const GAMES_BETWEEN: usize = 4;

/// Where the Store is: its front, or one of its categories.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Front,
    Games,
    /// Recomps, and launchers that are none.
    Recomps,
    Emulators,
    Extensions,
    /// Not there yet: its page says so.
    Mods,
}

impl Mode {
    /// The categories, as the front shows them.
    pub const ALL: [Self; 5] = [
        Self::Games,
        Self::Recomps,
        Self::Emulators,
        Self::Extensions,
        Self::Mods,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Front => "front",
            Self::Games => "games",
            Self::Recomps => "recomps",
            Self::Emulators => "emulators",
            Self::Extensions => "extensions",
            Self::Mods => "mods",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    /// Stars, with what was updated lately before the rest.
    #[default]
    Recommended,
    Stars,
    Updated,
    Name,
}

impl Sort {
    pub const ALL: [Self; 4] = [Self::Recommended, Self::Stars, Self::Updated, Self::Name];

    pub fn id(self) -> &'static str {
        match self {
            Self::Recommended => "recommended",
            Self::Stars => "stars",
            Self::Updated => "updated",
            Self::Name => "name",
        }
    }
}

/// What the person chose to see.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    pub mode: Mode,
    pub query: String,
    pub platform: Option<String>,
    /// The id of a source.
    pub source: Option<String>,
    /// Only what is installed.
    pub installed: bool,
    pub sort: Sort,
}

impl Choice {
    /// Something of the filter differs from the start.
    pub fn changed(&self) -> bool {
        *self
            != Self {
                mode: self.mode,
                query: self.query.clone(),
                ..Self::default()
            }
    }

    /// Back to the start, but for what is searched and where.
    pub fn reset(&mut self) {
        *self = Self {
            mode: self.mode,
            query: std::mem::take(&mut self.query),
            ..Self::default()
        };
    }

    pub fn searching(&self) -> bool {
        !self.query.trim().is_empty()
    }
}

/// A game's card. What there is for the game is `Catalog::of`, whatever was searched.
#[derive(Clone, Debug, PartialEq)]
pub struct Game {
    /// Its name in small letters: the same game has one card, however its name is written.
    pub key: String,
    pub name: String,
}

/// One card of the recommended mix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    /// A place in `Catalog::games`.
    Game(usize),
    /// A place in the listing.
    Entry(usize),
}

/// One entry, read once.
#[derive(Clone, Debug)]
struct Entry {
    words: String,
    game: String,
    name: String,
    kind: Kind,
    stars: i64,
    score: i64,
    updated: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Recomp,
    Emulator,
    Extension,
}

#[derive(Clone, Debug, Default)]
pub struct Catalog {
    entries: Vec<Entry>,
    /// Each game's entries by its key, the most recommended first, as places in the listing.
    whole: HashMap<String, Vec<usize>>,
    /// Every game that fits the search and the filter, in the chosen order.
    pub games: Vec<Game>,
    pub recomps: Vec<usize>,
    pub emulators: Vec<usize>,
    pub extensions: Vec<usize>,
    /// The front: every game once, with emulators, extensions and recomps of no game among them.
    pub mix: Vec<Pick>,
    /// The platforms of the category, the fullest first.
    pub platforms: Vec<String>,
    /// Ids and names.
    pub sources: Vec<(String, String)>,
}

/// Days since 1970 of a date such as 2026-12-23.
fn days(date: &str) -> Option<i64> {
    let mut parts = date.get(..10)?.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    // March first, so that a leap day ends its year.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    Some(
        y * 365 + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + (m * 153 + 2) / 5 + d
            - 719_469,
    )
}

fn texts(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

/// Whether `word` is `typed` with a letter wrong, missing, too many or swapped with the next;
/// two in a long word. The start of a longer word counts too, as it is while one types.
fn near(typed: &str, word: &str) -> bool {
    let typed: Vec<char> = typed.chars().collect();
    let word: Vec<char> = word.chars().collect();
    let most = match typed.len() {
        0..4 => return false,
        4..8 => 1,
        _ => 2,
    };
    if word.len() + most < typed.len() {
        return false;
    }
    let mut rows = vec![vec![0; word.len() + 1]; typed.len() + 1];
    rows[0] = (0..=word.len()).collect();
    for i in 1..=typed.len() {
        rows[i][0] = i;
        for j in 1..=word.len() {
            let wrong = usize::from(typed[i - 1] != word[j - 1]);
            let mut best = (rows[i - 1][j - 1] + wrong)
                .min(rows[i - 1][j] + 1)
                .min(rows[i][j - 1] + 1);
            if i > 1 && j > 1 && typed[i - 1] == word[j - 2] && typed[i - 2] == word[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = best;
        }
    }
    let last = &rows[typed.len()];
    last.iter().any(|&off| off <= most)
}

impl Catalog {
    /// A new listing.
    pub fn read(&mut self, items: &[Value], choice: &Choice) {
        let dates = items.iter().filter_map(|i| days(i["updated"].as_str()?));
        let newest = dates.max().unwrap_or(0);
        self.entries = items
            .iter()
            .map(|item| {
                let field = |name: &str| text(&item[name]);
                let words = ["name", "game", "origin", "publisher", "developer"];
                let words = words.into_iter().chain(["source_name", "genre"]).map(field);
                let more = [platforms::words(&field("origin"))];
                let lists = [&item["tags"], &item["features"]];
                let lists = lists.into_iter().flat_map(texts).map(str::to_owned);
                let words: Vec<String> = words.chain(more).chain(lists).collect();
                let stars = item["stars"].as_i64().unwrap_or(-1);
                let age = days(&field("updated")).map_or(i64::MAX, |day| newest - day);
                let fresh = match age {
                    ..=30 => 15,
                    31..=90 => 12,
                    _ => 10,
                };
                Entry {
                    words: words.join("\n").to_lowercase(),
                    game: field("game").trim().to_lowercase(),
                    name: field("name").to_lowercase(),
                    kind: match item["type"].as_str() {
                        Some("emulator") => Kind::Emulator,
                        Some("store" | "extension") => Kind::Extension,
                        _ => Kind::Recomp,
                    },
                    stars,
                    score: (stars + 1).saturating_mul(fresh),
                    updated: field("updated"),
                }
            })
            .collect();
        self.sources.clear();
        for source in items.iter().flat_map(|i| i["sources"].as_array()).flatten() {
            let pair = (text(&source["id"]), text(&source["name"]));
            if !self.sources.contains(&pair) {
                self.sources.push(pair);
            }
        }
        self.arrange(items, choice);
    }

    /// The same listing after another choice.
    pub fn arrange(&mut self, items: &[Value], choice: &Choice) {
        let there = |i: &usize| {
            let item = &items[*i];
            item["installable"] != false || item["installed"] == true
        };
        let mut there: Vec<usize> = (0..items.len()).filter(there).collect();
        self.sort(&mut there, Sort::Recommended);
        let mut whole: HashMap<String, Vec<usize>> = HashMap::new();
        for &i in &there {
            let game = &self.entries[i].game;
            if !game.is_empty() {
                whole.entry(game.clone()).or_default().push(i);
            }
        }
        self.whole = whole;

        let fits = |item: &Value| {
            let of = |source: &String| {
                let sources = item["sources"].as_array();
                sources.is_some_and(|all| all.iter().any(|s| s["id"] == **source))
            };
            choice.source.as_ref().is_none_or(of)
                && (!choice.installed || item["installed"] == true)
        };
        let mut shown: Vec<usize> = there.into_iter().filter(|&i| fits(&items[i])).collect();
        self.platforms = self.platforms_of(items, &shown, choice);
        let platform = choice.platform.as_ref();
        shown.retain(|&i| platform.is_none_or(|p| items[i]["origin"] == **p));
        if choice.searching() {
            shown = self.found(shown, &choice.query.to_lowercase());
        }
        self.sort(&mut shown, choice.sort);

        let mut seen = HashSet::new();
        let first = shown.iter().filter(|&&i| {
            let key = &self.entries[i].game;
            !key.is_empty() && seen.insert(key)
        });
        let game = |&i: &usize| Game {
            key: self.entries[i].game.clone(),
            name: text(&items[i]["game"]).trim().to_owned(),
        };
        let mut games: Vec<Game> = first.map(game).collect();
        if choice.sort == Sort::Name {
            games.sort_by(|a, b| a.key.cmp(&b.key));
        }
        let kind = |kind| {
            let of = shown.iter().copied();
            of.filter(|&i| self.entries[i].kind == kind).collect()
        };
        self.recomps = kind(Kind::Recomp);
        self.emulators = kind(Kind::Emulator);
        self.extensions = kind(Kind::Extension);
        // An emulator is worth a place among the first whatever its stars.
        let mut others: Vec<usize> = shown
            .iter()
            .copied()
            .filter(|&i| self.entries[i].game.is_empty())
            .collect();
        others.sort_by_key(|&i| self.entries[i].kind == Kind::Recomp);
        let mut others = others.into_iter().map(Pick::Entry);
        self.mix = Vec::with_capacity(shown.len());
        for (i, _) in games.iter().enumerate() {
            self.mix.push(Pick::Game(i));
            if (i + 1) % GAMES_BETWEEN == 0 {
                self.mix.extend(others.next());
            }
        }
        self.mix.extend(others);
        self.games = games;
    }

    /// Those with every word, or, where nothing has them, those with words like them.
    fn found(&self, among: Vec<usize>, query: &str) -> Vec<usize> {
        let typed: Vec<&str> = query.split_whitespace().collect();
        let exact = |i: &usize| typed.iter().all(|w| self.entries[*i].words.contains(w));
        let found: Vec<usize> = among.iter().copied().filter(exact).collect();
        if !found.is_empty() {
            return found;
        }
        let like = |i: &usize| {
            let words = &self.entries[*i].words;
            typed.iter().all(|typed| {
                let mut all = words.split(|c: char| !c.is_alphanumeric());
                words.contains(typed) || all.any(|word| near(typed, word))
            })
        };
        among.into_iter().filter(like).collect()
    }

    fn platforms_of(&self, items: &[Value], among: &[usize], choice: &Choice) -> Vec<String> {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for &i in among {
            let entry = &self.entries[i];
            let here = match choice.mode {
                _ if choice.searching() => true,
                Mode::Games => !entry.game.is_empty(),
                Mode::Recomps => entry.kind == Kind::Recomp,
                Mode::Emulators => entry.kind == Kind::Emulator,
                Mode::Extensions => entry.kind == Kind::Extension,
                Mode::Front | Mode::Mods => false,
            };
            if here && let Some(platform) = items[i]["origin"].as_str().filter(|p| !p.is_empty()) {
                *counts.entry(platform).or_default() += 1;
            }
        }
        if let Some(platform) = &choice.platform {
            counts.entry(platform).or_default();
        }
        let mut counts: Vec<_> = counts.into_iter().collect();
        counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        counts
            .into_iter()
            .map(|(name, _)| name.to_owned())
            .collect()
    }

    fn sort(&self, entries: &mut [usize], by: Sort) {
        let of = |i: usize| &self.entries[i];
        entries.sort_by(|&a, &b| {
            let (a, b) = (of(a), of(b));
            match by {
                Sort::Recommended => b.score.cmp(&a.score),
                Sort::Stars => b.stars.cmp(&a.stars),
                Sort::Updated => b.updated.cmp(&a.updated),
                Sort::Name => a.name.cmp(&b.name),
            }
            .then_with(|| a.name.cmp(&b.name))
        });
    }

    /// The entries for a game, the most recommended first.
    pub fn of(&self, key: &str) -> &[usize] {
        self.whole.get(key).map_or(&[], Vec::as_slice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(name: &str, game: &str, more: Value) -> Value {
        let mut item = json!({"repository": format!("h/a/{name}"), "name": name, "type": "recomp",
            "game": game, "origin": "Nintendo 64", "publisher": "Someone", "installed": false,
            "source": "s1", "sources": [{"id": "s1", "name": "One"}]});
        for (key, value) in more.as_object().unwrap() {
            item[key] = value.clone();
        }
        item
    }

    fn some() -> Vec<Value> {
        vec![
            entry(
                "Ash",
                "Star Quest",
                json!({"stars": 10, "updated": "2026-01-01"}),
            ),
            entry(
                "Birch",
                "STAR QUEST",
                json!({"stars": 90, "origin": "GameCube", "updated": "2026-12-20", "genre": "rpg"}),
            ),
            entry(
                "Cedar",
                "Moon Race",
                json!({"stars": 100, "updated": "2026-02-01"}),
            ),
            entry("Dogwood", "Hidden", json!({"installable": false})),
            entry("Elm", "", json!({"installed": true})),
            entry(
                "Fir",
                "",
                json!({"type": "emulator", "origin": "Dreamcast"}),
            ),
            entry(
                "Gum",
                "Sky Port",
                json!({"type": "launcher", "origin": "PC",
                "sources": [{"id": "s2", "name": "Two"}]}),
            ),
            entry("Hazel", "", json!({"type": "store", "origin": null})),
        ]
    }

    fn read(change: impl FnOnce(&mut Choice)) -> Catalog {
        let mut choice = Choice::default();
        change(&mut choice);
        let mut catalog = Catalog::default();
        catalog.read(&some(), &choice);
        catalog
    }
    fn names(catalog: &Catalog) -> Vec<&str> {
        catalog.games.iter().map(|g| &*g.name).collect()
    }
    fn found(query: &str) -> (Vec<String>, usize) {
        let catalog = read(|c| c.query = query.into());
        let games = names(&catalog).into_iter().map(str::to_owned).collect();
        (games, catalog.recomps.len())
    }

    #[test]
    fn a_date_is_a_number_of_days() {
        assert_eq!(days("1970-01-01"), Some(0));
        assert_eq!(days("2024-03-01").unwrap() - days("2024-02-28").unwrap(), 2);
        for broken in ["", "2026", "2026-1x-01", "yesterday!"] {
            assert_eq!(days(broken), None, "{broken}");
        }
    }

    #[test]
    fn a_game_stands_once_and_what_was_updated_lately_comes_first() {
        let catalog = read(|_| ());
        // 90 stars this month are before 100 of last winter.
        assert_eq!(names(&catalog), ["STAR QUEST", "Moon Race", "Sky Port"]);
        assert_eq!(catalog.of("star quest"), [1, 0]);
        let stars = read(|c| c.sort = Sort::Stars);
        assert_eq!(names(&stars), ["Moon Race", "STAR QUEST", "Sky Port"]);
        let by_name = read(|c| c.sort = Sort::Name);
        assert_eq!(names(&by_name), ["Moon Race", "Sky Port", "Star Quest"]);
    }

    #[test]
    fn the_front_mixes_the_others_in_and_shows_no_recomp_of_a_game() {
        let catalog = read(|_| ());
        let others = [Pick::Entry(5), Pick::Entry(7), Pick::Entry(4)];
        let games = [0, 1, 2].map(Pick::Game);
        assert_eq!(catalog.mix, [&games[..], &others[..]].concat());
        let mut items = some();
        let more = (0..6).map(|i| entry(&format!("R{i}"), &format!("Game {i}"), json!({})));
        items.extend(more);
        let mut catalog = Catalog::default();
        catalog.read(&items, &Choice::default());
        assert_eq!(catalog.mix[4], Pick::Entry(5), "after four games");
        assert_eq!(catalog.mix[9], Pick::Entry(7));
    }

    #[test]
    fn a_category_has_its_kind_and_its_platforms() {
        let catalog = read(|c| c.mode = Mode::Recomps);
        assert_eq!(
            catalog.recomps,
            [1, 2, 0, 4, 6],
            "with the launcher, without the hidden"
        );
        assert_eq!(
            (&catalog.emulators[..], &catalog.extensions[..]),
            (&[5][..], &[7][..])
        );
        assert_eq!(catalog.platforms, ["Nintendo 64", "GameCube", "PC"]);
        let chosen = read(|c| {
            c.mode = Mode::Emulators;
            c.platform = Some("PC".into());
        });
        assert_eq!(
            chosen.platforms,
            ["Dreamcast", "PC"],
            "the chosen one stays to undo"
        );
        assert!(chosen.emulators.is_empty());
    }

    #[test]
    fn one_search_finds_games_platforms_genres_and_authors() {
        let game = |name: &str| vec![name.to_owned()];
        assert_eq!(found("quest"), (game("STAR QUEST"), 2));
        assert_eq!(found("gc star"), (game("STAR QUEST"), 1));
        assert_eq!(found("rpg"), (game("STAR QUEST"), 1));
        assert_eq!(found("n64 moon"), (game("Moon Race"), 1));
        assert_eq!(found("someone").1, 5);
        assert_eq!(found("nothing at all"), (vec![], 0));
    }

    #[test]
    fn a_typing_mistake_still_finds_the_game() {
        for typed in [
            "quset",
            "quets",
            "qest",
            "queest",
            "gamecub star",
            "gamecbue",
        ] {
            assert_eq!(found(typed).0, ["STAR QUEST"], "{typed}");
        }
        // Only where nothing has the word as typed, and never for a short one.
        assert_eq!(found("moon").0, ["Moon Race"]);
        assert_eq!(found("mon").0, Vec::<String>::new());
        assert!(near("zlda", "zelda") && !near("mario", "metroid"));
    }

    #[test]
    fn filters_narrow_and_reset_leaves_the_place_and_the_search() {
        let of = |change: fn(&mut Choice)| read(change).recomps;
        assert_eq!(of(|c| c.source = Some("s2".into())), [6]);
        assert_eq!(of(|c| c.installed = true), [4]);
        assert_eq!(of(|c| c.platform = Some("GameCube".into())), [1]);
        let mut choice = Choice {
            mode: Mode::Games,
            query: "a".into(),
            installed: true,
            ..Choice::default()
        };
        assert!(choice.changed());
        choice.reset();
        assert!(!choice.changed());
        assert_eq!((choice.mode, &*choice.query), (Mode::Games, "a"));
    }

    #[test]
    fn two_thousand_entries_are_arranged_faster_than_a_frame() {
        let items: Vec<Value> = (0..2000)
            .map(|i| {
                let more = json!({"stars": i % 700, "updated": "2026-12-01"});
                entry(
                    &format!("Entry {i}"),
                    &format!("Some Game {}", i % 1500),
                    more,
                )
            })
            .collect();
        let mut catalog = Catalog::default();
        let mut choice = Choice::default();
        catalog.read(&items, &choice);
        assert_eq!(catalog.games.len(), 1500);
        // The slowest search: nothing has the word, so every word is compared.
        choice.query = "zzzzzzzz".into();
        let start = std::time::Instant::now();
        catalog.arrange(&items, &choice);
        assert!(start.elapsed().as_millis() < 500, "{:?}", start.elapsed());
        assert!(catalog.mix.is_empty());
    }
}
