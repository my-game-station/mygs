use super::*;

fn reply(games: Value) -> Value {
    json!({"online": true, "games": games})
}

fn names(library: &Library, shelf: &[Title]) -> Vec<String> {
    shelf
        .iter()
        .map(|t| titles::title_name(&library.games, t, t.first))
        .collect()
}

fn library() -> Library {
    let mut library = Library::default();
    library.apply_boot(&json!({
            "settings": {"favorites": ["local:b"], "hidden": [], "recent": [], "playFirst": [], "view": "grid"},
            "profiles": [{"id": "h1", "name": "Living room"}],
            "localAvailable": true,
        }));
    library
}

#[test]
fn boot_reads_the_lists_the_hosts_and_the_layout() {
    let mut library = Library::default();
    library.apply_boot(&json!({
            "settings": {"favorites": ["local:a", 7, "local:a", ""], "hidden": "bad", "view": "shelf",
                "marksPending": [{"key": "h1:x", "mark": "hidden", "on": true}, {"key": "nokey", "mark": "hidden", "on": true}]},
            "profiles": [{"id": "h1", "name": "Living room"}],
            "localAvailable": true,
        }));
    assert_eq!(library.favorites, ["local:a"]);
    assert!(library.hidden.is_empty());
    assert!(library.shelf_view);
    assert_eq!(
        library.pending,
        [Pending {
            key: "h1:x".into(),
            mark: Mark::Hidden,
            on: true
        }]
    );
    assert_eq!(library.hosts(), ["local", "h1"]);
    assert_eq!(library.host_name("h1"), "Living room");
    assert_eq!(library.host_name("local"), "This host");
    assert_eq!(library.host_name("gone"), "Remote host");
}

#[test]
fn paired_hosts_include_uninstalled_games_even_without_a_job() {
    let mut library = library();
    library.apply_host(
        "local",
        &reply(json!([{"id": "a", "title": "Alpha", "installed": false}])),
    );
    library.downloading.insert("h1:c".into());
    library.apply_host(
        "h1",
        &reply(json!([
            {"id": "b", "title": "Beta"},
            {"id": "c", "title": "Gamma", "installed": false},
            {"id": "d", "title": "Delta", "installed": false},
        ])),
    );
    let keys: Vec<String> = library.games.iter().map(Game::key).collect();
    assert_eq!(
        keys,
        ["local:a", "h1:b", "h1:c", "h1:d"],
        "this host first, then paired hosts"
    );
    assert_eq!(library.connected, ["local", "h1"]);
    // The host goes offline and lists nothing: its games stay, marked offline.
    library.apply_host("h1", &json!({"online": false, "games": []}));
    assert_eq!(library.games.len(), 4);
    assert!(!library.games[1].online);
    assert_eq!(library.connected, ["local"]);
    // A host that removed this device: its games leave.
    library.apply_host(
        "h1",
        &json!({"online": false, "revoked": true, "games": []}),
    );
    assert_eq!(library.games.len(), 1);
    assert_eq!(library.revoked, ["h1"]);
}

#[test]
fn the_kept_lists_draw_only_before_any_host_answered_and_nothing_runs() {
    let mut library = library();
    library.apply_kept("local", &json!({"games": [{"id": "a", "running": true}]}));
    assert_eq!(library.games.len(), 1);
    assert!(!library.games[0].running());
    library.apply_host("local", &reply(json!([{"id": "a"}, {"id": "b"}])));
    library.apply_kept("local", &json!({"games": [{"id": "z"}]}));
    assert_eq!(library.games.len(), 2, "kept lists never replace answers");
}

#[test]
fn host_status_marks_the_game_a_device_streams_as_running() {
    let mut library = library();
    library.apply_host(
        "local",
        &reply(json!([{"id": "a", "running": true}, {"id": "b"}])),
    );
    // A device started `a`: the host's own window plays nothing.
    let streamed =
        json!({"local_game_running": false, "stream_game_running": true, "running_game_id": "a"});
    library.apply_host_status(&streamed);
    assert!(library.games[0].running() && !library.games[1].running());
    library.apply_host_status(&json!({"local_game_running": true, "local_game_id": "b"}));
    assert!(!library.games[0].running() && library.games[1].running());
    library.apply_host_status(&json!({"local_game_running": false, "stream_game_running": false}));
    assert!(!library.games.iter().any(|g| g.running()));
}

#[test]
fn shelf_groups_variants_searches_filters_and_puts_running_titles_first() {
    let mut library = library();
    library.apply_host("local", &reply(json!([
            {"id": "steam:1", "title": "Portal 2", "title_key": "name:portal 2"},
            {"id": "epic:1", "title": "Portal 2", "source": "epic", "title_key": "name:portal 2", "installed": false},
            {"id": "steam:2", "title": "Doom", "installed": false},
            {"id": "steam:3", "title": "Celeste", "running": true},
            {"id": "steam:4", "title": "Doom Demo", "variant_kind": "demo"},
        ])));
    let shelf = library.shelf(false);
    // Ready games first, then not installed; a running title before all; no demo tile.
    assert_eq!(names(&library, &shelf), ["Celeste", "Portal 2", "Doom"]);
    assert_eq!(shelf[1].variants.len(), 2);
    library.filters.extras = true;
    assert_eq!(library.shelf(false).len(), 4);
    library.filters.extras = false;

    *library.query = "prtal".into();
    assert_eq!(names(&library, &library.shelf(false)), ["Portal 2"]);
    assert!(library.has_filters());
    library.query.clear();
    // Source by variant: the title stays and shows the passing variant.
    library.set_filter("source", "epic");
    let shelf = library.shelf(false);
    assert_eq!(shelf.len(), 1);
    assert_eq!(library.games[shelf[0].first].source, "epic");
    library.set_filter("source", "all");
    library.set_filter("status", "not-installed");
    assert_eq!(names(&library, &library.shelf(false)), ["Doom", "Portal 2"]);
    library.reset_filters();
    assert!(!library.has_filters());
    assert_eq!(library.shelf(true).len(), 0, "no favourites");
}

#[test]
fn play_record_sorts_and_play_status_filters() {
    let mut library = library();
    *library.recent = vec!["local:c".into()];
    library.apply_host("local", &reply(json!([
            {"id": "a", "title": "Alpha", "play_secs": 60, "play_rating": 5, "last_played": 100, "play_status": "beaten"},
            {"id": "b", "title": "Beta", "play_secs": 600, "play_rating": 2, "last_played": 300},
            {"id": "c", "title": "Gamma"},
            {"id": "d", "title": "Delta", "play_status": "beaten"},
        ])));
    let order = |library: &mut Library, sort: &str| {
        library.set_filter("sort", sort);
        names(library, &library.shelf(false))
    };
    assert_eq!(
        order(&mut library, "title-asc"),
        ["Alpha", "Beta", "Delta", "Gamma"]
    );
    assert_eq!(
        order(&mut library, "title-desc"),
        ["Gamma", "Delta", "Beta", "Alpha"]
    );
    // The host's last played, newest first, then this device's recent list, then titles.
    assert_eq!(
        order(&mut library, "recent"),
        ["Beta", "Alpha", "Gamma", "Delta"]
    );
    assert_eq!(
        order(&mut library, "play-time"),
        ["Beta", "Alpha", "Delta", "Gamma"]
    );
    // No score from this host: the last played, then titles.
    assert_eq!(
        order(&mut library, "for-you"),
        ["Beta", "Alpha", "Delta", "Gamma"]
    );
    assert_eq!(
        order(&mut library, "rating"),
        ["Alpha", "Beta", "Delta", "Gamma"]
    );
    library.set_filter("sort", "title-asc");
    library.set_filter("play", "beaten");
    assert_eq!(names(&library, &library.shelf(false)), ["Alpha", "Delta"]);
    assert!(library.has_filters());
}

/// The same rule and games as the phone's and the TV's test (LibraryLogicTest.kt).
#[test]
fn for_you_is_the_default_and_pins_the_latest_title_then_sorts_by_score_and_name() {
    let mut library = library();
    library.apply_host("local", &reply(json!([
            {"id": "1", "title": "Zed", "title_key": "name:zed", "for_you": 2.5, "last_played": 100},
            {"id": "2", "title": "Alpha", "title_key": "name:alpha", "for_you": 1.0},
            {"id": "3", "title": "Pinned", "title_key": "name:pinned", "for_you": 0.5, "last_played": 300, "installed": false},
            {"id": "4", "title": "High", "title_key": "name:high", "for_you": 9.0, "last_played": 200, "installed": false},
        ])));
    library.apply_host(
        "h1",
        &reply(json!([
            {"id": "2", "title": "Alpha", "title_key": "name:alpha", "for_you": 2.5},
        ])),
    );
    assert_eq!(library.filter_value("sort"), "for-you");
    // Alpha has the higher score of its two copies, so it ties with Zed. The playable ones lead.
    let sorted = names(&library, &library.shelf(false));
    assert_eq!(sorted, ["Alpha", "Zed", "Pinned", "High"]);
    library.set_filter("playable", "false");
    let sorted = names(&library, &library.shelf(false));
    assert_eq!(sorted, ["Pinned", "High", "Alpha", "Zed"]);
}

#[test]
fn hide_and_favourite_follow_the_title_and_are_sent_to_hosts_that_keep_marks() {
    let mut library = library();
    library.apply_host("local", &reply(json!([
            {"id": "a", "title": "Alpha", "title_key": "name:alpha", "favorite": false, "hidden": false},
            {"id": "b", "title": "Beta", "favorite": true, "hidden": false},
        ])));
    library.apply_host(
        "h1",
        &reply(json!([
            {"id": "x", "title": "Alpha", "title_key": "name:alpha"},
        ])),
    );
    let alpha = library
        .shelf(false)
        .into_iter()
        .find(|t| t.variants.len() == 2)
        .unwrap();
    let effects = library.set_mark(&alpha, Mark::Hidden);
    assert_eq!(library.hidden, ["local:a", "h1:x"]);
    // Only the host that keeps marks is told; the change waits until it confirms.
    assert_eq!(
        effects.puts,
        [MarkPut {
            host_id: "local".into(),
            game_id: "a".into(),
            mark: Mark::Hidden,
            on: true
        }]
    );
    assert_eq!(
        library.pending,
        [Pending {
            key: "local:a".into(),
            mark: Mark::Hidden,
            on: true
        }]
    );
    assert_eq!(
        effects.saves,
        [
            json!({"hidden": ["local:a", "h1:x"], "marksPending": [{"key": "local:a", "mark": "hidden", "on": true}]})
        ]
    );
    assert_eq!(
        effects.puts[0].call(),
        (
            "feature",
            json!({"hostId": "local", "method": "PUT", "path": "/mygs/v1/games/a/marks", "body": {"hidden": true}})
        )
    );
    // Hidden titles leave the shelf and come back under Show: Hidden games.
    assert_eq!(names(&library, &library.shelf(false)), ["Beta"]);
    assert_eq!(library.hidden_count(), 1);
    library.set_filter("hidden", "hidden");
    assert!(library.only_hidden_view(false));
    assert_eq!(names(&library, &library.shelf(false)), ["Alpha"]);

    // A read from before the host took the change keeps this device's word.
    library.apply_host("local", &reply(json!([
            {"id": "a", "title": "Alpha", "title_key": "name:alpha", "favorite": false, "hidden": false},
            {"id": "b", "title": "Beta", "favorite": true, "hidden": false},
        ])));
    assert!(library.hidden.contains(&"local:a".to_owned()));
    let saved = library.mark_confirmed(&effects.puts[0]);
    assert!(library.pending.is_empty());
    assert_eq!(saved.saves, [json!({"marksPending": []})]);

    // The host's word decides once nothing waits: Beta is a favourite there.
    assert!(library.favorites.contains(&"local:b".to_owned()));
    library.apply_host("local", &reply(json!([
            {"id": "a", "title": "Alpha", "title_key": "name:alpha", "favorite": true, "hidden": true},
            {"id": "b", "title": "Beta", "favorite": false, "hidden": false},
        ])));
    assert_eq!(library.favorites, ["local:a"]);
    // A favourite title shows in Favorites.
    library.set_filter("hidden", "all");
    assert_eq!(names(&library, &library.shelf(true)), ["Alpha"]);
}

#[test]
fn a_change_waiting_for_a_host_is_sent_again_with_its_next_read() {
    let mut library = library();
    *library.favorites = vec!["local:a".into()];
    library.pending = vec![Pending {
        key: "local:a".into(),
        mark: Mark::Favorite,
        on: true,
    }];
    let effects = library.apply_host(
        "local",
        &reply(json!([
            {"id": "a", "title": "Alpha", "favorite": false, "hidden": false},
        ])),
    );
    assert_eq!(
        effects.puts,
        [MarkPut {
            host_id: "local".into(),
            game_id: "a".into(),
            mark: Mark::Favorite,
            on: true
        }]
    );
    assert!(
        library.favorites.contains(&"local:a".to_owned()),
        "held as this device has it"
    );
}

#[test]
fn empty_states_say_why_and_offer_one_action() {
    let mut library = library();
    assert_eq!(library.empty_state(false).on, EmptyAction::PairDevice);
    assert_eq!(library.empty_state(false).line, "No games yet");
    assert_eq!(library.empty_state(true).on, EmptyAction::BrowseLibrary);
    library.set_filter("hidden", "hidden");
    assert_eq!(library.empty_state(false).line, "No hidden games");
    assert_eq!(
        library.empty_state(true).on,
        EmptyAction::ClearFilters,
        "Favorites narrows too"
    );
    *library.query = "zzz".into();
    assert_eq!(library.empty_state(false).on, EmptyAction::ClearFilters);
    library.clear_filters();
    assert!(library.query.is_empty() && !library.has_filters());
}

#[test]
fn filter_rows_match_the_web_column_and_the_pad_steps_values() {
    let all = vec![("all".to_owned(), "All".to_owned())];
    let (sort, show) = filter_rows(all.clone(), all);
    let labels: Vec<&str> = show.iter().map(|r| r.label).collect();
    assert_eq!(
        labels,
        [
            "Show",
            "Status",
            "Play status",
            "Source",
            "Host",
            "Demos and test versions"
        ]
    );
    assert!(show[5].switch);
    let values = |row: &FilterRow| {
        row.values
            .iter()
            .map(|(_, l)| l.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        values(&sort[0]),
        [
            "For you",
            "Title A–Z",
            "Title Z–A",
            "Recently played",
            "Play time",
            "Rating"
        ]
    );
    assert_eq!(
        values(&show[0]),
        ["Visible games", "Hidden games", "All games"]
    );
    assert_eq!(
        values(&show[2]),
        [
            "All games",
            "Backlog",
            "Playing",
            "Beaten",
            "Completed",
            "Dropped"
        ]
    );

    let mut library = library();
    library.apply_host(
        "local",
        &reply(json!([{"id": "a", "source": "steam"}, {"id": "b", "source": "epic"}])),
    );
    let (_, show) = library.filter_rows();
    assert_eq!(values(&show[3]), ["All sources", "Steam", "Epic Games"]);
    assert_eq!(values(&show[4]), ["All hosts", "This host", "Living room"]);
    library.step_filter("sort", 1);
    assert_eq!(library.filter_value("sort"), "title-asc");
    library.step_filter("sort", -5);
    assert_eq!(library.filter_value("sort"), "for-you", "kept in range");
    library.step_filter("extras", 1);
    assert!(library.filters.extras);
    library.cycle_filter("hidden");
    library.cycle_filter("hidden");
    assert_eq!(library.filter_value("hidden"), "all");
    library.cycle_filter("hidden");
    assert_eq!(
        library.filter_value("hidden"),
        "visible",
        "past the last comes the first"
    );
    library.set_filter("host", "gone");
    assert_eq!(
        library.filter_value("host"),
        "all",
        "a host no longer listed reads as All hosts"
    );
}

#[test]
fn focus_stays_on_its_title_through_a_refresh_and_falls_back_to_the_first() {
    let mut library = library();
    library.apply_host(
        "local",
        &reply(json!([{"id": "a", "title": "Alpha"}, {"id": "b", "title": "Beta"}])),
    );
    library.focused = Some("local:b".into());
    let shelf = library.shelf(false);
    assert_eq!(library.focused_in(&shelf), Some(1));
    library.apply_host("local", &reply(json!([
            {"id": "0", "title": "Aardvark"}, {"id": "a", "title": "Alpha"}, {"id": "b", "title": "Beta"},
        ])));
    let shelf = library.shelf(false);
    assert_eq!(
        library.focused_in(&shelf),
        Some(2),
        "a refresh keeps the focused title"
    );
    *library.query = "alpha".into();
    assert_eq!(library.focused_in(&library.shelf(false)), Some(0));
}

#[test]
fn a_now_playing_snapshot_decides_running_over_status_and_reads() {
    let mut library = library();
    library.apply_host(
        "local",
        &reply(json!([{"id": "a", "title": "Alpha"}, {"id": "b", "title": "Beta"}])),
    );
    // Before any snapshot the host status still decides.
    library.apply_host_status(&json!({"local_game_running": true, "local_game_id": "a"}));
    assert!(library.games[0].running() && !library.games[1].running());

    library.apply_now_playing(&json!({"playing": [
        {"hostId": "local", "gameId": "b", "device": "Pixel 9", "yours": false, "state": "playing"}]}));
    assert!(!library.games[0].running() && library.games[1].running());
    assert_eq!(
        names(&library, &library.shelf(false)),
        ["Beta", "Alpha"],
        "playing goes first"
    );
    // The older sources do not fight it.
    library.apply_host_status(&json!({"local_game_running": true, "local_game_id": "a"}));
    assert!(!library.games[0].running() && library.games[1].running());
    library.apply_host(
        "local",
        &reply(
            json!([{"id": "a", "title": "Alpha", "running": true}, {"id": "b", "title": "Beta"}]),
        ),
    );
    assert!(
        !library.games[0].running() && library.games[1].running(),
        "a read is marked again"
    );

    library.apply_now_playing(&json!({"playing": []}));
    assert!(!library.games.iter().any(|g| g.running()));
}

/// An edition is its own tile, and a family's tiles follow its first one in every sort,
/// ordered by the same sort among themselves; a filter still takes each tile on its own.
#[test]
fn editions_are_their_own_tiles_and_a_family_stays_together_in_every_sort() {
    let mut library = library();
    library.apply_host("local", &reply(json!([
            {"id": "a", "title": "BioShock", "title_key": "name:bioshock", "family": ["name:bioshock", "igdb:20"], "play_secs": 10, "last_played": 100},
            {"id": "b", "title": "Celeste", "title_key": "name:celeste", "family": ["name:celeste"], "play_secs": 50, "last_played": 300},
            {"id": "c", "title": "BioShock Remastered", "title_key": "name:bioshock remastered", "family": ["name:bioshock", "igdb:20"], "play_secs": 90, "last_played": 50},
            {"id": "d", "title": "Rapture Remake", "title_key": "name:rapture remake", "family": ["name:rapture", "igdb:20"], "play_secs": 0, "installed": false},
        ])));
    library.apply_host("h1", &reply(json!([
            {"id": "e", "title": "BioShock", "source": "gog", "title_key": "name:bioshock", "family": ["name:bioshock"]},
        ])));
    let order = |library: &mut Library, sort: &str| {
        library.set_filter("sort", sort);
        names(library, &library.shelf(false))
    };
    library.set_filter("sort", "title-asc");
    let shelf = library.shelf(false);
    assert_eq!(shelf.len(), 4, "the same game on two stores is one tile");
    assert_eq!(shelf[0].variants.len(), 2);
    // Playable first (on): the not-installed Rapture Remake stays in its own group.
    let rows = |library: &mut Library, sort: &str| order(library, sort).join(", ");
    assert_eq!(
        rows(&mut library, "title-asc"),
        "BioShock, BioShock Remastered, Celeste, Rapture Remake"
    );
    assert_eq!(
        rows(&mut library, "title-desc"),
        "Celeste, BioShock Remastered, BioShock, Rapture Remake"
    );
    assert_eq!(
        rows(&mut library, "play-time"),
        "BioShock Remastered, BioShock, Celeste, Rapture Remake"
    );
    assert_eq!(
        rows(&mut library, "recent"),
        "Celeste, BioShock, BioShock Remastered, Rapture Remake"
    );
    // Playable first off: the whole family follows its first title.
    library.step_filter("playable", 1);
    assert!(!library.filters.playable_first);
    assert_eq!(
        rows(&mut library, "title-asc"),
        "BioShock, BioShock Remastered, Rapture Remake, Celeste"
    );
    assert_eq!(
        rows(&mut library, "title-desc"),
        "Rapture Remake, BioShock Remastered, BioShock, Celeste"
    );
    library.reset_filters();
    assert!(library.filters.playable_first, "on by default");
    library.set_filter("sort", "title-asc");
    library.set_filter("status", "not-installed");
    assert_eq!(names(&library, &library.shelf(false)), ["Rapture Remake"]);
}

thread_local! {
    /// The place in `Library::inputs` that a test makes blind.
    pub(super) static UNSEEN: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Two hosts with a game in every state the list looks at, and all three lists read once.
fn stocked() -> Library {
    let mut library = library();
    library.set_filter("sort", "title-asc");
    library.apply_host(
        "local",
        &reply(json!([
            {"id": "a", "title": "Alpha", "title_key": "name:alpha", "source": "steam", "last_played": 10, "play_secs": 5},
            {"id": "b", "title": "Beta", "installed": false, "source": "epic", "favorite": true, "hidden": false},
            {"id": "c", "title": "Gamma", "source": "steam", "last_played": 30, "play_status": "beaten"},
            {"id": "e", "title": "Echo", "source": "gog", "variant_kind": "test"},
        ])),
    );
    library.apply_host(
        "h1",
        &reply(json!([
            {"id": "x", "title": "Alpha", "title_key": "name:alpha", "source": "gog"},
            {"id": "y", "title": "Delta", "installed": false, "play_rating": 4},
        ])),
    );
    let _ = (library.shelf(false), library.shelf(true), library.titles());
    library
}

/// The library's `change` shows in the kept list, and would not without the number of the
/// value it writes (its place in `Library::inputs`).
fn follows(input: usize, prepare: fn(&mut Library), change: fn(&mut Library)) {
    let read = |library: &Library| {
        let favorites = library.shelf(true);
        // Indices alone would hide a game that changed in its place.
        let first = |t: &Title| (t.clone(), library.games[t.first].clone());
        let shelf: Vec<_> = library.shelf(false).iter().map(first).collect();
        (shelf, favorites, library.titles())
    };
    let run = || {
        let mut library = stocked();
        prepare(&mut library);
        let before = read(&library);
        change(&mut library);
        (before, read(&library), library)
    };
    let (before, after, library) = run();
    assert!(before != after, "the change shows");
    let fresh = (library.build_shelf(false), library.build_shelf(true));
    assert_eq!(
        (&*library.shelf(false), &*library.shelf(true)),
        (&fresh.0, &fresh.1)
    );
    assert_eq!(*library.titles(), library.build_titles());

    UNSEEN.set(Some(input));
    let blind = std::panic::catch_unwind(run);
    UNSEEN.set(None);
    assert!(
        blind.is_err(),
        "without its number an old list is kept, and seen"
    );
}

/// One test for each value: its place in `inputs`, what goes before, and the change.
macro_rules! follows {
    ($($name:ident $input:literal, $prepare:expr, $change:expr;)*) => {
        $(#[test] fn $name() { follows($input, $prepare, $change) })*
    };
}

const NOTHING: fn(&mut Library) = |_| {};

follows! {
    the_list_follows_a_game_that_is_added 0, NOTHING, |l| {
        l.apply_kept("h1", &reply(json!([])));
        l.games.push(titles::tests::game("new", "local", json!({"title": "Aaa"})));
    };
    the_list_follows_a_hosts_new_games 0, NOTHING, |l| {
        l.apply_host("local", &reply(json!([{"id": "a", "title": "Alpha"}])));
    };
    the_list_follows_a_host_that_goes_offline 0, |l| l.play_first.set(vec!["h1:x".into()]), |l| {
        // Its copy played first and gives way.
        l.apply_host("h1", &json!({"online": false, "games": []}));
    };
    the_list_follows_a_game_that_is_installed 0, NOTHING, |l| {
        l.games[1].raw["installed"] = json!(true);
    };
    the_list_follows_a_game_whose_uninstall_ended 0, NOTHING, |l| {
        l.games[2].raw["installed"] = json!(false);
    };
    the_list_follows_a_new_name 0, NOTHING, |l| l.games[0].title = "Zulu".into();
    the_list_follows_an_edition_that_becomes_its_own_title 0, NOTHING, |l| {
        l.games[4].raw["title_key"] = json!("name:alpha remake");
    };
    the_list_follows_a_family 0, NOTHING, |l| {
        l.games[0].raw["family"] = json!(["family:g"]);
        l.games[2].raw["family"] = json!(["family:g"]);
    };
    the_list_follows_what_is_playing_in_the_group 0, NOTHING, |l| {
        l.apply_now_playing(&json!({"playing": [{"hostId": "local", "gameId": "c", "device": "TV"}]}));
    };
    the_list_follows_this_hosts_status 0, NOTHING, |l| {
        l.apply_host_status(&json!({"local_game_running": true, "local_game_id": "c"}));
    };
    the_list_follows_the_play_record 0, |l| l.set_filter("sort", "recent"), |l| {
        l.games[0].raw["last_played"] = json!(99);
    };
    the_list_follows_a_rating 0, |l| l.set_filter("sort", "rating"), |l| {
        l.games[2].raw["play_rating"] = json!(5);
    };
    the_list_follows_a_paired_host_that_leaves 1, |l| l.set_filter("host", "h1"), |l| {
        // Its games are still there for a moment: the filter alone falls back to all hosts.
        l.profiles.clear();
    };
    the_list_follows_the_favourites 2, NOTHING, |l| {
        let title = l.shelf(false)[0].clone();
        l.set_mark(&title, Mark::Favorite);
    };
    the_list_follows_the_hidden_games 3, NOTHING, |l| {
        let title = l.shelf(false)[0].clone();
        l.set_mark(&title, Mark::Hidden);
    };
    the_list_follows_this_devices_recent_games 4, |l| l.set_filter("sort", "recent"), |l| {
        l.recent.set(vec!["h1:y".into()]);
    };
    the_list_follows_the_copy_that_plays_first 5, NOTHING, |l| {
        l.play_first.set(vec!["h1:x".into()]);
    };
    the_list_follows_the_sort 6, NOTHING, |l| l.set_filter("sort", "title-desc");
    the_list_follows_the_source_filter 6, NOTHING, |l| l.set_filter("source", "epic");
    the_list_follows_the_host_filter 6, NOTHING, |l| l.set_filter("host", "h1");
    the_list_follows_the_status_filter 6, NOTHING, |l| l.set_filter("status", "not-installed");
    the_list_follows_the_play_status_filter 6, NOTHING, |l| l.set_filter("play", "beaten");
    the_list_follows_the_hidden_filter 6, NOTHING, |l| l.set_filter("hidden", "hidden");
    the_list_follows_the_demo_switch 6, NOTHING, |l| l.set_filter("extras", "true");
    the_list_follows_playable_first 6, NOTHING, |l| l.set_filter("playable", "false");
    the_list_follows_the_search 7, NOTHING, |l| l.query.set("gam".into());
    the_list_follows_a_download 8, |l| l.set_filter("status", "downloading"), |l| {
        l.downloading.set(HashSet::from(["h1:y".to_owned()]));
    };
}

#[test]
fn the_list_is_built_once_until_something_new_is_written() {
    let mut library = stocked();
    let status = json!({"local_game_running": false});
    library.apply_host_status(&status);
    let kept = library.shelf(false);
    let same = |library: &Library| std::rc::Rc::ptr_eq(&kept.0, &library.shelf(false).0);
    // What comes again and again without news.
    library.apply_host_status(&status);
    library.query.set(String::new());
    library.downloading.set(HashSet::new());
    library.focused = Some("local:c".into());
    assert!(same(&library));
    let nothing = json!({"playing": []});
    library.apply_now_playing(&nothing);
    let kept = library.shelf(false);
    let same = |library: &Library| std::rc::Rc::ptr_eq(&kept.0, &library.shelf(false).0);
    library.apply_now_playing(&nothing);
    assert!(same(&library), "the snapshot says what the games say");
    // A copy that changes leaves the original's list alone.
    let mut other = library.clone();
    other.set_filter("sort", "title-desc");
    assert!(same(&library) && other.shelf(false) != kept);
}

/// Thousands of changes in any order: after each, the kept lists are what fresh ones are. Every
/// kind of change must also have altered the list a few times, or it would prove nothing.
#[test]
fn any_order_of_changes_leaves_no_old_list() {
    const SEED: u64 = 20_261_224;
    println!("seed {SEED}");
    let mut pick = crate::test_support::picks(SEED);
    const HOSTS: [&str; 3] = ["local", "h1", "h2"];
    const NAMES: [&str; 6] = [
        "Alpha",
        "Alpha II",
        "Émile 10",
        "Emile 9",
        "beta",
        "Zulu: Gold",
    ];
    const SORTS: [&str; 5] = ["title-asc", "title-desc", "recent", "play-time", "rating"];
    const KINDS: [&str; 21] = [
        "host read",
        "host read again",
        "hosts",
        "boot",
        "now playing",
        "nothing playing",
        "host status",
        "mark",
        "mark confirmed",
        "download",
        "recent",
        "plays first",
        "search",
        "sort",
        "host filter",
        "other filters",
        "switches",
        "filters cleared",
        "last played",
        "uninstalled",
        "focus",
    ];
    /// The list doesn't depend on these.
    const IDLE: [&str; 2] = ["mark confirmed", "focus"];
    let mut library = library();
    let mut changed = [0; KINDS.len()];
    for step in 0..4000 {
        // An empty list would hide what the next changes do.
        if library.shelf(false).is_empty() {
            library.clear_filters();
            library.set_filter("sort", SORTS[pick(5)]);
        }
        let what = pick(KINDS.len());
        let kind = KINDS[what];
        let (host, id) = (HOSTS[pick(3)], format!("g{}", pick(8)));
        let mut key = format!("{host}:{id}");
        let on_a_game = [
            "download",
            "recent",
            "plays first",
            "last played",
            "uninstalled",
        ];
        if on_a_game.contains(&kind) {
            // One of the games there are: for this device's recent list one its host has no date
            // of, for an uninstall one that is installed.
            let fits = |g: &&Game| match kind {
                "recent" => g.raw["last_played"].is_null(),
                "uninstalled" => g.installed(),
                _ => true,
            };
            let mut some: Vec<_> = library.games.iter().filter(fits).collect();
            if some.is_empty() {
                some = library.games.iter().collect();
            }
            if !some.is_empty() {
                key = some[pick(some.len())].key();
            }
        }
        if ["recent", "last played"].contains(&kind) {
            library.set_filter("sort", "recent");
            library.set_filter("playable", "false");
        }
        let before = library.shelf(false);
        match what {
            0 | 1 => {
                let games: Vec<Value> = (0..pick(9))
                    .map(|i| {
                        let mut game = json!({"id": format!("g{i}"), "title": NAMES[pick(6)], "installed": pick(2) == 0,
                            "source": (["steam", "epic"][pick(2)]), "favorite": pick(5) == 0, "hidden": pick(6) == 0,
                            "title_key": format!("name:{}", pick(5)), "family": [format!("f{}", pick(4))],
                            "variant_kind": (["", "", "", "demo", "test"][pick(5)]), "running": pick(9) == 0,
                            "play_secs": pick(50), "play_rating": pick(5),
                            "play_status": (["", "beaten"][pick(2)])});
                        if pick(2) == 0 {
                            game["last_played"] = json!(pick(50));
                        }
                        game
                    })
                    .collect();
                library.apply_host(host, &json!({"online": pick(4) != 0, "revoked": pick(9) == 0, "games": games}));
            }
            2 => library.apply_hosts(&json!({"localAvailable": true, "profiles":
                HOSTS[1..].iter().filter(|_| pick(3) != 0).map(|h| json!({"id": h, "name": h})).collect::<Vec<_>>()})),
            3 => library.apply_boot(&json!({"settings": {"favorites": [key], "hidden": [format!("h1:g{}", pick(8))],
                "recent": [key], "playFirst": [key]}})),
            4 => library.apply_now_playing(&json!({"playing": [{"hostId": host, "gameId": id, "device": "TV"}]})),
            5 => library.apply_now_playing(&json!({"playing": []})),
            6 => {
                // Without a snapshot the status decides.
                library.now_playing = NowPlaying::default();
                library.apply_host_status(&json!({"local_game_running": pick(2) == 0, "local_game_id": id}));
            }
            7 => {
                let titles = library.titles();
                if !titles.is_empty() {
                    let mark = Mark::ALL[pick(2)];
                    library.set_mark(&titles[pick(titles.len())], mark);
                }
            }
            8 => {
                library.mark_confirmed(&MarkPut {
                    host_id: host.into(),
                    game_id: id,
                    mark: Mark::ALL[pick(2)],
                    on: pick(2) == 0,
                });
            }
            9 => {
                if !library.downloading.remove(&key) {
                    library.downloading.insert(key);
                }
            }
            10 => {
                library.recent.insert(0, key);
                library.recent.truncate(4);
            }
            11 => library.play_first.set(vec![key]),
            12 => library.query.set(["", "alp", "emil", "?!", "zulu gold"][pick(5)].into()),
            13 => library.set_filter("sort", SORTS[pick(5)]),
            14 => library.set_filter("host", ["all", "local", "h1", "h2"][pick(4)]),
            15 => library.step_filter(["status", "play", "source", "hidden"][pick(4)], 1),
            16 => library.cycle_filter(["extras", "playable", "sort"][pick(3)]),
            17 => library.clear_filters(),
            18 => {
                if let Some(game) = library.games.iter_mut().find(|g| g.key() == key) {
                    game.raw["last_played"] = json!(pick(90));
                }
            }
            // An uninstall was seen to end, before its host lists the game again.
            19 => {
                let copies = library.games.iter_mut().filter(|g| g.key() == key);
                copies.for_each(|g| g.raw["installed"] = json!(false));
            }
            // Nothing the list depends on.
            _ => library.focused = Some(key),
        }
        let fresh = (
            library.build_shelf(false),
            library.build_shelf(true),
            library.build_titles(),
        );
        let kept = (library.shelf(false), library.shelf(true), library.titles());
        assert!(
            *kept.0 == fresh.0 && *kept.1 == fresh.1 && *kept.2 == fresh.2,
            "seed {SEED}, step {step}: an old list after {kind}"
        );
        changed[what] += usize::from(kept.0 != before);
    }
    for (kind, changed) in KINDS.into_iter().zip(changed) {
        println!("{kind}: altered the list {changed} times");
        if IDLE.contains(&kind) {
            assert_eq!(changed, 0, "{kind}");
        } else {
            assert!(changed >= 3, "{kind}: {changed}");
        }
    }
}

/// A recomp waiting for its setup stands after what plays, before what has to be downloaded.
#[test]
fn a_game_that_needs_setup_comes_after_the_playable_ones() {
    let mut library = library();
    let row = |id: &str, title: &str, state: Value, installed: bool| json!({"id": id, "title": title, "installed": installed, "install_state": state});
    let mut second = row("f2", "Foxtrot", json!("not_built"), false);
    second["title_key"] = json!("name:foxtrot");
    let mut first = row("f1", "Foxtrot", Value::Null, true);
    first["title_key"] = json!("name:foxtrot");
    library.apply_host(
        "local",
        &reply(json!([
            row("a", "Alpha", Value::Null, false),
            row("b", "Bravo", Value::Null, false),
            row("c", "Charlie", json!("needs_input"), false),
            row("d", "Delta", json!("not_built"), false),
            row("e", "Echo", json!("stale"), true),
            first,
            second,
            row("z", "Zulu", Value::Null, true),
        ])),
    );
    // Alpha downloads; Delta's setup runs, which is a job too.
    let jobs = ["local:a", "local:d"].map(str::to_owned);
    library.downloading.set(jobs.into_iter().collect());
    // The owner chose the copy that needs setup of a game that plays.
    library.play_first.set(vec!["local:f2".into()]);
    let shelf = library.shelf(false);
    assert_eq!(
        names(&library, &shelf),
        [
            "Echo", "Foxtrot", "Zulu", "Charlie", "Delta", "Alpha", "Bravo"
        ]
    );
    let waits: Vec<bool> = shelf.iter().map(|t| library.title_needs_setup(t)).collect();
    assert_eq!(waits, [false, false, false, true, true, false, false]);
    let shown = &library.games[shelf[1].first];
    assert_eq!(
        shown.id, "f2",
        "the owner's choice is still the copy it opens"
    );

    let count = |library: &mut Library, status: &str| {
        library.set_filter("status", status);
        names(library, &library.shelf(false))
    };
    assert_eq!(count(&mut library, "downloading"), ["Alpha"]);
    assert_eq!(
        count(&mut library, "not-installed"),
        ["Foxtrot", "Charlie", "Delta", "Bravo"]
    );
}
