use super::*;
#[test]
fn progress_glides_linearly_and_stops_at_the_reading() {
    let now = Instant::now();
    let mut v = Tween::at(0.2);
    let d = tokens::MOTION_GLIDE;
    assert!(v.sample(now, 0.8, d, true));
    assert!(v.sample(now + d / 2, 0.8, d, true));
    assert_eq!(v.value, 0.5);
    assert!(!v.sample(now + d * 2, 0.8, d, true));
    assert_eq!(v.value, 0.8);
}
#[test]
fn library_easing_and_interruption() {
    let now = Instant::now();
    let mut v = Tween::default();
    let d = tokens::MOTION_MICRO;
    assert!(v.advance(now, 1., d));
    assert!(v.advance(now + d / 2, 0., d));
    assert!((v.value - ease(0.5)).abs() < 0.00001);
    assert!(v.value > 0.9 && v.value < 0.96);
    assert!(!v.advance(now + d + d / 2, 0., d));
    assert_eq!(v.value, 0.);
    assert!(!v.advance(now, 1., Duration::ZERO));
    assert_eq!(v.value, 1.);
}

/// A banner over a followed control may come later: the control stays in view, unless the
/// wheel had taken the page away from it.
// tests/tokens.rs reads a file up to this attribute.
#[cfg(test)]
#[test]
fn what_grows_above_a_followed_control_does_not_push_it_out_of_sight() {
    use crate::test_support::{Asked, Stage};
    use iced::advanced::widget::operation::scrollable::{AbsoluteOffset, scroll_to};
    use iced::widget::{Space, column, container, scrollable};
    let page = |above: f32| -> Element<'static, ()> {
        let red = container(Space::new()).width(100.).height(40.);
        let red = red.style(|_| container::background(Color::from_rgb(1., 0., 0.)));
        let rows = column![
            Space::new().height(above),
            container(red).id("key"),
            Space::new().height(600.)
        ];
        follow(
            scrollable(rows).id("page").height(200.),
            Some("key".into()),
            true,
        )
    };
    let nowhere = mouse::Cursor::Unavailable;
    let red = |stage: &mut Stage, above, asked: &mut [Asked]| {
        let shot = stage.frame(page(above), &[0.], None, nowhere, asked);
        (0..200)
            .filter(|y| shot.0.get_pixel(50, *y).0[0] > 200)
            .count()
    };
    let mut stage = Stage::new(Size::new(200., 200.));
    assert_eq!(red(&mut stage, 140., &mut []), 40);
    assert_eq!(red(&mut stage, 260., &mut []), 40, "it went under the edge");
    let far = AbsoluteOffset {
        x: Some(0.),
        y: Some(500.),
    };
    let mut wheel: [Asked; 1] = [Box::new(scroll_to::<()>("page".into(), far))];
    assert_eq!(red(&mut stage, 260., &mut wheel), 0);
    assert_eq!(red(&mut stage, 300., &mut []), 0, "the page jumped back");
}
