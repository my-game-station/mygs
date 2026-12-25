//! The Library's filter column (port of `lib/libraryFilters.ts`): its values, its rows and
//! which games each value lets through.

use crate::i18n::tr;
/// The filter column's values (`FilterValues`), with the web app's value strings.
#[derive(Clone, Debug, PartialEq)]
pub struct Filters {
    /// `all`, `ready`, `downloading`, `not-installed`.
    pub status: String,
    /// `all` or a play status (`backlog`, `playing`, `beaten`, `completed`, `dropped`).
    pub play: String,
    pub source: String,
    pub host: String,
    /// `visible`, `hidden`, `all`.
    pub hidden: String,
    /// `for-you`, `title-asc`, `title-desc`, `recent`, `play-time`, `rating`.
    pub sort: String,
    /// Demos and test versions shown as their own tiles.
    pub extras: bool,
    /// Playable, downloading, offline and other titles in that order whatever the sort.
    pub playable_first: bool,
    /// Only favourites: the header's own button.
    pub favorites: bool,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            status: "all".into(),
            play: "all".into(),
            source: "all".into(),
            host: "all".into(),
            hidden: "visible".into(),
            sort: "for-you".into(),
            extras: false,
            playable_first: true,
            favorites: false,
        }
    }
}

pub use super::play_record::statuses;

/// One row of the filter column: a choice of `values` (`value`, label), or a switch.
#[derive(Clone, Debug, PartialEq)]
pub struct FilterRow {
    pub key: &'static str,
    pub label: &'static str,
    pub values: Vec<(String, String)>,
    pub switch: bool,
}

/// Whether a game with this shelf rank is in a Status (`statusMatches`). An installed game
/// on an offline host is only in All. One that needs setup is not installed yet.
pub fn status_matches(status: &str, rank: u8) -> bool {
    use super::titles::shelf_rank::{DOWNLOADING, NEEDS_SETUP, NOT_INSTALLED, PLAYABLE};
    match status {
        "ready" => rank == PLAYABLE,
        "downloading" => rank == DOWNLOADING,
        "not-installed" => matches!(rank, NEEDS_SETUP | NOT_INSTALLED),
        _ => true,
    }
}

/// `playMatches`.
pub fn play_matches(filter: &str, status: Option<&str>) -> bool {
    filter == "all" || Some(filter) == status
}

/// `hiddenMatches`.
pub fn hidden_matches(show: &str, hidden: bool) -> bool {
    show == "all" || hidden == (show == "hidden")
}

/// `filterItems`: Sort and the Playable first switch, then Show, Status, Play status, Source, Host and the Demos and test
/// versions switch. `sources` and `hosts` include their "all" entry.
pub fn filter_rows(
    sources: Vec<(String, String)>,
    hosts: Vec<(String, String)>,
) -> (Vec<FilterRow>, Vec<FilterRow>) {
    let owned = |values: &[(&str, &str)]| {
        values
            .iter()
            .map(|(v, l)| ((*v).to_owned(), (*l).to_owned()))
            .collect::<Vec<_>>()
    };
    let choice = |key, label, values| FilterRow {
        key,
        label,
        values,
        switch: false,
    };
    let mut play = owned(&[("all", tr("All games"))]);
    play.extend(owned(&statuses()));
    (
        vec![
            choice(
                "sort",
                tr("Sort by"),
                owned(&[
                    ("for-you", tr("For you")),
                    ("title-asc", tr("Title A–Z")),
                    ("title-desc", tr("Title Z–A")),
                    ("recent", tr("Recently played")),
                    ("play-time", tr("Play time")),
                    ("rating", tr("Rating")),
                ]),
            ),
            FilterRow {
                key: "playable",
                label: tr("Playable first"),
                values: Vec::new(),
                switch: true,
            },
        ],
        vec![
            choice(
                "hidden",
                tr("Show"),
                owned(&[
                    ("visible", tr("Visible games")),
                    ("hidden", tr("Hidden games")),
                    ("all", tr("All games")),
                ]),
            ),
            choice(
                "status",
                tr("Status"),
                owned(&[
                    ("all", tr("All games")),
                    ("ready", tr("Ready to play")),
                    ("downloading", tr("Downloading")),
                    ("not-installed", tr("Not installed")),
                ]),
            ),
            choice("play", tr("Play status"), play),
            choice("source", tr("Source"), sources),
            choice("host", tr("Host"), hosts),
            FilterRow {
                key: "extras",
                label: tr("Demos and test versions"),
                values: Vec::new(),
                switch: true,
            },
        ],
    )
}
