//! The backdrop's cross-fade, in the numbers it has today.
use super::*;

/// `swap` starts at the clock's own time. The fade is read against the moment just after it,
/// and one that a busy machine held up for over a millisecond is made again.
fn fading(app: &mut App, next: &Allocation) -> Instant {
    loop {
        let a = &mut app.covers.ambient;
        a.front = Some(allocation(10));
        a.back = None;
        let before = Instant::now();
        swap(app, Some(next.clone()));
        let after = Instant::now();
        if after - before < Duration::from_millis(1) {
            return after;
        }
    }
}

#[test]
fn a_new_backdrop_fades_in_over_the_old_one() {
    let mut app = App::default();
    // A game is chosen, else the backdrop fades out again as soon as it is in.
    app.covers.ambient.wanted = Some(("game".into(), 54));
    let new = allocation(30);
    let start = fading(&mut app, &new);
    for (ms, want) in [(26, 0.3439), (65, 0.6836), (130, 0.9375), (195, 0.9961)] {
        drop(update(
            &mut app,
            Event::Frame(start + Duration::from_millis(ms)),
        ));
        let a = &app.covers.ambient;
        // 0.02 is what one millisecond moves the steepest part of the curve.
        assert!((a.progress - want).abs() < 0.02, "{ms} ms: {}", a.progress);
        assert!(a.back.is_some(), "the old one is still under it");
    }
    drop(update(
        &mut app,
        Event::Frame(start + Duration::from_millis(260)),
    ));
    let a = &app.covers.ambient;
    assert_eq!((a.progress, a.back.is_none()), (1., true));
    assert_eq!(a.front, Some(new));
}
