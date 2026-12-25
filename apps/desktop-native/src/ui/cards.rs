//! Progress cards. No entry is a navigation target. A locked secret does
//! not construct an image widget or a text paragraph with the actual name.
use super::{icon, progress};
use crate::i18n::{tr, tr_with};
use crate::tokens::{self, Palette};
use iced::{
    Alignment, Border, ContentFit, Element, Length,
    widget::{Space, column, container, image, row, text},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Platinum,
    Gold,
    Silver,
    Bronze,
}
const TIERS: [Tier; 4] = [Tier::Platinum, Tier::Gold, Tier::Silver, Tier::Bronze];
impl Tier {
    fn label(self) -> &'static str {
        [tr("Platinum"), tr("Gold"), tr("Silver"), tr("Bronze")][self as usize]
    }
    fn mark<'a, M: 'a>(self, value: String, p: Palette) -> Element<'a, M> {
        let tint = p.tiers[self as usize];
        row![
            container(Space::new())
                .width(tokens::BUTTON_GAP)
                .height(tokens::BUTTON_GAP)
                .style(move |_| container::Style {
                    background: Some(tint.into()),
                    border: Border {
                        radius: tokens::RADIUS_ROUND.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            text(value)
                .font(tokens::FONT_BOLD)
                .size(tokens::TYPE_12)
                .color(p.muted)
        ]
        .spacing(tokens::QR_CELL)
        .align_y(Alignment::Center)
        .into()
    }
}

pub struct Entry {
    pub name: String,
    pub description: String,
    pub tier: Option<Tier>,
    pub hidden: bool,
    pub unlocked: bool,
    pub date: Option<String>,
    pub art: Option<image::Handle>,
}
impl Entry {
    fn words(&self) -> (&str, &str) {
        if self.hidden && !self.unlocked {
            (tr("Hidden"), tr("Keep playing to reveal it."))
        } else {
            (&self.name, &self.description)
        }
    }
    fn draw<'a, M: 'a>(&self, width: f32, p: Palette) -> Element<'a, M> {
        let (name, description) = self.words();
        let secret = self.hidden && !self.unlocked;
        let side = (width - 2. * (tokens::UTILITY_GAP + tokens::LINE)).max(tokens::LINE);
        let picture: Element<'a, M> = match (&self.art, secret) {
            (_, true) => icon("lock", tokens::SPACE_10, p.muted).into(),
            (Some(h), false) => image(h.clone())
                .width(side)
                .height(side)
                .border_radius(tokens::art_corner(side, side))
                .opacity(if self.unlocked { 1_f32 } else { 0.4 })
                .content_fit(ContentFit::Cover)
                .into(),
            _ => icon("sparkles", tokens::CHROME_BUTTON, p.muted).into(),
        };
        let mut foot = row![].align_y(Alignment::Center);
        if let Some(tier) = self.tier {
            foot = foot.push(tier.mark(tier.label().into(), p));
        }
        let when = if self.unlocked {
            self.date.as_deref().unwrap_or(tr("Unlocked"))
        } else {
            tr("Locked")
        };
        let foot = foot
            .push(Space::new().width(Length::Fill))
            .push(text(when.to_owned()).size(tokens::TYPE_11).color(p.muted));
        let tint = if self.unlocked {
            self.tier.map_or(p.surface, |t| p.tiers[t as usize])
        } else {
            p.line
        };
        container(
            column![
                text(name.to_owned())
                    .size(tokens::TYPE_14)
                    .font(tokens::face(780))
                    .color(if self.unlocked { p.fg } else { p.muted })
                    .line_height(iced::widget::text::LineHeight::Relative(1.25))
                    .height(tokens::SPACE_5),
                container(picture)
                    .center(side)
                    .style(move |_| container::Style {
                        background: Some(p.raised.into()),
                        border: Border {
                            width: tokens::LINE,
                            color: tokens::SECTION_COUNT,
                            radius: tokens::art_corner(side, side).into()
                        },
                        ..Default::default()
                    }),
                container(
                    text(description.to_owned())
                        .size(tokens::TYPE_12)
                        .color(p.muted)
                        .line_height(iced::widget::text::LineHeight::Relative(1.4))
                )
                .height(tokens::TYPE_12 * 4.2)
                .clip(true),
                foot
            ]
            .spacing(tokens::UTILITY_GAP),
        )
        .padding(tokens::UTILITY_GAP + tokens::LINE)
        .width(width)
        .clip(true)
        .style(move |_| container::Style {
            background: Some(
                iced::gradient::Linear::new(super::slant(160.))
                    .add_stop(0., tokens::mix(tint, p.surface, 0.12))
                    .add_stop(0.55, p.surface)
                    .into(),
            ),
            border: Border {
                color: tokens::mix(tint, p.line, 0.45),
                width: tokens::LINE,
                radius: tokens::RADIUS_CARD.into(),
            },
            ..Default::default()
        })
        .into()
    }
}

fn columns(width: f32) -> usize {
    (((width + tokens::TYPE_14) / (tokens::PROGRESS_CARD_MIN + tokens::TYPE_14)) as usize).max(1)
}
pub fn cards<'a, M: 'a>(entries: &[Entry], width: f32, p: Palette) -> Element<'a, M> {
    let unlocked = entries.iter().filter(|e| e.unlocked).count();
    let mut header = row![
        text(tr_with(
            "{n} of {all} unlocked",
            &[("n", &unlocked), ("all", &entries.len())]
        ))
        .color(p.muted)
        .size(tokens::TYPE_12),
        Space::new().width(Length::Fill)
    ]
    .spacing(tokens::TYPE_14);
    for tier in TIERS {
        if entries.iter().any(|e| e.tier == Some(tier)) {
            let earned = entries
                .iter()
                .filter(|e| e.tier == Some(tier) && e.unlocked)
                .count();
            header = header.push(tier.mark(earned.to_string(), p));
        }
    }
    let n = columns(width);
    let size = (width - tokens::TYPE_14 * (n - 1) as f32) / n as f32;
    let rows = entries.chunks(n).map(|chunk| {
        row(chunk.iter().map(|e| e.draw(size, p)))
            .spacing(tokens::TYPE_14)
            .into()
    });
    column![
        header,
        progress::bar(
            Some(unlocked as f64 / entries.len().max(1) as f64),
            progress::Look::Bar,
            false,
            p
        ),
        column(rows).spacing(tokens::TYPE_14)
    ]
    .spacing(tokens::SPACE_3)
    .width(width)
    .into()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_secret_is_revealed_only_after_unlock() {
        let mut card = Entry {
            name: "Pilot".into(),
            description: "Fly".into(),
            tier: Some(Tier::Gold),
            hidden: true,
            unlocked: false,
            art: None,
            date: None,
        };
        assert_eq!(card.words(), ("Hidden", "Keep playing to reveal it."));
        card.unlocked = true;
        assert_eq!(card.words(), ("Pilot", "Fly"));
    }
    #[test]
    fn cards_fit_without_an_empty_column() {
        assert_eq!(columns(365.), 1);
        assert_eq!(columns(366.), 2);
        let empty = cards::<()>(&[], 366., tokens::DARK);
        assert_eq!(crate::input::layout_boxes(empty)[0].width, 366.);
    }
}
