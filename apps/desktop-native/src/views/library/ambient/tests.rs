use super::*;
mod fade;

fn allocation(color: u8) -> Allocation {
    allocated(&image::Handle::from_rgba(2, 2, vec![color; 16]))
}

fn key(game: &str) -> Key {
    Key {
        game: game.into(),
        aspect: 54,
    }
}

#[test]
fn stale_or_unready_art_keeps_the_current_backdrop() {
    let mut app = App::default();
    let old = allocation(10);
    let new = allocation(30);
    let a = &mut app.covers.ambient;
    a.wanted = Some(("target".into(), 54));
    a.target = Some(key("target"));
    a.generation = 2;
    a.front = Some(old.clone());
    a.pending = Some((key("neighbour"), false));
    drop(update(&mut app, Event::Rest(1)));
    drop(update(
        &mut app,
        Event::Ready(key("neighbour"), Reply::Ready(allocation(20))),
    ));
    assert_eq!(app.covers.ambient.front, Some(old.clone()));
    assert!(!app.covers.ambient.rested);

    app.covers.ambient.pending = Some((key("target"), false));
    drop(update(
        &mut app,
        Event::Ready(key("target"), Reply::Ready(new.clone())),
    ));
    assert_eq!(app.covers.ambient.front, Some(old.clone()));

    drop(update(&mut app, Event::Rest(2)));
    let a = &app.covers.ambient;
    assert_eq!(a.front, Some(new));
    assert_eq!(a.back, Some(old));
    assert!(a.fade.is_some());
    drop(update(
        &mut app,
        Event::Frame(Instant::now() + tokens::MOTION_DRILL),
    ));
    assert!(app.covers.ambient.back.is_none());
}

#[test]
fn a_failed_read_takes_the_previous_games_backdrop_away_and_keeps_its_own() {
    // An offline host fails at once, before the rest; a slow one after it.
    for (rested_first, shown, stays) in [
        (true, "before", false),
        (false, "before", false),
        (true, "target", true),
    ] {
        let mut app = App::default();
        let old = allocation(10);
        let a = &mut app.covers.ambient;
        a.wanted = Some(("target".into(), 54));
        a.target = Some(key("target"));
        a.generation = 2;
        a.front = Some(old.clone());
        a.shown = Some(shown.into());
        a.pending = Some((key("target"), false));
        let mut events = [Event::Rest(2), Event::Prepared(key("target"), Reply::Retry)];
        if !rested_first {
            events.reverse();
        }
        for event in events {
            drop(update(&mut app, event));
        }
        let a = &app.covers.ambient;
        assert_eq!(a.front, stays.then_some(old), "{rested_first} {shown}");
        assert!(a.cache.is_empty(), "the next visit asks again");
    }
}

#[test]
fn invalidated_upload_never_enters_the_cache() {
    let mut app = App::default();
    app.covers.ambient.pending = Some((key("target"), true));
    drop(update(
        &mut app,
        Event::Ready(key("target"), Reply::Ready(allocation(255))),
    ));
    assert!(app.covers.ambient.cache.is_empty());
    assert!(app.covers.ambient.pending.is_none());
}

#[test]
fn reduced_motion_swaps_a_ready_backdrop_without_a_fade() {
    let mut app = App::default();
    app.settings = json!({"reducedMotion": true});
    let next = allocation(255);
    let a = &mut app.covers.ambient;
    a.wanted = Some(("target".into(), 54));
    a.target = Some(key("target"));
    a.rested = true;
    a.pending = Some((key("target"), false));
    a.front = Some(allocation(1));
    drop(update(
        &mut app,
        Event::Ready(key("target"), Reply::Ready(next.clone())),
    ));
    assert_eq!(app.covers.ambient.front, Some(next));
    assert!(app.covers.ambient.back.is_none());
    assert!(app.covers.ambient.fade.is_none());
}

#[test]
fn a_logo_fills_the_box_height_from_the_left_and_never_overflows_its_width() {
    assert_eq!(logo_size((200, 50), 420., 72.), (288., 72.));
    assert_eq!(logo_size((1000, 100), 420., 72.), (420., 42.));
    assert_eq!(logo_size((0, 0), 420., 72.), (420., 72.));
}
