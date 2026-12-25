//! What the screens read from the kept list and the jobs, held against a list built anew, while
//! the real messages come in any order: reads, jobs of both hosts, an uninstall that is seen to
//! end, refusals, filters, marks and window sizes.
use super::grid::row_at;
use super::*;
use crate::state::downloads::{Then, downloading_games, job_category};
use crate::state::titles::Game;
use crate::test_support::picks;
use crate::views::{downloads, game};

/// Every answer a screen gives about the library now.
fn answers(app: &App) -> Vec<String> {
    let titles = app.library.titles();
    let list = shelf(app);
    let rows = list.len().div_ceil(columns(app));
    let mut out = vec![format!("{titles:?}"), format!("{list:?}")];
    out.extend((0..rows).map(|row| format!("{:?}", row_at(app, &list, row))));
    let (mut found, mut groups) = Default::default();
    items(app, &mut found, &mut groups);
    out.extend(found.iter().map(|item| item.key.clone()));
    for title in titles.iter() {
        for game in title.variants.iter().map(|&i| &app.library.games[i]) {
            out.push(format!(
                "{} {:?} {} {:?} {:?} {:?}",
                game.key(),
                app.game.status(game),
                app.game.playable(game),
                app.game.caps(game),
                game::download::heroes(app, game, title.variants.len()),
                game::main_action(app, game),
            ));
        }
    }
    out
}

#[test]
fn every_screen_answers_from_a_list_that_is_not_old() {
    const SEED: u64 = 20_261_223;
    println!("seed {SEED}");
    let mut pick = picks(SEED);
    const HOSTS: [&str; 2] = ["local", "h1"];
    const NAMES: [&str; 5] = [
        "Alpha",
        "Beta: The Complete and Definitive Collection of Everything",
        "Gamma 2",
        "Delta - Game of the Year Edition with a Long Name",
        "Echo",
    ];
    let mut app = App::default();
    drop(app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"view": "grid", "sounds": false}, "localAvailable": true,
        "profiles": [{"id": "h1", "name": "Laptop"}],
    })))));
    app.game.stores = vec![json!({"source": "steam", "identity": {"id": "steam"}})];
    let (mut changed, mut uninstalled, mut refused) = (0, 0, 0);
    for step in 0..500 {
        let before = shelf(&app);
        let host = HOSTS[pick(2)];
        let what = pick(10);
        match what {
            0 | 1 => {
                let games: Vec<Value> = (0..2 + pick(5))
                    .map(|i| {
                        json!({"id": format!("steam:{i}"), "source": "steam", "store": "steam",
                            "source_id": i.to_string(), "title": NAMES[pick(5)], "title_key": format!("name:{i}"),
                            "installed": pick(3) != 0, "launch_ready": pick(4) != 0, "favorite": pick(5) == 0,
                            "hidden": pick(8) == 0, "install_capabilities": ["install", "uninstall"]})
                    })
                    .collect();
                let reply = json!({"online": pick(6) != 0, "games": games});
                drop(app.update(Message::Library(Msg::Read(host.into(), Ok(reply)))));
            }
            2..=5 => {
                let jobs: Vec<Value> = (0..pick(5))
                    .map(|i| {
                        let state = ["running", "queued", "paused_by_user", "completed", "completed", "failed"][pick(6)];
                        let kind = ["uninstall", "download", "update"][pick(3)];
                        json!({"id": format!("j{}", i * 3 + pick(3)), "kind": kind, "store": "steam",
                            "game_id": format!("steam:{}", pick(6)), "title": "A game", "updated": step, "order": i,
                            "phase": {"state": state}, "progress": {"done": pick(9), "total": 9},
                            "may": {"resume": pick(3) != 0, "pause": pick(3) != 0}})
                    })
                    .collect();
                let installed = |app: &App| -> HashSet<String> {
                    let games = app.library.games.iter().filter(|g| g.installed());
                    games.map(Game::key).collect()
                };
                let had = installed(&app);
                let list =
                    downloads::Msg::Reply(Then::Listed(host.into()), Ok(json!({"jobs": jobs})));
                drop(app.update(Message::Downloads(list)));
                uninstalled += had.difference(&installed(&app)).count();
                let jobs = app.downloads.jobs();
                refused += jobs
                    .iter()
                    .filter(|job| job.no_resume || job.no_pause)
                    .count();
                // The index gives each job the game that a search alone finds, whatever it refuses.
                let live = |job: &&crate::state::downloads::Job| {
                    job_category(job) != "background" && !job.finished()
                };
                for job in jobs.iter().filter(live) {
                    let alone = downloads::game_of(&app, job).map(Game::key);
                    let one = std::slice::from_ref(job);
                    let store = |game: &Game| Some(game.source.clone());
                    let index = downloading_games(one, &app.library.games, &store);
                    let alone_set: HashSet<String> = alone.iter().cloned().collect();
                    assert_eq!(index, alone_set, "step {step}");
                    assert!(alone.is_none_or(|key| app.library.downloading.contains(&key)));
                }
            }
            6 => {
                let game = format!("steam:{}", pick(6));
                let playing =
                    json!({"playing": [{"hostId": host, "gameId": game, "device": "TV"}]});
                let snapshot = [playing, json!({"playing": []})][pick(2)].clone();
                drop(app.update(Message::Library(Msg::NowPlaying(snapshot))));
            }
            7 => {
                let row = ["status", "hidden", "sort", "playable"][pick(4)];
                let message = [Msg::FilterStep(row, 1), Msg::ResetFilters][pick(2)].clone();
                drop(app.update(Message::Library(message)));
            }
            8 => {
                let titles = app.library.titles();
                if !titles.is_empty() {
                    let key = titles[pick(titles.len())].key.clone();
                    drop(app.update(Message::Library(Msg::Mark(key, Mark::ALL[pick(2)]))));
                }
            }
            _ => {
                let width = [900., 1280., 1700.][pick(3)];
                drop(app.update(Message::WindowSize(iced::Size::new(width, 820.))));
            }
        }
        let kept = answers(&app);
        app.library.forget();
        assert_eq!(
            kept,
            answers(&app),
            "seed {SEED}, step {step}, change {what}"
        );
        changed += usize::from(shelf(&app) != before);
    }
    println!(
        "{changed} changes of the list, {uninstalled} uninstalls seen to end, {refused} refusals"
    );
    assert!(changed >= 50 && uninstalled >= 3 && refused >= 50);
}
