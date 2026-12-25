//! Extension page images are scoped to their serving host. Only the two
//! image types accepted by safeIcon are allowed, never a network URL.
use super::*;
use std::collections::HashSet;
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key(String, String, String);

#[derive(Default)]
#[cfg_attr(test, derive(Debug))]
pub struct Icons {
    loaded: HashMap<Key, Art>,
    pending: HashSet<Key>,
}

impl Icons {
    fn requests(&mut self, host: &str, page: &Value, badge: Option<(&str, &str)>) -> Vec<Key> {
        let mut keys = vec![];
        let mut add = |source: &str, key: &str| {
            if source.is_empty() || key.is_empty() {
                return;
            }
            let id = Key(host.into(), source.into(), key.into());
            if !self.loaded.contains_key(&id) && self.pending.insert(id.clone()) {
                keys.push(id)
            }
        };
        if let Some((source, key)) = badge {
            add(source, key)
        }
        if page["source"]["kind"] == "extension"
            && let Some(source) = page["source"]["id"].as_str()
        {
            for section in page["sections"].as_array().into_iter().flatten() {
                if let Some(key) = section["icon"].as_str() {
                    add(source, key)
                }
                for item in game_panel::fields::items(section) {
                    if item["kind"] == "button"
                        && let Some(key) = item["icon"].as_str()
                    {
                        add(source, key)
                    }
                    if item["kind"] == "cards" {
                        for key in item["cards"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|v| v["image"].as_str())
                        {
                            add(source, key)
                        }
                    }
                }
            }
        }
        keys
    }
    /// The badge that the host sent for this copy.
    #[cfg(test)]
    pub fn sent(&mut self, g: &Game, url: &str) {
        let part = |field| g.text(field).unwrap_or_default().to_owned();
        let key = Key(
            g.host_id.clone(),
            part("extension"),
            part("extension_badge"),
        );
        self.pending.insert(key.clone());
        self.accept(key, Some(url.into()));
    }
    pub fn accept(&mut self, key: Key, url: Option<String>) {
        if !self.pending.remove(&key) {
            return;
        }
        if let Some(url) = url
            && (url.starts_with("data:image/png;base64,")
                || url.starts_with("data:image/svg+xml;base64,"))
            && let Some(art) = Art::from_data_url(&url)
        {
            self.loaded.insert(key, art);
        }
    }
}
pub(super) fn load(app: &mut App) -> Task<Message> {
    let Some(g) = current(app).cloned() else {
        return Task::none();
    };
    let icons = &mut app.game.icons;
    let mut keys = icons.requests(&g.host_id, &app.game.source, None);
    // Every copy of the title: Variants shows them all.
    let copies = title_of(app, &g.key()).map_or_else(Vec::new, |title| title.variants);
    for copy in copies.into_iter().map(|i| &app.library.games[i]) {
        let badge = copy.text("extension").zip(copy.text("extension_badge"));
        let icons = &mut app.game.icons;
        keys.extend(icons.requests(&copy.host_id, &Value::Null, badge));
    }
    Task::batch(keys.into_iter().map(|key| {
        let args = json!({"hostId":key.0,"id":key.1,"key":key.2});
        Task::perform(bridge::call("extensions.icon", args), move |r| {
            let url = r
                .ok()
                .and_then(|v| v["dataUrl"].as_str().map(str::to_owned));
            Message::Game(Msg::Icon(key.clone(), url))
        })
    }))
}
fn lookup<'a>(app: &'a App, key: &Value) -> Option<&'a Art> {
    let g = current(app)?;
    let source = app.game.source["source"]["id"].as_str()?;
    app.game
        .icons
        .loaded
        .get(&Key(g.host_id.clone(), source.into(), key.as_str()?.into()))
}
pub(super) fn raster(app: &App, key: &Value) -> Option<image::Handle> {
    match lookup(app, key)? {
        Art::Image(h) | Art::Icon(h) => Some(h.clone()),
        _ => None,
    }
}
fn picture<'a>(art: &Art, size: f32) -> Element<'a, Message> {
    match art {
        Art::Svg(h) => iced::widget::svg(h.clone()).width(size).height(size).into(),
        Art::Image(h) | Art::Icon(h) => image(h.clone())
            .width(size)
            .height(size)
            .content_fit(ContentFit::Contain)
            .into(),
    }
}
/// The mark of the game's source: our logo, else the extension's own badge.
pub(super) fn mark<'a>(app: &App, g: &Game, size: f32) -> Element<'a, Message> {
    let logo = || ui::cover::source_mark(g.source_icon(), size);
    badge(app, g, size).unwrap_or_else(|| logo().into())
}
#[cfg(test)]
pub(super) fn has_badge(app: &App, g: &Game) -> bool {
    badge(app, g, 1.).is_some()
}
fn badge<'a>(app: &App, g: &Game, size: f32) -> Option<Element<'a, Message>> {
    if crate::state::titles::source_icon(&g.source) != "other" {
        return None;
    }
    let key = Key(
        g.host_id.clone(),
        g.text("extension")?.into(),
        g.text("extension_badge")?.into(),
    );
    Some(picture(app.game.icons.loaded.get(&key)?, size))
}
pub(super) fn with_icon<'a>(
    app: &App,
    key: &Value,
    control: Element<'a, Message>,
) -> Element<'a, Message> {
    match lookup(app, key) {
        Some(art) => row![picture(art, tokens::TYPE_20), control]
            .spacing(tokens::SPACE_2)
            .align_y(iced::Alignment::Center)
            .into(),
        None => control,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deduplicates_icons_and_badges_within_one_host_and_retries_failed_reads() {
        let page = json!({"source":{"kind":"extension","id":"source"},"sections":[{"icon":"one","items":[{"kind":"button","icon":"one"},{"kind":"cards","cards":[{"image":"two"}]}]}]});
        let mut icons = Icons::default();
        let badge = Some(("source", "two"));
        let requests = icons.requests("deck", &page, badge);
        assert_eq!(requests.len(), 2);
        assert!(icons.requests("deck", &page, badge).is_empty());
        icons.accept(requests[0].clone(), None);
        icons.accept(
            requests[1].clone(),
            Some("data:image/svg+xml;base64,PHN2Zy8+".into()),
        );
        assert_eq!(icons.requests("deck", &page, badge), [requests[0].clone()]);
        assert_eq!(icons.requests("local", &page, badge).len(), 2);
    }
    #[test]
    fn rejects_other_formats_and_external_art() {
        let mut icons = Icons::default();
        for url in [
            "https://example.invalid/icon.png",
            "data:image/jpeg;base64,YQ==",
            "data:image/png;base64,!",
        ] {
            let key = icons
                .requests("host", &Value::Null, Some(("x", "y")))
                .pop()
                .unwrap();
            icons.accept(key, Some(url.into()));
            assert!(icons.loaded.is_empty())
        }
    }
}
