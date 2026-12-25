//! Version order: the app's own releases and an extension's test releases.
use std::cmp::Ordering;

/// Numbers with an optional `-pre.release` part; a pre-release sorts below its release.
#[derive(Debug, PartialEq, Eq)]
pub struct Version {
    core: Vec<u64>,
    pre: Vec<String>,
}

impl Version {
    /// `X.Y.Z` or `X.Y.Z-pre.release`, with or without a leading `v`.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.strip_prefix('v').unwrap_or(text);
        let (core, pre) = text.split_once('-').unwrap_or((text, ""));
        let core: Option<Vec<u64>> = core.split('.').map(|p| p.parse().ok()).collect();
        let pre = pre.split('.').filter(|p| !p.is_empty());
        Some(Self {
            core: core.filter(|core| core.len() == 3)?,
            pre: pre.map(str::to_owned).collect(),
        })
    }

    /// The version a numbered tag is: an optional `v`, at least two numbers with dots, and
    /// what follows them. `None` for any other tag, also one with a version inside it.
    fn of_tag(tag: &str) -> Option<Self> {
        let tag = tag.to_ascii_lowercase();
        let text = tag.strip_prefix('v').unwrap_or(&tag);
        let end = text
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(text.len());
        let (numbers, rest) = text.split_at(end);
        let numbers: Vec<&str> = numbers.trim_end_matches('.').split('.').collect();
        if numbers.len() < 2 || numbers.contains(&"") {
            return None;
        }
        // Too large a number is still a number.
        let mut core: Vec<u64> = numbers
            .iter()
            .map(|n| n.parse().unwrap_or(u64::MAX))
            .collect();
        while core.last() == Some(&0) {
            core.pop();
        }
        let mut pre: Vec<String> = Vec::new();
        for id in rest.split(['-', '_', '.']).filter(|id| !id.is_empty()) {
            let (word, number) = identifier(id);
            // A commit says nothing about the order: from there on the date decides.
            // A date after a word is its number (`beta.20261221`).
            let dated = is_date(id)
                && pre
                    .last()
                    .is_some_and(|before| !identifier(before).0.is_empty());
            if is_commit(id) && !dated
                || !word.bytes().all(|c| c.is_ascii_lowercase())
                || (word.is_empty() && number.is_none())
            {
                pre.push(String::new());
                break;
            }
            pre.push(id.to_owned());
        }
        Some(Self { core, pre })
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core
            .cmp(&other.core)
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self
                    .pre
                    .iter()
                    .map(|id| identifier(id))
                    .cmp(other.pre.iter().map(|id| identifier(id))),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// `YYYYMMDD` of this century.
fn is_date(id: &str) -> bool {
    id.len() == 8
        && id.bytes().all(|c| c.is_ascii_digit())
        && id.starts_with("20")
        && ("01"..="12").contains(&&id[4..6])
        && ("01"..="31").contains(&&id[6..])
}

/// Whether an identifier can be a commit: 7 to 40 hex characters with a digit, also behind the
/// `g` of `git describe`.
fn is_commit(id: &str) -> bool {
    let id = id.strip_prefix('g').unwrap_or(id);
    (7..=40).contains(&id.len())
        && id.bytes().all(|c| c.is_ascii_hexdigit())
        && id.bytes().any(|c| c.is_ascii_digit())
}

/// A pre-release identifier as its word and the number after it, so `beta10` is above `beta9`
/// and a plain number is below every word.
fn identifier(id: &str) -> (&str, Option<u64>) {
    let word = id.trim_end_matches(|c: char| c.is_ascii_digit());
    (word, id[word.len()..].parse().ok())
}

/// A test release: its tag and its publish date.
pub type Dated<'a> = (&'a str, &'a str);

/// The one order of test releases, the same whatever the order of the list: numbered ones above
/// all others, then by version, publish date and tag.
fn rank<'a>((tag, date): Dated<'a>) -> (Option<Version>, &'a str, &'a str) {
    (Version::of_tag(tag), date, tag)
}

/// Whether a tag is itself a version.
pub fn numbered(tag: &str) -> bool {
    Version::of_tag(tag).is_some()
}

/// Whether both tags are versions and `a` is the higher one.
pub fn higher(a: &str, b: &str) -> bool {
    matches!((Version::of_tag(a), Version::of_tag(b)), (Some(a), Some(b)) if a > b)
}

/// Whether test release `a` follows the installed `b`. A numbered release is never followed by
/// one that is not; the other way round the publish date decides.
pub fn newer_test(a: Dated, b: Dated) -> bool {
    match (numbered(a.0), numbered(b.0)) {
        (true, false) => a.1 > b.1,
        (false, true) => false,
        _ => rank(a) > rank(b),
    }
}

/// The newest of `releases`: the highest numbered one, else the latest of the others.
pub fn newest_test<T>(
    releases: impl IntoIterator<Item = T>,
    of: impl for<'a> Fn(&'a T) -> Dated<'a>,
) -> Option<T> {
    releases.into_iter().reduce(|best, r| {
        if rank(of(&r)) > rank(of(&best)) {
            r
        } else {
            best
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_with_pre_releases_below_their_release() {
        let v = |s| Version::parse(s).unwrap();
        assert!(v("0.31.0") > v("0.30.9"));
        assert!(v("1.0.0") > v("0.99.99"));
        assert!(v("0.31.0") > v("0.31.0-testing.9"));
        assert!(v("0.31.0-testing.10") > v("0.31.0-testing.9"));
        assert!(v("0.31.0-testing.1") > v("0.30.0"));
        assert!(v("0.31.0-testing.1") > v("0.31.0-5"));
        assert!(v("0.31.0-beta10") > v("0.31.0-beta9"));
        assert_eq!(v("v0.30.0"), v("0.30.0"));
        assert!(Version::parse("0.30").is_none());
        assert!(Version::parse("0.30.0.1").is_none());
        assert!(Version::parse("a.b.c").is_none());
    }

    #[test]
    fn a_numbered_tag_is_itself_a_version() {
        for tag in [
            "v0.9",
            "1.2.3-beta.4",
            "2026.12.21",
            "V1.0",
            "1.2rc1",
            "1.0.0-3f2a9bc",
        ] {
            assert!(numbered(tag), "{tag}");
        }
        for tag in [
            "nightly",
            "nightly-1817-90d2936b",
            "game-1.2",
            "v12",
            "12",
            "llvm-macos-22.1.8-1",
            "source-libusb-1.0.30",
            "v.1",
            "v1..2",
        ] {
            assert!(!numbered(tag), "{tag}");
        }
    }

    #[test]
    fn numbered_test_releases_go_by_version() {
        for (old, new) in [
            ("1.0.0-beta.2", "v1.0.0-beta.10"),
            ("v1.0.0-beta2", "1.0.0-Beta10"),
            ("1.0.0-beta.9", "1.0.0-rc.1"),
            ("1.0.0-rc.1", "1.0.0"),
            ("0.9.0", "0.10.0-alpha"),
            ("v0.9", "v0.10"),
            ("1.0-beta", "1.0.0"),
            ("2026.9.30", "2026.12.21"),
            // A date after a word is a number.
            ("1.0.0-beta.20261220", "1.0.0-beta.20261221"),
        ] {
            assert!(newer_test((new, "1"), (old, "2")), "{new} over {old}");
            assert!(!newer_test((old, "2"), (new, "1")), "{old} over {new}");
            assert!(higher(new, old) && !higher(old, new));
        }
        // The same version, and commits: the date decides.
        for (a, b) in [
            ("v1.0", "1.0.0"),
            ("1.0.0-3f2a9bc", "1.0.0-9ab1c2d"),
            ("1.0.0-5-gabcdef1", "1.0.0-5-gabcdef2"),
            ("1.0.0-20261220", "1.0.0-20261221"),
            // No dates, so commits.
            ("0.5.0-dev-48213907", "0.5.0-dev-3f2a9bc1"),
            ("0.5.0-dev-20261321", "0.5.0-dev-20261232"),
            ("0.5.0-3f2a9bc", "0.5.0-abc1234"),
            ("0.5.0-3f2a9bc", "0.5.0-1234567"),
        ] {
            assert!(newer_test((a, "2"), (b, "1")) && newer_test((b, "2"), (a, "1")));
            assert!(!higher(a, b) && !higher(b, a));
        }
    }

    #[test]
    fn a_numbered_release_is_never_followed_by_another_kind() {
        assert!(!newer_test(("nightly", "9"), ("0.1.0", "1")));
        assert!(newer_test(("0.1.0", "2"), ("nightly", "1")));
        assert!(!newer_test(("0.1.0", "1"), ("nightly", "1")));
        assert!(newer_test(("nightly-1", "2"), ("nightly-9", "1")));
    }

    #[test]
    fn the_newest_test_release_is_the_highest_numbered_one_else_the_latest() {
        let newest = |list: &[Dated]| newest_test(list.iter(), |r| **r).map(|r| r.0.to_owned());
        assert_eq!(newest(&[]), None);
        let mixed = [
            ("0.9", "1"),
            ("nightly", "9"),
            ("0.10-beta", "2"),
            ("0.9.1", "5"),
        ];
        assert_eq!(newest(&mixed).unwrap(), "0.10-beta");
        assert_eq!(newest(&[("game-1.2", "1"), ("v12", "2")]).unwrap(), "v12");
        assert_eq!(newest(&[("a", "2"), ("b", "2")]).unwrap(), "b");
        assert_eq!(newest(&[("b", "2"), ("a", "2")]).unwrap(), "b");
    }
}
