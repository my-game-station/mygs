//! `DeviceIcon.svelte` and `DeviceStatus.svelte`: a device's type on a tinted tile, and its
//! status as a pill.
use crate::i18n::Language;
use crate::state::devices::{Device, DeviceType, State};
use crate::tokens::{self, Palette};
use crate::ui;
use iced::widget::container;
use iced::{Border, Element};

fn tint(kind: DeviceType) -> [iced::Color; 4] {
    tokens::DEVICE_TINTS[match kind {
        DeviceType::ThisHost => 0,
        DeviceType::Phone => 1,
        DeviceType::Tablet => 2,
        DeviceType::Tv => 3,
        DeviceType::Gamepad => 4,
        DeviceType::Computer => 5,
    }]
}

/// `DeviceIcon`: the type's icon at half the tile's size, in the device's own colour when it has
/// one; dimmed while offline.
pub fn icon<'a, M: 'a>(device: &Device, size: f32) -> Element<'a, M> {
    let (kind, dim) = (device.device_type, device.state == State::Offline);
    let own = device.color.as_deref().and_then(|c| c.parse().ok());
    let [start, end, edge, ink] = own.map_or(tint(kind), |own: iced::Color| {
        [own.scale_alpha(0.3), own.scale_alpha(0.12), own, own]
    });
    let alpha = if dim { 0.6 } else { 1.0 };
    container(ui::glyph(
        crate::icons::styled(kind.icon(), "1.6", false),
        (size / 2.0).round(),
        ink.scale_alpha(alpha),
    ))
    .center(size)
    .style(move |_| container::Style {
        background: Some(
            iced::gradient::Linear::new(iced::Degrees(tokens::DEVICE_ANGLE))
                .add_stop(0., start.scale_alpha(alpha))
                .add_stop(1., end.scale_alpha(alpha))
                .into(),
        ),
        border: Border {
            radius: tokens::RADIUS_CARD.into(),
            width: tokens::LINE,
            color: edge.scale_alpha(0.6 * alpha),
        },
        ..Default::default()
    })
    .into()
}

/// `DeviceStatus`: a dot and one word. Never focusable.
pub fn status<'a, M: 'a>(state: State, language: Language, palette: Palette) -> Element<'a, M> {
    let ink = match state {
        State::Offline | State::HostingOff => palette.muted,
        State::Online => palette.ok,
    };
    ui::badge::pill(&state.word(language), ui::badge::Pill::Device, ink, palette)
}
