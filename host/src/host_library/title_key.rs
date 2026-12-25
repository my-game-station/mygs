//! The keys a library entry carries:
//! `title_key` and `identity_key` make copies of the same game one title; `family`
//! links a game with its remasters, remakes and editions, which stay separate titles listed
//! side by side.
use super::cover_source::{key_words, name_key, without_tail};
use crate::metadata::identity::Record;

/// The keys of one library entry: `title_key`, `identity_key`, `family` and `edition`.
#[derive(Debug, Default, PartialEq)]
pub struct GameKeys {
    /// `name:<name key>`: the whole name, edition words kept, so an edition is its own title.
    pub title: Option<String>,
    /// The matched game, with the edition words when the name has them: two copies matched to
    /// one game are one title only when their editions agree too.
    pub identity: Option<String>,
    /// `name:<key without edition words>` and the matched root: games sharing any are one family.
    pub family: Vec<String>,
    pub edition: Option<String>,
}

/// The keys of a game listed as `name` with the identity `record` (a match that counts).
pub fn game_keys(name: &str, record: Option<&Record>) -> GameKeys {
    let (base, edition) = title_parts(name);
    let exact = name_key(name);
    // A family may also drop a remaster or remake word after a plain word ("BioShock
    // Remastered"), which the title rule keeps: a wrong neighbour costs only its place.
    let trailing = ["remastered", "remaster", "remake", "reboot"]
        .iter()
        .find_map(|word| Some((base.strip_suffix(word)?.strip_suffix(' ')?, *word)));
    // The edition words keep two copies matched to one game apart; GOTY is one edition however
    // it is spelled.
    let edition_words = edition
        .as_deref()
        .map(key_words)
        .or_else(|| trailing.map(|(_, word)| word.to_owned()))
        .map(|words| match words.as_str() {
            "game of the year edition" | "goty edition" => "goty".to_owned(),
            _ => words,
        });
    // `game:` keeps it apart from an older host's `<source>:<root>` key.
    let identity = record
        .and_then(Record::identity_key)
        .map(|key| match &edition_words {
            Some(words) => format!("game:{key}:{words}"),
            None => format!("game:{key}"),
        });
    let base = trailing.map_or(base.as_str(), |(rest, _)| rest);
    let mut family: Vec<String> = Vec::new();
    family.extend((!base.is_empty()).then(|| format!("name:{base}")));
    family.extend(record.and_then(Record::root_key));
    GameKeys {
        title: (!exact.is_empty()).then(|| format!("name:{exact}")),
        identity,
        family,
        edition,
    }
}

/// Edition phrases, longest first, matched case-insensitively at the end of a name only.
const EDITIONS: [&str; 18] = [
    "game of the year edition",
    "20 year celebration",
    "anniversary edition",
    "definitive edition",
    "director's cut",
    "complete edition",
    "enhanced edition",
    "ultimate edition",
    "special edition",
    "deluxe edition",
    "directors cut",
    "gold edition",
    "goty edition",
    "remastered",
    "remaster",
    "enhanced",
    "legacy",
    "goty",
];

/// A word that counts as a number before a one-word edition: digits only, or a roman
/// numeral from 1 to 39 (`x{0,3}` then `ix`, `iv` or `v?i{0,3}`), in any case.
fn numeral(word: &str) -> bool {
    if !word.is_empty() && word.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    let lower = word.to_ascii_lowercase();
    let units = lower.trim_start_matches('x');
    let ones = units.strip_prefix('v').unwrap_or(units);
    !lower.is_empty()
        && lower.len() - units.len() <= 3
        && (matches!(units, "ix" | "iv") || (ones.len() <= 3 && ones.chars().all(|c| c == 'i')))
}

/// Where `phrase` starts at the end of `name`, ignoring ASCII case; an apostrophe in the
/// phrase also matches a curly one (`’`).
fn phrase_start(name: &str, phrase: &str) -> Option<usize> {
    let curly = phrase.replace('\'', "\u{2019}");
    [phrase, curly.as_str()].into_iter().find_map(|wanted| {
        let start = name.len().checked_sub(wanted.len())?;
        (name.is_char_boundary(start) && name[start..].eq_ignore_ascii_case(wanted))
            .then_some(start)
    })
}

/// `(key, edition)` of a game's name: the key is `name_key` of the name without one
/// trailing edition phrase; the edition is that phrase in the name's own casing.
///
/// The demo and test-server tails go first, once. A multi-word phrase is removed after any space;
/// a one-word phrase only after `": "` or `" - "`, or after a number or roman numeral
/// ("Hogwarts Legacy" keeps its name). A phrase is removed only when a letter or digit remains.
pub fn title_parts(name: &str) -> (String, Option<String>) {
    let base = without_tail(name);
    for phrase in EDITIONS {
        let Some(start) = phrase_start(&base, phrase) else {
            continue;
        };
        let before = &base[..start];
        let (rest, separated) = if let Some(rest) = before
            .strip_suffix(" - ")
            .or_else(|| before.strip_suffix(": "))
        {
            (rest, true)
        } else if let Some(rest) = before.strip_suffix(' ') {
            (rest, false)
        } else {
            continue;
        };
        let rest = rest.trim_end();
        if !rest.chars().any(char::is_alphanumeric) {
            continue;
        }
        let one_word = !phrase.contains(' ');
        if one_word && !separated && !rest.split_whitespace().last().is_some_and(numeral) {
            continue;
        }
        // The tails were removed once, before the edition; not again.
        return (key_words(rest), Some(base[start..].to_owned()));
    }
    (key_words(&base), None)
}

#[cfg(test)]
mod tests {
    use super::{game_keys, title_parts};
    use crate::metadata::identity::{ArtIds, Info, Record};

    fn found(game: u64, root: u64) -> Record {
        Record::found("igdb", game, root, Info::default(), ArtIds::default(), 1)
    }

    /// Same game across stores and hosts: one title. An edition word, or a remaster matched
    /// to its own game, keeps its own title in the same family.
    #[test]
    fn editions_are_separate_titles_of_one_family() {
        let steam = game_keys("Tomb Raider\u{2122}", None);
        let gog = game_keys("Tomb Raider", None);
        assert_eq!(steam, gog);
        assert_eq!(gog.title.as_deref(), Some("name:tomb raider"));
        for edition in [
            "Tomb Raider: Definitive Edition",
            "Tomb Raider: Remastered",
            "Tomb Raider - Game of the Year Edition",
            "Tomb Raider 2 Remastered",
            "Tomb Raider: GOTY",
        ] {
            let keys = game_keys(edition, None);
            assert_ne!(keys.title, gog.title, "{edition}");
            if edition.contains(" 2 ") {
                assert_ne!(
                    keys.family, gog.family,
                    "a sequel is no family of the original"
                );
            } else {
                assert_eq!(keys.family, gog.family, "{edition}");
            }
        }
        // IGDB: the remaster is its own game with the original as root.
        let plain = game_keys("BioShock", Some(&found(20, 20)));
        let remaster = game_keys("BioShock Remastered", Some(&found(21, 20)));
        assert_ne!(remaster.title, plain.title);
        assert_ne!(remaster.identity, plain.identity);
        assert_eq!(remaster.family, ["name:bioshock", "igdb:20"]);
        // Without a match the name alone makes them one family.
        assert_eq!(
            game_keys("BioShock Remastered", None).family,
            ["name:bioshock"]
        );
        assert_eq!(game_keys("Remake", None).family, ["name:remake"]);
        assert_eq!(plain.family, ["name:bioshock", "igdb:20"]);
        // The same IGDB game on another store under another name is the same title.
        let other_store = game_keys("Bioshock (2007)", Some(&found(20, 20)));
        assert_eq!(other_store.identity, plain.identity);
        // Matched to one game, but one copy names an edition: separate titles, one family.
        let goty = game_keys("BioShock: Game of the Year Edition", Some(&found(20, 20)));
        assert_ne!(goty.identity, plain.identity);
        assert_eq!(goty.identity.as_deref(), Some("game:igdb:20:goty"));
        let short = game_keys("BioShock: GOTY", Some(&found(20, 20)));
        assert_eq!(
            short.identity, goty.identity,
            "one edition however it is spelled"
        );
        // A trailing remaster word matched to the original game still keeps its own title.
        let loose = game_keys("BioShock Remastered", Some(&found(20, 20)));
        assert_eq!(loose.identity.as_deref(), Some("game:igdb:20:remastered"));
        assert_eq!(plain.identity.as_deref(), Some("game:igdb:20"));
        assert!(goty.family.contains(&"igdb:20".to_owned()));
        // A demo tail does not change the game.
        assert_eq!(
            game_keys("Half-Life 2: Demo", None).title,
            game_keys("Half-Life 2", None).title
        );
    }

    #[test]
    fn title_parts_table() {
        let table: &[(&str, (&str, Option<&str>))] = &[
            (
                "Grand Theft Auto V Enhanced",
                ("grand theft auto v", Some("Enhanced")),
            ),
            (
                "Grand Theft Auto V Legacy",
                ("grand theft auto v", Some("Legacy")),
            ),
            ("Grand Theft Auto V", ("grand theft auto v", None)),
            (
                "The Witcher 3: Wild Hunt - Game of the Year Edition",
                ("the witcher 3 wild hunt", Some("Game of the Year Edition")),
            ),
            (
                "Tomb Raider: Definitive Edition",
                ("tomb raider", Some("Definitive Edition")),
            ),
            ("Half-Life 2: Demo", ("half life 2", None)),
            ("Legacy", ("legacy", None)),
            ("Hogwarts Legacy", ("hogwarts legacy", None)),
            (
                "Final Fantasy VII Remastered",
                ("final fantasy vii", Some("Remastered")),
            ),
            ("Dark Souls: Remastered", ("dark souls", Some("Remastered"))),
            ("Pitfall!", ("pitfall", None)),
            (
                "Rise of the Tomb Raider: 20 Year Celebration",
                ("rise of the tomb raider", Some("20 Year Celebration")),
            ),
            // One-word phrases after a plain word stay (the plan's one-word rule).
            ("BioShock Remastered", ("bioshock remastered", None)),
            // "I" is the numeral 1, so this one is cut (accepted).
            ("Who Am I Remastered", ("who am i", Some("Remastered"))),
            ("Xii Legacy", ("xii", Some("Legacy"))),
            ("Xxxx Legacy", ("xxxx legacy", None)),
            ("Viii Legacy", ("viii", Some("Legacy"))),
            (
                "Civilization VI Enhanced",
                ("civilization vi", Some("Enhanced")),
            ),
            ("Rocky XXXIX Legacy", ("rocky xxxix", Some("Legacy"))),
            ("Vivi Remastered", ("vivi remastered", None)),
            ("Iiv Legacy", ("iiv legacy", None)),
            // A curly apostrophe matches; the edition keeps the name's own text.
            (
                "Death Stranding Director\u{2019}s Cut",
                ("death stranding", Some("Director\u{2019}s Cut")),
            ),
            (
                "Death Stranding Director's Cut",
                ("death stranding", Some("Director's Cut")),
            ),
            // Multi-word phrases go after any space, so after an en dash too.
            (
                "Mafia \u{2013} Definitive Edition",
                ("mafia", Some("Definitive Edition")),
            ),
            (
                "Skyrim Special Edition",
                ("skyrim", Some("Special Edition")),
            ),
            ("Foo Goty Edition", ("foo", Some("Goty Edition"))),
            // The tails are removed once, before the edition, not again after it.
            ("Foo Beta: Legacy", ("foo beta", Some("Legacy"))),
            ("Foo: Legacy Demo", ("foo", Some("Legacy"))),
        ];
        for &(name, (key, edition)) in table {
            assert_eq!(
                title_parts(name),
                (key.to_owned(), edition.map(str::to_owned)),
                "{name}"
            );
        }
    }
}
