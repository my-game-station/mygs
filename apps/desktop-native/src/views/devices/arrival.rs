//! What a controller's invitation shows when its page opens.
use super::*;

/// Controller invitation failures use the full notification card. The shell
/// still owns stacking, deduplication, lifetime and dismissal.
pub(crate) fn invitation_banner(app: &App) -> Option<Element<'_, Message>> {
    use ui::notification::{self, CardParts, CardView};
    let id = app.devices.invitation_banner.as_ref()?;
    let visible = app.banners.visible();
    let [item] = visible.as_slice() else {
        return None;
    };
    if !on_page(app) || &item.id != id || app.banner_slots.animating() {
        return None;
    }
    let p = tokens::DARK;
    let card = notification::card(
        CardView {
            item,
            label: "MyGS".into(),
            cover: None,
            stacked: false,
            when: devices::ago_ms(app.language, item.time, now_ms(), false),
            lit: [false; 3],
        },
        CardParts {
            open: Message::BannerOpen(id.clone()),
            action: None,
            dismiss: notification::dismiss_button(
                item,
                false,
                p,
                Message::BannerDismiss(id.clone()),
            ),
        },
        p,
    );
    Some(
        container(ui::motion::animate(
            container(card)
                .width(tokens::BANNER_WIDTH)
                .height(tokens::ROW_HEIGHT + tokens::SPACE_4)
                .style(move |_| container::Style {
                    background: Some(p.surface.into()),
                    border: Border::default().rounded(tokens::RADIUS_CARD),
                    ..Default::default()
                }),
            ui::motion::Effect::Banner(crate::shell::bar::bell_center(app)),
            true,
            false,
            iced::Color::TRANSPARENT,
        ))
        .padding(iced::Padding {
            top: tokens::WINDOW_CHROME_HEIGHT + tokens::SPACE_2,
            left: tokens::SPACE_3,
            ..Default::default()
        })
        .into(),
    )
}
