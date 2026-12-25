//! An overlay on its way out: drawn, and deaf to every event.
use super::*;

pub(super) struct Still<'a, M>(pub overlay::Element<'a, M, iced::Theme, iced::Renderer>);

impl<M> overlay::Overlay<M, iced::Theme, iced::Renderer> for Still<'_, M> {
    fn layout(&mut self, renderer: &iced::Renderer, bounds: Size) -> layout::Node {
        self.0.as_overlay_mut().layout(renderer, bounds)
    }
    fn draw(
        &self,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
    ) {
        self.0
            .as_overlay()
            .draw(renderer, theme, style, layout, cursor);
    }
    fn index(&self) -> f32 {
        self.0.as_overlay().index()
    }
}
