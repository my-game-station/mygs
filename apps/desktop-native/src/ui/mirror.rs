//! Right-to-left: the whole layout mirrored, as `dir="rtl"` does for the web app (Review
//! Focus 3). The content lays out as usual, then every box moves to the mirror position inside
//! its parent, so rows run from the right, padding and alignment flip, and the pointer hits
//! what is drawn. Text keeps its own shaping and bidi (cosmic-text), so Latin titles and
//! numbers read left to right inside their mirrored boxes.
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, mouse, overlay, renderer};
use iced::{Element, Event, Length, Point, Rectangle, Size, Vector};

/// `content` mirrored when `rtl`, untouched otherwise.
pub fn mirror<'a, M: 'a>(content: impl Into<Element<'a, M>>, rtl: bool) -> Element<'a, M> {
    let content = content.into();
    if rtl {
        Element::new(Mirror { content })
    } else {
        content
    }
}

/// `node` with every descendant moved to its mirror position inside its parent. A child wider
/// than its parent that starts with it (a horizontal scrollable's content) keeps its place: its
/// scroll offset counts from its own start, which the scrollable anchors to the right instead.
/// One that starts before its parent reaches out of it on purpose, for a glow, and is mirrored.
pub fn flip(node: &layout::Node) -> layout::Node {
    let width = node.bounds().width;
    let children = node
        .children()
        .iter()
        .map(|child| {
            let b = child.bounds();
            let x = if b.width > width && b.x >= 0. {
                b.x
            } else {
                width - b.x - b.width
            };
            flip(child).move_to(Point::new(x, b.y))
        })
        .collect();
    layout::Node::with_children(node.size(), children).move_to(node.bounds().position())
}

struct Mirror<'a, M> {
    content: Element<'a, M>,
}

impl<M> Widget<M, iced::Theme, iced::Renderer> for Mirror<'_, M> {
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }
    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }
    fn tag(&self) -> tree::Tag {
        self.content.as_widget().tag()
    }
    fn state(&self) -> tree::State {
        self.content.as_widget().state()
    }
    fn children(&self) -> Vec<Tree> {
        self.content.as_widget().children()
    }
    fn diff(&self, tree: &mut Tree) {
        self.content.as_widget().diff(tree);
    }
    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        flip(&self.content.as_widget_mut().layout(tree, renderer, limits))
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content
            .as_widget()
            .draw(tree, renderer, theme, style, layout, cursor, viewport);
    }
    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(tree, layout, renderer, operation);
    }
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        self.content.as_widget_mut().update(
            tree, event, layout, cursor, renderer, clipboard, shell, viewport,
        );
    }
    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        self.content
            .as_widget()
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }
    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, iced::Theme, iced::Renderer>> {
        self.content
            .as_widget_mut()
            .overlay(tree, layout, renderer, viewport, translation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens;
    use iced::widget::{container, row, space};

    fn strip<'a>() -> Element<'a, ()> {
        container(
            row![
                space().width(tokens::SPACE_10).height(tokens::SPACE_4),
                space().width(tokens::SPACE_4).height(tokens::SPACE_4),
            ]
            .spacing(tokens::SPACE_2),
        )
        .padding([0.0, tokens::SPACE_3])
        .width(Length::Fill)
        .into()
    }

    #[test]
    fn a_row_runs_from_the_right_with_its_padding_and_gaps_mirrored() {
        let ltr = crate::input::layout_boxes(mirror(strip(), false));
        let rtl = crate::input::layout_boxes(mirror(strip(), true));
        let width = ltr[0].width;
        assert_eq!(ltr.len(), rtl.len());
        for (l, r) in ltr.iter().zip(&rtl) {
            assert_eq!(r.x, width - l.x - l.width, "{l:?} / {r:?}");
            assert_eq!((r.y, r.width, r.height), (l.y, l.width, l.height));
        }
        // The first item sits at the right edge, inside the padding.
        let first = rtl.iter().find(|b| b.width == tokens::SPACE_10).unwrap();
        assert_eq!(first.x + first.width, width - tokens::SPACE_3);
    }

    #[test]
    fn a_child_wider_than_its_parent_keeps_its_place() {
        let wide = layout::Node::new(Size::new(tokens::SPACE_12, tokens::SPACE_4));
        let parent =
            layout::Node::with_children(Size::new(tokens::SPACE_10, tokens::SPACE_4), vec![wide]);
        assert_eq!(flip(&parent).children()[0].bounds().x, 0.0);
    }

    #[test]
    fn a_child_that_reaches_out_of_its_parent_reaches_out_on_the_other_side() {
        let wide = layout::Node::new(Size::new(436., 10.)).move_to(Point::new(-12., 0.));
        let parent = layout::Node::with_children(Size::new(400., 10.), vec![wide]);
        assert_eq!(flip(&parent).children()[0].bounds().x, -24.);
        assert_eq!(flip(&flip(&parent)).children()[0].bounds().x, -12.);
    }
}
