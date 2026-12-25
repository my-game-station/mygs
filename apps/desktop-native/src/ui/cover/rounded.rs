//! The software raster pipeline uses the layer clip instead of the image
//! radius. Bound just the curved part of a portrait with disjoint spans.
//! The centre is one layer and the original image transform is unchanged.
use crate::tokens;
use iced::Rectangle;

pub(crate) fn bands(b: Rectangle, mut paint: impl FnMut(Rectangle)) {
    let radius = tokens::art_corner(b.width, b.height).floor();
    let mut depth = 0.;
    for i in 0..radius as usize {
        let dy = radius - i as f32 - 0.5;
        let cut = (radius - (radius * radius - dy * dy).sqrt()).round();
        if cut <= 0. {
            break;
        }
        for y in [b.y + depth, b.y + b.height - depth - 1.] {
            paint(Rectangle {
                x: b.x + cut,
                y,
                width: b.width - 2. * cut,
                height: 1.,
            });
        }
        depth += 1.;
    }
    paint(Rectangle {
        y: b.y + depth,
        height: b.height - 2. * depth,
        ..b
    });
}

#[test]
fn rows_touch_without_overlap_or_a_change_of_origin() {
    let mut rows = vec![];
    let rect = Rectangle {
        x: 25.25,
        y: 273.,
        width: 226.,
        height: 339.,
    };
    bands(rect, |r| rows.push(r));
    rows.sort_by(|a, b| a.y.total_cmp(&b.y));
    assert!(rows[0].x > rect.x);
    assert!(rows.iter().any(|row| row.width == rect.width));
    assert_eq!(rows[0].y, rect.y);
    assert_eq!(rows.last().unwrap().y + 1., rect.y + rect.height);
    assert!(
        rows.windows(2)
            .all(|pair| pair[0].y + pair[0].height == pair[1].y)
    );
}
