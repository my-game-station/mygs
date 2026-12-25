//! An extension's own picture, or the icon of its kind where it has none.
use super::cover::Art;
use crate::tokens::{self, Palette};
use iced::widget::{container, image};
use iced::{Border, ContentFit, Element, Length, Size};

/// The box keeps its size while the picture loads and when there is none.
pub fn picture<'a, M: 'a>(art: Option<&Art>, icon: &str, size: Size, p: Palette) -> Element<'a, M> {
    let corner = tokens::art_corner(size.width, size.height);
    let content: Element<'a, M> = match art {
        Some(Art::Image(handle) | Art::Icon(handle)) => image(handle.clone())
            .content_fit(ContentFit::Contain)
            .border_radius(corner)
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
        // The icon keeps its proportion on a tile and stays small in the wide logo box.
        _ => super::icon(icon, size.height.min(2. * tokens::ENTRY_ICON) / 2., p.muted).into(),
    };
    // A logo has air around it; an app icon fills its square.
    let air = if size.width > size.height {
        tokens::SPACE_4
    } else {
        0.
    };
    container(content)
        .padding(air)
        .center_x(size.width)
        .center_y(size.height)
        .style(move |_| container::Style {
            background: Some(p.raised.into()),
            border: Border::default().rounded(corner),
            ..Default::default()
        })
        .into()
}
