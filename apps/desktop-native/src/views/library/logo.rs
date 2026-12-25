//! The logo that stands for a game's name in the Library, on the Shelf and on the game page:
//! the host's `title` picture, trimmed and with its halo baked in. The selected game's and its
//! neighbours' are read ahead, the app's kept art first, so the name is only what a game
//! without a logo shows.
use super::*;
use iced::widget::{container, image, svg};
use std::collections::VecDeque;

/// Room for the halo that the host bakes around every logo, in the picture's own pixels.
const HALO: u32 = 48;
const KEPT: usize = 16;

#[derive(Clone, Debug)]
pub enum Picture {
    Baked(image::Handle),
    /// The logo as its source drew it: a host that bakes none, or one it could not bake.
    Plain(Art),
    Missing,
}

/// What a read brought (`None`: nothing changed), and whether the host itself has said so: a
/// kept picture and a host that is away leave that open.
#[derive(Clone, Debug)]
pub struct Reply {
    picture: Option<Picture>,
    checked: bool,
}

#[derive(Debug)]
struct Kept {
    key: String,
    picture: Picture,
    checked: bool,
}

#[derive(Debug, Default)]
pub struct Logos {
    /// Used last at the back.
    kept: VecDeque<Kept>,
    asked: HashMap<String, u64>,
    serial: u64,
    /// The selected game and its neighbours, as last asked for.
    at: Vec<String>,
}

impl Logos {
    fn get(&self, key: &str) -> Option<&Kept> {
        self.kept.iter().find(|kept| kept.key == key)
    }

    fn put(&mut self, kept: Kept) {
        self.kept.retain(|old| old.key != kept.key);
        self.kept.push_back(kept);
        if self.kept.len() > KEPT {
            self.kept.pop_front();
        }
    }

    /// Which picture of this game is drawn.
    pub fn shown(&self, key: &str) -> impl std::hash::Hash + use<> {
        self.get(key).map(|kept| match &kept.picture {
            Picture::Baked(handle) | Picture::Plain(Art::Image(handle) | Art::Icon(handle)) => {
                (Some(handle.id()), None)
            }
            Picture::Plain(Art::Svg(handle)) => (None, Some(handle.id())),
            Picture::Missing => (None, None),
        })
    }
}

/// The game that a heading stands for, then its neighbours.
fn near(app: &App) -> Vec<String> {
    if let Some(key) = &app.route.selected {
        return vec![key.clone()];
    }
    if !app.route.on_shelf() {
        return Vec::new();
    }
    let titles = shelf(app);
    let Some(at) = app.library.focused_in(&titles) else {
        return Vec::new();
    };
    [Some(at), at.checked_add(1), at.checked_sub(1)]
        .into_iter()
        .flatten()
        .filter_map(|index| titles.get(index))
        .map(|title| {
            let game = if app.library.shelf_view {
                shelf::target(app, title)
            } else {
                title.first
            };
            app.library.games[game].key()
        })
        .collect()
}

/// Asks when another game stands in the heading, by whatever way: a move, a filter, a page.
pub fn sync(app: &mut App) -> Task<Message> {
    let near = near(app);
    if app.covers.logos.at == near {
        return Task::none();
    }
    app.covers.logos.at = near;
    ask(app, true)
}

/// Reads what is not there yet. A game that had no logo is asked again on a new `visit`, or
/// while its host has not answered.
pub(super) fn ask(app: &mut App, visit: bool) -> Task<Message> {
    let mut tasks = Vec::new();
    for key in near(app) {
        let Some(game) = app.library.games.iter().find(|game| game.key() == key) else {
            continue;
        };
        let logos = &mut app.covers.logos;
        if game.raw["logo"] != true || logos.asked.contains_key(&key) {
            continue;
        }
        let Some(at) = logos.kept.iter().position(|kept| kept.key == key) else {
            tasks.push(read(app, &key, false));
            continue;
        };
        let kept = logos.kept.remove(at).unwrap();
        let (missing, open) = (
            matches!(kept.picture, Picture::Missing),
            game.online && !kept.checked,
        );
        logos.kept.push_back(kept);
        if open || (missing && visit) {
            tasks.push(read(app, &key, !missing));
        }
    }
    Task::batch(tasks)
}

/// The selected game has rested: only this device's host tells of new art by itself, so a
/// paired one is asked whether the picture is still the current one.
pub(super) fn rested(app: &mut App) -> Task<Message> {
    let logos = &app.covers.logos;
    let Some(key) = logos.at.first().cloned() else {
        return Task::none();
    };
    let picture = logos
        .get(&key)
        .is_some_and(|kept| !matches!(kept.picture, Picture::Missing));
    let mut games = app.library.games.iter();
    let paired = games.any(|game| game.key() == key && game.host_id != "local" && game.online);
    if picture && paired && !logos.asked.contains_key(&key) {
        read(app, &key, true)
    } else {
        Task::none()
    }
}

/// The host has new art of this game: a changed logo or background changes the picture.
pub(super) fn renew(app: &mut App, key: &str, kinds: &[Value]) -> Task<Message> {
    let logos = &app.covers.logos;
    let used = logos.get(key).is_some() || logos.asked.contains_key(key);
    if used
        && kinds
            .iter()
            .any(|kind| kind == "logo" || kind == "background")
    {
        read(app, key, true)
    } else {
        Task::none()
    }
}

/// `renew` asks the host whether the kept picture is still the current one.
fn read(app: &mut App, key: &str, renew: bool) -> Task<Message> {
    let Some(game) = app.library.games.iter().find(|game| game.key() == key) else {
        return Task::none();
    };
    let (host, id, online) = (game.host_id.clone(), game.id.clone(), game.online);
    let logos = &mut app.covers.logos;
    logos.serial += 1;
    let serial = logos.serial;
    logos.asked.insert(key.to_owned(), serial);
    let known = logos.get(key).map(|kept| kept.picture.clone());
    let key = key.to_owned();
    Task::perform(load(host, id, online, renew, known), move |reply| {
        Message::Library(Msg::Logo(key.clone(), serial, reply))
    })
}

async fn load(
    host: String,
    id: String,
    online: bool,
    renew: bool,
    known: Option<Picture>,
) -> Reply {
    let art = |kind: &str, cache: &str| {
        let path = format!("/mygs/v1/art/{id}/{kind}");
        bridge::call(
            "feature",
            json!({"hostId": host, "method": "GET", "path": path, "cache": cache}),
        )
    };
    if renew {
        // The kind that is drawn, and for a plain logo whether it can be baked by now.
        let (kinds, drawn) = match known {
            Some(Picture::Baked(_)) => (&["title"][..], "title"),
            _ => (&["title", "logo"][..], "logo"),
        };
        let mut changed = !matches!(known, Some(Picture::Baked(_) | Picture::Plain(_)));
        for kind in kinds {
            changed |= match art(kind, "revalidate").await {
                Ok(reply) => reply["changed"] == true,
                Err(error) => *kind == drawn && error["code"] == "not-found",
            };
        }
        if !changed {
            return Reply {
                picture: None,
                checked: online,
            };
        }
    }
    // A paired host can be slow, so its kept plain logo comes before a question to it. This
    // device's own answers at once, and its plain logo would only change into the baked one.
    let order: &[_] = match (online, host == "local") {
        (true, true) => &[("title", "first"), ("logo", "first")],
        (true, false) => &[
            ("title", "only"),
            ("logo", "only"),
            ("title", "first"),
            ("logo", "first"),
        ],
        (false, _) => &[("title", "only"), ("logo", "only")],
    };
    let mut none = false;
    for &(kind, cache) in order {
        let reply = match art(kind, cache).await {
            Ok(reply) => reply,
            Err(error) => {
                none = kind == "logo" && error["code"] == "not-found";
                continue;
            }
        };
        let kept = reply["cached"] == true;
        // Decoded here, so that moving through the games does no image work on the UI thread.
        let picture = tokio::task::spawn_blocking(move || picture(&reply, kind == "title"));
        if let Some(picture) = picture.await.ok().flatten() {
            return Reply {
                picture: Some(picture),
                checked: !kept || (renew && online),
            };
        }
        none = !kept;
    }
    Reply {
        picture: Some(Picture::Missing),
        checked: none,
    }
}

fn picture(reply: &Value, baked: bool) -> Option<Picture> {
    let halo = if baked { 2 * HALO } else { 0 };
    let art = super::decode(reply["dataUrl"].as_str()?, 640 + halo, 360 + halo)?;
    if !baked {
        return Some(Picture::Plain(art));
    }
    match art {
        Art::Image(handle) if size(&handle).is_some_and(|(w, h)| w.min(h) > halo) => {
            Some(Picture::Baked(handle))
        }
        _ => None,
    }
}

fn size(handle: &image::Handle) -> Option<(u32, u32)> {
    match handle {
        image::Handle::Rgba { width, height, .. } => Some((*width, *height)),
        _ => None,
    }
}

pub(super) fn received(app: &mut App, key: String, serial: u64, reply: Reply) -> Task<Message> {
    let online = app
        .library
        .games
        .iter()
        .any(|game| game.key() == key && game.online);
    let logos = &mut app.covers.logos;
    if logos.asked.get(&key) != Some(&serial) {
        return Task::none();
    }
    logos.asked.remove(&key);
    let checked = reply.checked;
    let Some(picture) = reply.picture else {
        let Some(kept) = logos.kept.iter_mut().find(|kept| kept.key == key) else {
            // Others took its place while its host was asked.
            return read(app, &key, false);
        };
        kept.checked = checked;
        return Task::none();
    };
    let missing = matches!(picture, Picture::Missing);
    logos.put(Kept {
        key: key.clone(),
        picture,
        checked,
    });
    if online && !checked && !missing {
        read(app, &key, true)
    } else {
        Task::none()
    }
}

/// The heading of a game in a box `height` high: its logo from the left edge, never stretched
/// and never wider than `width`; an empty box while the logo is read; `words`, the name, when
/// it has none.
pub(crate) fn heading<'a>(
    app: &'a App,
    game: &titles::Game,
    name: String,
    width: f32,
    height: f32,
    words: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    let (key, logos) = (game.key(), &app.covers.logos);
    let drawn = if game.raw["logo"] != true {
        words.into()
    } else {
        match logos.get(&key).map(|kept| &kept.picture) {
            Some(Picture::Baked(handle)) => {
                let (w, h) = size(handle).unwrap_or((2 * HALO + 1, 2 * HALO + 1));
                let inner = (w - 2 * HALO, h - 2 * HALO);
                let (w, h) = ambient::logo_size(inner, width, height);
                let halo = HALO as f32 * w / inner.0 as f32;
                let logo = crate::ui::spill(handle.clone(), iced::Size::new(w, h), halo);
                container(logo).center_y(height).into()
            }
            Some(Picture::Plain(Art::Svg(handle))) => container(
                svg(handle.clone())
                    .height(height)
                    .width(Length::Shrink)
                    .content_fit(iced::ContentFit::Contain),
            )
            .max_width(width)
            .into(),
            Some(Picture::Plain(art)) => ambient::picture(art, width, height),
            None if logos.asked.contains_key(&key) => {
                iced::widget::Space::new().height(height).into()
            }
            _ => container(words).center_y(height).into(),
        }
    };
    crate::accessibility::mark(drawn, move || crate::accessibility::Spec {
        label: name,
        ..crate::accessibility::Spec::heading(1)
    })
}

/// This game's logo, at once: the tests have no host to ask.
#[cfg(test)]
pub(crate) fn show(app: &mut App, key: &str, art: Art) {
    if let Some(game) = app.library.games.iter_mut().find(|game| game.key() == key) {
        game.raw["logo"] = json!(true);
    }
    app.covers.logos.asked.remove(key);
    app.covers.logos.put(Kept {
        key: key.to_owned(),
        picture: Picture::Plain(art),
        checked: true,
    });
}

#[cfg(test)]
#[path = "logo/tests.rs"]
mod tests;
