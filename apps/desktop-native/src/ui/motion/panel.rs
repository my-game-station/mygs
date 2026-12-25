use super::*;
/// CSS snaps border edges after layout. Keep the fractional content
/// coordinates for baselines and snap only the background quad.
pub(super) fn draw_panel(renderer: &mut iced::Renderer, b: Rectangle) {
    let bounds = Rectangle {
        x: b.x.round(),
        y: b.y.round(),
        width: (b.x + b.width).round() - b.x.round(),
        height: (b.y + b.height).round() - b.y.round(),
    };
    renderer.fill_quad(
        renderer::Quad {
            bounds,
            border: Border {
                width: tokens::LINE,
                radius: tokens::RADIUS_CARD.into(),
                color: tokens::DARK.line,
            },
            snap: true,
            ..Default::default()
        },
        tokens::DARK.surface,
    );
}
