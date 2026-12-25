//! Where the parts of a row stand. The start is 21 px from the edge, whatever ends a row ends
//! 21 px from the other one. The end keeps its size, the words get what is left.
use super::{NARROW, PAD, height};
use crate::tokens;
use iced::advanced::widget::{Operation, Tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, mouse, renderer};
use iced::{Element, Event, Length, Point, Rectangle, Size};

pub(super) const LEAD: usize = 0;
pub(super) const LABEL: usize = 1;
pub(super) const TAG: usize = 2;
pub(super) const RESET: usize = 3;
pub(super) const NOTE: usize = 4;
pub(super) const END: usize = 5;

pub(super) struct Parts<'a, M> {
    pub parts: [Element<'a, M>; 6],
    /// May go under the words in a narrow row.
    pub folds: bool,
    /// What the end has empty beside its ink, such as the ground of an arrow.
    pub blank: f32,
    pub noted: bool,
    /// At least this high.
    pub tall: f32,
}

impl<M> Widget<M, iced::Theme, iced::Renderer> for Parts<'_, M> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }
    fn children(&self) -> Vec<Tree> {
        self.parts.iter().map(Tree::new).collect()
    }
    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&self.parts);
    }
    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let outer = limits.max().width;
        let mut lay = |part: usize, room: f32| {
            let room = Size::new(room.max(0.), limits.max().height);
            self.parts[part].as_widget_mut().layout(
                &mut tree.children[part],
                renderer,
                &layout::Limits::new(Size::ZERO, room),
            )
        };
        let and_gap = |node: &layout::Node, gap: f32| match node.size().width {
            0. => 0.,
            width => width + gap,
        };
        let lead = lay(LEAD, outer);
        let start = PAD + and_gap(&lead, tokens::SPACE_4);
        let edge = outer - PAD;
        let room = edge - start;
        let narrow = self.folds && outer < NARROW;
        let folds = super::folds(outer, || {
            narrow.then(|| {
                let words = [LABEL, TAG, RESET];
                let words = words.map(|part| and_gap(&lay(part, outer), tokens::SPACE_2));
                let end = lay(END, outer).size().width - self.blank;
                start + words.iter().sum::<f32>() + end + PAD
            })
        });
        // Two thirds: a long value never takes the name's place. In a narrow row it has its own
        // line, or was found to fit.
        let end = lay(END, if narrow { room } else { room * 2. / 3. } + self.blank);
        let beside = if folds {
            0.
        } else {
            and_gap(&end, tokens::SPACE_2 - self.blank)
        };
        let reset = lay(RESET, room - beside);
        let words = room - beside - and_gap(&reset, tokens::SPACE_2);
        // The name goes before its tag, which keeps a third of the line beside a long one. What
        // has a picture is known without its whole name: there the tag, its state, goes first.
        let share = if lead.size().width > 0. { 0. } else { 2. / 3. };
        let mut label = lay(LABEL, words * share);
        let tag = lay(TAG, words - and_gap(&label, tokens::SPACE_2));
        let left = words - and_gap(&tag, tokens::SPACE_2);
        if left > label.size().width {
            label = lay(LABEL, left);
        }
        let note = lay(NOTE, words);

        let first = [&label, &tag].map(|n| n.size().height);
        let first = first.into_iter().fold(0., f32::max);
        let below = and_gap_below(&note);
        let tall = height(folds, self.noted).max(self.tall);
        // Under the words, the end has a band as high as a button.
        let band = if folds { tokens::BUTTON_HEIGHT } else { 0. };
        // Buttons fill it, so they keep away from the words.
        let apart = if folds && lead.size().width > 0. {
            tokens::SPACE_2
        } else {
            0.
        };
        let blank = tall - first - below - apart - band;
        let top = if folds { blank * 0.7 } else { blank / 2. };
        let middle = top + first / 2.;
        let at = |node: layout::Node, x: f32, middle: f32| {
            let y = middle - node.size().height / 2.;
            node.move_to(Point::new(x.round(), y.round()))
        };
        let label_end = start + and_gap(&label, tokens::SPACE_2);
        let reset_x = edge - beside - reset.size().width;
        let end_x = edge + self.blank - end.size().width;
        let end_middle = if folds {
            top + first + below + apart + band / 2.
        } else {
            tall / 2.
        };
        let nodes = vec![
            at(lead, PAD, tall / 2.),
            at(label, start, middle),
            at(tag, label_end, middle),
            at(reset, reset_x, if folds { middle } else { tall / 2. }),
            note.move_to(Point::new(start, (top + first + tokens::SPACE_1).round())),
            at(end, end_x, end_middle),
        ];
        layout::Node::with_children(Size::new(outer, tall), nodes)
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
        for ((part, tree), at) in self.parts.iter().zip(&tree.children).zip(layout.children()) {
            part.as_widget()
                .draw(tree, renderer, theme, style, at, cursor, viewport);
        }
    }
    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        operation.traverse(&mut |operation| {
            let parts = self.parts.iter_mut().zip(&mut tree.children);
            for ((part, tree), at) in parts.zip(layout.children()) {
                part.as_widget_mut().operate(tree, at, renderer, operation);
            }
        });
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
        let parts = self.parts.iter_mut().zip(&mut tree.children);
        for ((part, tree), at) in parts.zip(layout.children()) {
            part.as_widget_mut().update(
                tree, event, at, cursor, renderer, clipboard, shell, viewport,
            );
        }
    }
    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let parts = self.parts.iter().zip(&tree.children);
        parts
            .zip(layout.children())
            .map(|((part, tree), at)| {
                part.as_widget()
                    .mouse_interaction(tree, at, cursor, viewport, renderer)
            })
            .max()
            .unwrap_or_default()
    }
}

fn and_gap_below(note: &layout::Node) -> f32 {
    match note.size().height {
        0. => 0.,
        height => height + tokens::SPACE_1,
    }
}
