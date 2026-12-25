//! Shell layout and stacking order.
use super::*;
use crate::accessibility::{Spec, mark};
use crate::i18n::tr;
use accesskit::Role;
use iced::widget::{Space, column, container, mouse_area, stack};
use iced::{Background, Element, Length};
impl App {
    /// Arabic lays the whole window out from the right (`ui::mirror`).
    pub fn rtl(&self) -> bool {
        i18n::direction(self.language) == i18n::Direction::Rtl
    }

    pub fn view(&self) -> Element<'_, Message> {
        self.view_with_accessibility(self.accessibility.active)
    }

    pub(crate) fn view_with_accessibility(&self, enabled: bool) -> Element<'_, Message> {
        crate::ui::motion::input_time(self.motion_input);
        crate::ui::motion::reduced(self.reduced_motion());
        crate::ui::motion::pointing(!self.input.mode.shows_focus());
        i18n::open(self.language);
        crate::accessibility::enable_view(enabled);
        let view = crate::ui::mirror::mirror(self.unmirrored(), self.rtl());
        crate::accessibility::enable_view(false);
        view
    }

    /// Stands for what the page shows that can change while a panel lies on it: another page or
    /// copy, a game that was uninstalled or lost its host, a picture that has loaded, and whether
    /// its cover stays sharp.
    fn page_shown(&self, keep: bool) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let game = game_view::current(self);
        let mut hash = DefaultHasher::new();
        (keep, self.route.section, &self.route.selected).hash(&mut hash);
        game.map(|g| {
            (
                g.online,
                g.installed(),
                self.covers.art.contains_key(&g.key()),
                self.covers.logos.shown(&g.key()),
            )
        })
        .hash(&mut hash);
        self.covers.ambient.shown().hash(&mut hash);
        hash.finish()
    }

    /// The window in reading order, before `view` mirrors it for a right-to-left language.
    pub(super) fn unmirrored(&self) -> Element<'_, Message> {
        let palette = tokens::DARK;
        let section_content = |section| match section {
            Section::Library => library_view::view(self),
            Section::Downloads => downloads_view::view(self),
            Section::Devices => devices_view::view(self),
            Section::Store => store_view::view(self),
            Section::Settings => settings_view::view(self),
        };
        let content = if self.route.selected.is_some() {
            let game = if library_view::embedded(self) {
                library_view::with_panel(self)
            } else {
                game_view::view(self)
            };
            if self.panel.is_none()
                && let Some(actions) = library_view::edit::actions(self)
            {
                stack![game, actions].into()
            } else {
                game
            }
        } else {
            section_content(self.route.section)
        };
        let content = mark(content, || {
            Spec::new(Role::Main, self.route.section.title(self.language))
        });
        let dialog = |content, title| mark(content, || Spec::new(Role::Dialog, title));
        let detail = self.route.selected.is_some() && !library_view::embedded(self);
        let depth = (detail || (self.route.on_shelf() && !self.library.shelf_view)).then_some(
            crate::ui::motion::depth::Route {
                section: self.route.section as i32,
                detail,
            },
        );
        let content = crate::ui::motion::layer(content, crate::ui::motion::Effect::Depth(depth));
        let current = crate::ui::motion::layer(
            container(content).width(Length::Fill).height(Length::Fill),
            crate::ui::motion::Effect::Page(crate::ui::motion::pages::Route {
                section: self.route.section as i32,
                intent: self.outgoing.map(|v| v.2),
            }),
        );
        let pages = stack![current];
        let page = column![
            Space::new().height(tokens::WINDOW_CHROME_HEIGHT),
            pages,
            shell::footer::veil(),
        ];
        let footer = column![
            Space::new().height(Length::Fill),
            mark(shell::footer::view(self), || Spec::new(
                Role::ContentInfo,
                ""
            )),
        ];
        let (art, shown) = library_view::ambient::view(self);
        let underlay = stack![
            shell::ground::view(
                shell::ground::picture(),
                self.route.section == Section::Settings,
                art,
                shown
            ),
            container(page).width(Length::Fill).height(Length::Fill),
        ];
        // A panel and the notifications lie on the blurred page. The game's own keep its cover
        // and its title sharp. A window only dims what is behind it.
        let game = self.panel.is_some() || self.game.variants_open;
        let leaving = self.game.leaving_panel.is_some() || self.game.variants_motion.moving;
        let keep = game || leaving;
        let frost = crate::ui::motion::animate(
            underlay,
            crate::ui::motion::Effect::Frost(self.page_shown(keep), keep),
            game || notifications_view::open(self),
            false,
            iced::Color::TRANSPARENT,
        );
        let mut layers = stack![].width(Length::Fill).height(Length::Fill);
        if let Some(list) = library_view::filters::overlay(self) {
            layers = layers.push(dialog(list, tr("Library filters")));
        }
        if let Some(question) = game_view::overlay(self) {
            let question = mark(question, || Spec {
                hidden: self.panel.is_none()
                    && (self.game.leaving_panel.is_some()
                        || (!self.game.variants_open && self.game.variants_motion.moving)),
                ..Spec::new(
                    Role::Dialog,
                    if self.game.variants_open {
                        tr("Variants")
                    } else if self
                        .panel
                        .as_ref()
                        .is_some_and(|panel| panel.editor.is_some())
                    {
                        tr("Controller layout")
                    } else {
                        ""
                    },
                )
            });
            layers = layers.push(question);
        }
        if let Some(question) = devices_view::overlay(self) {
            layers = layers.push(dialog(question, ""));
        }
        if let Some(dialog) = settings_view::list(self) {
            layers = layers.push(mark(dialog, || Spec::new(Role::Dialog, "")));
        }
        if let Some(panel) = notifications_view::overlay(self) {
            layers = layers.push(mark(panel, || Spec {
                hidden: !notifications_view::open(self),
                ..Spec::new(Role::Dialog, tr("Notifications"))
            }));
        }
        // Its place never changes, so a window goes on from where its motion is.
        let window = self.window_view().unwrap_or_else(|| Space::new().into());
        // Banners are never part of the frosted page, and a click on one is not a click beside
        // the game's panel: they lie over what takes that, and under every panel and window.
        let fill = Space::new().width(Length::Fill).height(Length::Fill);
        let beside: Element<'_, Message> = match game_view::beside(self) {
            Some(close) => mouse_area(fill).on_press(close).into(),
            None => Space::new().into(),
        };
        let beside = column![Space::new().height(tokens::WINDOW_CHROME_HEIGHT), beside];
        let banners =
            devices_view::invitation_banner(self).unwrap_or_else(|| shell::banners::view(self));
        let mut layers = stack![frost, footer, beside, banners, layers, window];
        if let Some(keys) = crate::osk::overlay(self) {
            layers = layers.push(keys);
        }
        if let Some(palette) = crate::palette::overlay(self) {
            layers = layers.push(dialog(palette, tr("Shortcuts")));
        }
        // The title bar stays clear and takes its clicks, whatever dims the page under it.
        let layers = layers
            .push(shell::chrome::view(self))
            .push(shell::chrome::resize_edges(self.window_state));
        container(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(tokens::GROUND)),
                text_color: Some(palette.fg),
                ..Default::default()
            })
            .into()
    }
}
