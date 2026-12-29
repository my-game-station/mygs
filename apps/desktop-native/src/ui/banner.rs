//! One banner (`ui/Banner.svelte`): the same card the notifications list shows, here with
//! its message, repeat count, its action and Dismiss. It never takes focus:
//! the pointer clicks it, the pad uses the list. A question has its answers under the words
//! and an X that only puts it away.
use crate::i18n::{Language, tr_with};
use crate::state::asks;
use crate::state::banners::{Action, Kind, Severity, Toast};
pub use crate::state::notices::action_label;
use crate::tokens::{self, Palette};
use iced::widget::{Space, button, column, container, row, text};
use iced::{Background, Border, Element, Length};

fn severity_icon(severity: Severity, palette: Palette) -> (&'static str, iced::Color) {
    match severity {
        Severity::Info => ("info", palette.info),
        Severity::Warning => ("alert-triangle", palette.warn),
        Severity::Error => ("circle-alert", palette.danger),
    }
}

pub fn banner<'a, M: Clone + 'static>(
    toast: &Toast,
    palette: Palette,
    open: M,
    act: impl Fn(usize) -> M,
    dismiss: M,
    hint: Option<Element<'a, M>>,
    language: Language,
) -> Element<'a, M> {
    let (icon, tone) = severity_icon(toast.severity, palette);
    let mut words = column![
        text(super::words(&toast.message))
            .size(tokens::TYPE_14)
            .shaping(text::Shaping::Advanced)
            .color(palette.fg)
            .align_x(super::start(&toast.message))
    ];
    if let Some(Action::Ask(ask)) = &toast.action
        && let Some(body) = &ask.body
    {
        words = words.push(
            text(super::words(body))
                .size(tokens::TYPE_12)
                .align_x(super::start(body))
                .shaping(text::Shaping::Advanced)
                .color(palette.muted),
        );
    }
    // MyGS's own update has the app's icon.
    let mark = match &toast.action {
        Some(Action::AppUpdate(_) | Action::AppRestart) => super::app_icon(super::ICON),
        Some(Action::SetUp(icon)) => super::icon(icon, super::ICON, palette.fg),
        _ => super::icon(icon, super::ICON, tone),
    };
    // The box is as wide as its words, so a mirrored window puts it on the right.
    let mut line = row![mark, container(words).width(Length::Fill),]
        .spacing(tokens::SPACE_3)
        .align_y(iced::Alignment::Center);
    if toast.count > 1 {
        line = line.push(super::badge::badge(
            toast.count as usize,
            super::badge::Count::List,
            palette,
        ));
    }
    let answers = asks::buttons(toast.action.as_ref(), language);
    if let Some(action) = toast.action.as_ref().filter(|_| answers.is_none()) {
        line = line.push(
            crate::accessibility::button(
                text(super::words(action_label(language, action)))
                    .size(tokens::TYPE_12)
                    .font(tokens::BUTTON)
                    .color(palette.on_accent),
            )
            .padding([tokens::SPACE_1, tokens::SPACE_4])
            .on_press(act(0))
            .style(move |_, status| super::notification::look(true, status, palette)),
        );
    }
    // Needs-you banners stay until resolved: no Dismiss. A question's is only put away.
    let close: Element<'a, M> = if toast.kind == Kind::Event || answers.is_some() {
        crate::accessibility::button(super::icon("x", tokens::TYPE_16, palette.muted))
            .name(|| {
                tr_with(
                    "Dismiss notification: {words}",
                    &[("words", &toast.message)],
                )
            })
            .padding(tokens::SPACE_1)
            .on_press(dismiss)
            .style(move |_, status| button::Style {
                background: (status == button::Status::Hovered)
                    .then_some(Background::Color(palette.raised)),
                border: Border {
                    radius: tokens::RADIUS_CONTROL.into(),
                    ..Default::default()
                },
                ..Default::default()
            })
            .into()
    } else {
        Space::new().into()
    };
    line = line.push(close);
    let mut body = column![line].spacing(tokens::SPACE_3);
    if let Some(answers) = answers {
        // The hint is centred under the icon, wider than it, and keeps its place when empty, so
        // the answers start under the words and never move with the input mode.
        let slot = super::ICON + tokens::SPACE_3;
        let room = tokens::BANNER_WIDTH - 2. * tokens::TYPE_14 - slot;
        let over = (tokens::GLYPH_W - super::ICON) / 2.;
        let hint = container(hint.unwrap_or_else(|| Space::new().into()))
            .center_x(super::ICON)
            .padding(iced::Padding::ZERO.left(-over).right(-over));
        let main = asks::main(toast.action.as_ref());
        let answers =
            super::notification::answers(answers, main, room, [false; 2], palette, act, |_, b| b);
        body = body.push(
            row![hint, answers]
                .spacing(tokens::SPACE_3)
                .align_y(iced::Alignment::Center),
        );
    }
    let semantic = crate::accessibility::enabled().then(|| {
        (
            crate::accessibility::Spec::button(&toast.message, true),
            crate::accessibility::Actions::click(Some(open.clone())),
        )
    });
    crate::accessibility::control(
        button(body)
            .padding(tokens::TYPE_14)
            .width(tokens::BANNER_WIDTH)
            .on_press(open)
            .style(move |_, status| button::Style {
                background: Some(super::notification::ground(status, palette).into()),
                text_color: palette.fg,
                border: Border {
                    radius: tokens::RADIUS_CARD.into(),
                    color: palette.track,
                    width: tokens::LINE,
                },
                ..Default::default()
            })
            .into(),
        semantic,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::app_update::AppUpdateRef;

    #[test]
    fn the_mark_of_a_question_is_centred_under_its_icon() {
        let toast = Toast {
            about: None,
            id: String::new(),
            message: "Tablet wants to use Sample Wheel".into(),
            kind: Kind::NeedsOwner,
            severity: Severity::Info,
            count: 1,
            action: Some(Action::GroupJoin("fixture".into())),
            time: 0.,
            host_id: None,
        };
        let mark = Space::new().width(tokens::GLYPH_W).height(tokens::SPACE_4);
        let view: Element<'_, ()> = banner(
            &toast,
            tokens::DARK,
            (),
            |_| (),
            (),
            Some(mark.into()),
            Language::En,
        );
        let boxes = crate::input::layout_boxes(view);
        let of = |size: [f32; 2]| boxes.iter().find(|b| b.size() == size.into());
        let icon = of([tokens::ICON; 2]);
        let mark = of([tokens::GLYPH_W, tokens::SPACE_4]);
        assert_eq!(icon.unwrap().center_x(), mark.expect("whole").center_x());
    }

    #[test]
    fn an_update_offers_update_in_place_and_download_otherwise() {
        let mut update = AppUpdateRef {
            version: "0.42.0".into(),
            page: "https://p".into(),
            in_place: true,
        };
        assert_eq!(
            action_label(Language::En, &Action::AppUpdate(update.clone())),
            "Update"
        );
        update.in_place = false;
        assert_eq!(
            action_label(Language::En, &Action::AppUpdate(update)),
            "Download"
        );
    }
}
