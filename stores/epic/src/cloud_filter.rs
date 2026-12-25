//! Which files Epic's cloud saves cover: the comparison of Legendary 0.21.1, whose filters come
//! from the game's metadata and are read as they are written there.

/// The patterns of one filter list. Legendary splits at commas and changes nothing else, so a
/// space belongs to its pattern and an empty part is a pattern that ends every name.
pub(crate) fn patterns(list: &str) -> Vec<String> {
    list.split(',').map(str::to_owned).collect()
}

/// Whether one of `patterns` covers `name`, a path inside the save folder with `/`. Case counts.
pub(crate) fn covers(patterns: &[String], name: &str) -> bool {
    patterns.iter().any(|pattern| {
        // A folder and all it holds, the end of a name, or a wildcard over the whole name.
        (pattern.ends_with('/') && name.starts_with(pattern.as_str()))
            || name.ends_with(pattern.as_str())
            || wildcard(pattern, name)
    })
}

enum Part {
    Any,
    One,
    Set {
        not: bool,
        ranges: Vec<(char, char)>,
    },
    Char(char),
}

/// Python's `fnmatchcase`: `*` runs over `/` too, `?` is one character, and `[...]` a set with
/// ranges and a leading `!`. A bracket that never closes is itself.
fn wildcard(pattern: &str, name: &str) -> bool {
    let (parts, name) = (parts(pattern), name.chars().collect::<Vec<_>>());
    let (mut at, mut next) = (0, 0);
    // The last `*` and the place it runs to so far.
    let mut star: Option<(usize, usize)> = None;
    while at < name.len() {
        let fits = match parts.get(next) {
            Some(Part::Any) => {
                star = Some((next, at));
                next += 1;
                continue;
            }
            Some(Part::One) => true,
            Some(Part::Char(c)) => *c == name[at],
            Some(Part::Set { not, ranges }) => {
                ranges.iter().any(|(a, b)| (*a..=*b).contains(&name[at])) != *not
            }
            None => false,
        };
        if fits {
            (at, next) = (at + 1, next + 1);
        } else if let Some((from, to)) = star {
            star = Some((from, to + 1));
            (at, next) = (to + 1, from + 1);
        } else {
            return false;
        }
    }
    parts[next..].iter().all(|part| matches!(part, Part::Any))
}

fn parts(pattern: &str) -> Vec<Part> {
    let chars: Vec<char> = pattern.chars().collect();
    let (mut parts, mut at) = (vec![], 0);
    while at < chars.len() {
        let c = chars[at];
        at += 1;
        parts.push(match c {
            '*' => Part::Any,
            '?' => Part::One,
            '[' => {
                let not = chars.get(at) == Some(&'!');
                let from = at + usize::from(not);
                // A `]` right at the start belongs to the set.
                let close = (from + 1..chars.len()).find(|i| chars[*i] == ']');
                match close {
                    Some(close) => {
                        at = close + 1;
                        let ranges = ranges(&chars[from..close]);
                        Part::Set { not, ranges }
                    }
                    None => Part::Char(c),
                }
            }
            c => Part::Char(c),
        });
    }
    parts
}

fn ranges(set: &[char]) -> Vec<(char, char)> {
    let (mut ranges, mut at) = (vec![], 0);
    while at < set.len() {
        if set.get(at + 1) == Some(&'-') && at + 2 < set.len() {
            ranges.push((set[at], set[at + 2]));
            at += 3;
        } else {
            ranges.push((set[at], set[at]));
            at += 1;
        }
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each row checked against Legendary's own function at the pinned commit.
    #[test]
    fn patterns_cover_names_as_legendary_does() {
        for (list, name, covered) in ROWS {
            assert_eq!(covers(&patterns(list), name), *covered, "{list:?} {name:?}");
        }
    }

    const ROWS: &[(&str, &str, bool)] = &[
        ("*.sav", "slot.sav", true),
        ("*.sav", "deep/slot.sav", true),
        ("*.sav", "slot.SAV", false),
        ("*.sav", "slot.sav.bak", false),
        ("profile/", "profile/a/b.cfg", true),
        ("profile/", "other/profile/a.cfg", false),
        ("profile/", "profile", false),
        ("Profile/", "profile/a.cfg", false),
        ("profile", "profile/a.cfg", false),
        ("profile", "my-profile", true),
        ("slot.sav", "deep/slot.sav", true),
        ("slot.sav", "myslot.sav", true),
        (".sav", "slot.sav", true),
        ("a/slot.sav", "b/a/slot.sav", true),
        ("profile/*", "profile/a/b.cfg", true),
        ("*.sav, profile/*", "profile/a.cfg", false),
        ("*.sav,profile/*", "profile/a.cfg", true),
        ("*.sav,", "notes.txt", true),
        ("", "notes.txt", true),
        ("slot?.sav", "slot1.sav", true),
        ("slot?.sav", "slot12.sav", false),
        ("slot?.sav", "sloté.sav", true),
        ("?slot", "/slot", true),
        ("slot[0-9].sav", "slot7.sav", true),
        ("slot[0-9].sav", "slotx.sav", false),
        ("slot[!0-9].sav", "slotx.sav", true),
        ("slot[!0-9].sav", "slot7.sav", false),
        ("[]x]a", "]a", true),
        ("[]", "x", false),
        ("slot[1", "slot[1", true),
        ("slot[1", "slot1", false),
        ("[a-]b", "-b", true),
        ("[z-a]b", "mb", false),
        ("[!z-a]b", "mb", true),
        ("[^a]b", "^b", true),
        ("[^a]b", "cb", false),
        ("[a-c-e]x", "-x", true),
        ("[a-c-e]x", "dx", false),
        ("[--a]x", "Ax", true),
        ("*backup*", "saves/backup/slot.sav", true),
        ("a*b*c", "a1b2b3c", true),
        ("a*b*c", "a1b2b3", false),
        ("save\\*", "save/one", false),
        ("*/*.sav", "slot.sav", false),
        ("**", "any/thing", true),
    ];
}
