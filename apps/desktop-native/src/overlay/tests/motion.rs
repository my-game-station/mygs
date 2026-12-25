//! The highlight of an option list, in the numbers it has today.
use super::*;

#[test]
fn an_options_highlight_fades_in_and_starts_again_on_the_next_option() {
    let mut s = ready(
        json!({"standard":{"display.fps":{"level":"honoured","live":"live","applier":"source"}}}),
        json!({}),
    );
    for key in ["down", "confirm"] {
        drop(s.update(Msg::Nav(key)));
    }
    for turn in 0..2 {
        let start = s.menu_start.unwrap();
        for (ms, want) in [
            (0, 0.),
            (12, 0.3439),
            (30, 0.6836),
            (60, 0.9375),
            (90, 0.9961),
        ] {
            drop(s.update(Msg::Tick(start + Duration::from_millis(ms))));
            let drew = s.transition.value;
            assert!((drew - want).abs() < 0.001, "turn {turn}, {ms} ms: {drew}");
            assert!(s.animating);
        }
        drop(s.update(Msg::Tick(start + Duration::from_millis(120))));
        assert_eq!((s.transition.value, s.animating), (1., false));
        drop(s.update(Msg::Nav("up")));
    }
}
