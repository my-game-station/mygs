//! Merges the entries of accepted sources into one store listing. Pure.
use std::collections::BTreeMap;

use crate::sources::Entry;

pub struct Listed<'a> {
    pub source: &'a str,
    pub entry: &'a Entry,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// Lowercase `host/owner/repo`: the item's identity and the key of `choices`.
    pub repository: String,
    pub chosen: String,
    pub entry: Entry,
    pub sources: Vec<String>,
}

pub fn merge<'a>(
    listed: impl IntoIterator<Item = Listed<'a>>,
    choices: &BTreeMap<String, String>,
) -> Vec<Item> {
    let mut groups: BTreeMap<String, Vec<Listed<'a>>> = BTreeMap::new();
    for one in listed {
        let key = one.entry.identity();
        groups.entry(key).or_default().push(one);
    }
    let mut items: Vec<Item> = groups
        .into_iter()
        .map(|(repository, group)| {
            let pick = choices
                .get(&repository)
                .and_then(|c| group.iter().find(|g| g.source == c))
                .unwrap_or(&group[0]);
            Item {
                chosen: pick.source.to_string(),
                entry: pick.entry.clone(),
                sources: {
                    let mut seen = Vec::new();
                    for g in &group {
                        if !seen.contains(&g.source.to_string()) {
                            seen.push(g.source.to_string());
                        }
                    }
                    seen
                },
                repository,
            }
        })
        .collect();
    items.sort_by_cached_key(|i| (i.entry.name.to_lowercase(), i.repository.clone()));
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::EntryKind;

    fn entry(id: &str, owner: &str, repo: &str, name: &str, desc: &str) -> Entry {
        Entry {
            id: id.into(),
            kind: EntryKind::Emulator,
            repository: format!("https://github.com/{owner}/{repo}"),
            host: "github.com".into(),
            owner: owner.into(),
            repo: repo.into(),
            name: name.into(),
            publisher: "p".into(),
            updated: "2026-12-01".into(),
            description: Some(desc.into()),
            tags: vec![],
            game: None,
            origin: None,
            icon: None,
            logo: None,
            shown: Default::default(),
        }
    }

    fn l<'a>(source: &'a str, entry: &'a Entry) -> Listed<'a> {
        Listed { source, entry }
    }

    #[test]
    fn one_source_lists_its_entries() {
        let (b, a) = (
            entry("b", "o", "b", "Beta", ""),
            entry("a", "o", "a", "alpha", ""),
        );
        let items = merge([l("s", &b), l("s", &a)], &BTreeMap::new());
        let names: Vec<_> = items.iter().map(|i| i.entry.name.as_str()).collect();
        assert_eq!(names, ["alpha", "Beta"]);
        assert_eq!(items[0].repository, "github.com/o/a");
        assert_eq!(items[0].chosen, "s");
        assert_eq!(items[0].sources, ["s"]);
    }

    #[test]
    fn the_same_repository_in_two_sources_is_one_item_with_both() {
        let (x, y) = (
            entry("e", "Own", "Repo", "X", ""),
            entry("e", "own", "repo", "Y", ""),
        );
        let items = merge([l("one", &x), l("two", &y)], &BTreeMap::new());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].repository, "github.com/own/repo");
        assert_eq!(items[0].sources, ["one", "two"]);
        assert_eq!(items[0].chosen, "one");
    }

    #[test]
    fn the_same_repository_on_two_hosts_is_two_items() {
        let x = entry("e", "o", "r", "X", "");
        let mut y = entry("e", "o", "r", "X", "");
        y.host = "codeberg.org".into();
        let items = merge([l("s", &x), l("s", &y)], &BTreeMap::new());
        let keys: Vec<_> = items.iter().map(|i| i.repository.as_str()).collect();
        assert_eq!(keys, ["codeberg.org/o/r", "github.com/o/r"]);
    }

    #[test]
    fn the_same_id_from_two_repositories_is_two_items() {
        let (x, y) = (
            entry("e", "a", "r", "X", ""),
            entry("e", "fork", "r", "X", ""),
        );
        assert_eq!(merge([l("s", &x), l("s", &y)], &BTreeMap::new()).len(), 2);
    }

    #[test]
    fn the_owners_choice_decides_the_details() {
        let (x, y) = (
            entry("e", "o", "r", "X", "from one"),
            entry("e", "o", "r", "Y", "from two"),
        );
        let choices = BTreeMap::from([("github.com/o/r".to_string(), "two".to_string())]);
        let items = merge([l("one", &x), l("two", &y)], &choices);
        assert_eq!(items[0].chosen, "two");
        assert_eq!(items[0].entry.name, "Y");
        assert_eq!(items[0].entry.description.as_deref(), Some("from two"));
    }

    #[test]
    fn removing_the_chosen_source_falls_back() {
        let (x, y) = (entry("e", "o", "r", "X", ""), entry("e", "o", "r", "Y", ""));
        let choices = BTreeMap::from([("github.com/o/r".to_string(), "gone".to_string())]);
        let items = merge([l("one", &x), l("two", &y)], &choices);
        assert_eq!(items[0].chosen, "one");
        assert_eq!(items[0].entry.name, "X");
    }

    #[test]
    fn ties_break_by_repository() {
        let (x, y) = (
            entry("e", "zed", "r", "N", ""),
            entry("e", "abe", "r", "N", ""),
        );
        let items = merge([l("s", &x), l("s", &y)], &BTreeMap::new());
        assert_eq!(items[0].repository, "github.com/abe/r");
    }

    #[test]
    fn a_source_listing_a_repository_twice_counts_once() {
        let (x, y) = (
            entry("e", "o", "r", "First", ""),
            entry("e2", "o", "r", "Second", ""),
        );
        let items = merge([l("s", &x), l("s", &y)], &BTreeMap::new());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].sources, ["s"]);
        assert_eq!(items[0].entry.name, "First");
    }
}
