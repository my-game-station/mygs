//! The local score of a search query against a game's names (`identity.search`): case, punctuation,
//! word order and "the/of/a" ignored, typo-tolerant per word, a full word or a prefix
//! scoring higher, an exact name highest. Pure: no IO.

/// Words that do not count.
const STOP: [&str; 3] = ["the", "of", "a"];
/// A score below this is a weak match and is dropped.
pub(crate) const THRESHOLD: f64 = 0.5;
/// The score of an exact name (above any other).
const EXACT: f64 = 2.0;

/// `text` lower case, punctuation as spaces, letters and digits apart ("portal2" is
/// "portal 2"): its words.
fn words(text: &str) -> Vec<String> {
    let mut out = String::new();
    let mut last: Option<char> = None;
    for c in text.to_lowercase().chars() {
        let c = if c.is_alphanumeric() { c } else { ' ' };
        if let Some(prev) = last
            && prev != ' '
            && c != ' '
            && prev.is_ascii_digit() != c.is_ascii_digit()
        {
            out.push(' ');
        }
        out.push(c);
        last = Some(c);
    }
    out.split_whitespace().map(str::to_owned).collect()
}

fn meaningful(words: &[String]) -> Vec<String> {
    words
        .iter()
        .filter(|w| !STOP.contains(&w.as_str()))
        .cloned()
        .collect()
}

/// The edit distance of `a` and `b` (Levenshtein, by characters).
pub(crate) fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (diagonal + usize::from(ca != *cb))
                .min(above + 1)
                .min(row[j] + 1);
            diagonal = above;
        }
    }
    row[b.len()]
}

/// How well one query word matches one name word: 1 a full word, 0.9 a prefix, 0.7 or
/// 0.5 a word one or two edits away (two only for words of 7 or more letters), else 0.
fn word_score(query: &str, name: &str) -> f64 {
    if query == name {
        return 1.0;
    }
    let length = query.chars().count();
    if length >= 2 && name.starts_with(query) {
        return 0.9;
    }
    if length < 4 {
        // A short word missing one letter ("rng": "ring"), never a changed letter.
        return if length == 3 && name.chars().count() == 4 && distance(query, name) == 1 {
            0.6
        } else {
            0.0
        };
    }
    match distance(query, name) {
        1 => 0.7,
        2 if length >= 7 => 0.5,
        _ => 0.0,
    }
}

/// The score of `query` against one name: 0 for none.
fn name_score(query: &[String], name: &str) -> f64 {
    let all = words(name);
    let name_words = meaningful(&all);
    if query.is_empty() || name_words.is_empty() {
        return 0.0;
    }
    let mut sorted_query = query.to_vec();
    let mut sorted_name = name_words.clone();
    sorted_query.sort();
    sorted_name.sort();
    if sorted_query == sorted_name || query.concat() == name_words.concat() {
        return EXACT;
    }
    // A short word may be the initials of a run of the name's words ("oot": Ocarina of
    // Time), stop words included.
    let initials: String = all.iter().filter_map(|w| w.chars().next()).collect();
    let mut matched = vec![false; name_words.len()];
    let mut total = 0.0;
    for word in query {
        let mut best = 0.0;
        let mut at = None;
        for (index, name_word) in name_words.iter().enumerate() {
            let score = word_score(word, name_word);
            if score > best {
                best = score;
                at = Some(index);
            }
        }
        if best < 0.8 && word.chars().count() >= 3 && initials.contains(word.as_str()) {
            best = 0.8;
        }
        if let Some(at) = at {
            matched[at] = true;
        }
        total += best;
    }
    let covered = total / query.len() as f64;
    if covered < THRESHOLD {
        return 0.0;
    }
    let name_covered = matched.iter().filter(|m| **m).count() as f64 / name_words.len() as f64;
    0.8 * covered + 0.2 * name_covered
}

/// The query's words that count.
pub(crate) fn query_words(query: &str) -> Vec<String> {
    meaningful(&words(query))
}

/// The score of `query` against a game named `names` (its name and alternative names):
/// the best of them; below `THRESHOLD` is no match.
pub(crate) fn score<S: AsRef<str>>(query: &str, names: &[S]) -> f64 {
    let query = query_words(query);
    names
        .iter()
        .map(|name| name_score(&query, name.as_ref()))
        .fold(0.0, f64::max)
}

/// What the sources are asked for besides their own search: the start of each query word
/// (3 or 4 characters), of the 3 longest words of 3 or more characters.
pub(crate) fn prefixes(query: &str) -> Vec<String> {
    let mut list = query_words(query);
    list.retain(|w| w.chars().count() >= 3);
    list.sort_by_key(|w| std::cmp::Reverse(w.chars().count()));
    let mut out: Vec<String> = Vec::new();
    for word in list.into_iter().take(3) {
        let prefix: String = word.chars().take(4).collect();
        if !out.contains(&prefix) {
            out.push(prefix);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const OOT: &str = "The Legend of Zelda: Ocarina of Time";

    #[test]
    fn a_short_word_missing_a_letter_ranks_the_full_game_above_a_one_word_hit() {
        let elden = score("elden rng", &["Elden Ring"]);
        assert!(elden > score("elden rng", &["RNG Royale"]), "{elden}");
        assert_eq!(word_score("rng", "ring"), 0.6);
        assert_eq!(word_score("cat", "bat"), 0.0);
    }

    /// A fixed list of candidates: (name, alternative names).
    fn games() -> Vec<(&'static str, Vec<&'static str>)> {
        vec![
            ("The Legend of Zelda", vec![]),
            (OOT, vec!["OoT", "Zelda no Densetsu: Toki no Ocarina"]),
            ("The Legend of Zelda: Ocarina of Time 3D", vec![]),
            ("The Legend of Zelda: Majora's Mask", vec![]),
            ("Zelda II: The Adventure of Link", vec![]),
            ("Time Crisis", vec![]),
            ("Hollow Knight", vec![]),
            ("Hollow Knight: Silksong", vec![]),
            ("Knight Squad", vec![]),
            ("Portal", vec![]),
            ("Portal 2", vec![]),
            ("Portal Knights", vec![]),
            ("Shoot Many Robots", vec![]),
        ]
    }

    fn ranked(query: &str) -> Vec<&'static str> {
        let mut scored: Vec<(f64, &'static str)> = games()
            .into_iter()
            .map(|(name, alternatives)| {
                let mut names = vec![name];
                names.extend(alternatives);
                (score(query, &names), name)
            })
            .filter(|(score, _)| *score >= THRESHOLD)
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        scored.into_iter().map(|(_, name)| name).collect()
    }

    #[test]
    fn the_must_pass_queries_find_their_game_first() {
        for query in [
            "ocarina of tim",
            "ocarna of time",
            "zelda ocarina",
            "zelda oot",
            "legend zelda ocarina time",
            "Ocarina of Time",
        ] {
            assert_eq!(
                ranked(query).first(),
                Some(&OOT),
                "{query}: {:?}",
                ranked(query)
            );
        }
        assert_eq!(ranked("hollow knigt")[0], "Hollow Knight");
        assert_eq!(ranked("portal2")[0], "Portal 2");
        assert_eq!(ranked("PORTAL")[0], "Portal");
    }

    #[test]
    fn weak_matches_are_dropped() {
        assert!(
            ranked("ocarina")
                .iter()
                .all(|name| name.contains("Ocarina"))
        );
        assert!(ranked("xyzzy").is_empty());
        // A word inside another is not a match ("oot" in "Shoot").
        assert!(!ranked("oot").contains(&"Shoot Many Robots"));
    }

    #[test]
    fn exact_names_ignore_case_punctuation_order_and_stop_words() {
        assert_eq!(score("zelda legend: ocarina time", &[OOT]), EXACT);
        assert_eq!(score("portal2", &["Portal 2"]), EXACT);
        assert!(score("portal", &["Portal 2"]) < EXACT);
    }

    #[test]
    fn distance_and_prefixes() {
        assert_eq!(distance("knigt", "knight"), 1);
        assert_eq!(distance("ocarna", "ocarina"), 1);
        assert_eq!(distance("", "abc"), 3);
        assert_eq!(distance("kitten", "sitting"), 3);
        assert_eq!(
            prefixes("The Legend of Zelda: Ocarina of Time"),
            ["ocar", "lege", "zeld"]
        );
        assert_eq!(prefixes("zelda oot"), ["zeld", "oot"]);
        assert_eq!(prefixes("portal2"), ["port"]);
        assert!(prefixes("a of").is_empty());
    }
}
