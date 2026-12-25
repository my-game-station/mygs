use super::*;
use crate::test_support::{png, texts};

const NAME: &str = "Lantern Bay";

/// Three games with a logo and one without, the first selected.
fn app(view: &str) -> App {
    let mut app = App::default();
    app.window_size = crate::window::SIZE;
    let settings = json!({"view": view, "favorites": [], "hidden": []});
    let start = json!({"settings": settings, "profiles": [], "localAvailable": true});
    drop(app.update(Message::Bootstrapped(Ok(start))));
    let game = |id: &str, title: &str, logo: bool| json!({"id": id, "title": title, "source": "steam", "installed": true, "logo": logo});
    let games = json!([
        game("a", NAME, true),
        game("b", "Mistral", true),
        game("c", "Northwind", true),
        game("d", "Overpass", false)
    ]);
    let read = Ok(json!({"online": true, "games": games}));
    drop(app.update(Message::Library(Msg::Read("local".into(), read))));
    restore_focus(&mut app);
    drop(app.update(Message::Tick(std::time::Instant::now())));
    app
}

fn reply(app: &mut App, key: &str, picture: Picture) {
    let serial = app.covers.logos.asked[key];
    let msg = Msg::Logo(key.into(), serial, said(Some(picture)));
    drop(app.update(Message::Library(msg)));
}

fn said(picture: Option<Picture>) -> Reply {
    Reply {
        picture,
        checked: true,
    }
}

fn names(app: &App) -> usize {
    let texts = texts(app.view());
    texts.iter().filter(|text| *text == NAME).count()
}

fn baked(width: u32, height: u32) -> Option<Picture> {
    let logo = ::image::RgbaImage::from_pixel(width, height, ::image::Rgba([200, 30, 30, 255]));
    picture(&json!({"dataUrl": png(&logo)}), true)
}

#[test]
fn a_name_never_stands_in_for_a_logo_that_is_still_coming() {
    for (view, open) in [("grid", false), ("shelf", false), ("grid", true)] {
        let mut app = app(view);
        if open {
            drop(app.update(Message::Library(Msg::Open("local:a".into()))));
            assert_eq!(app.route.selected.as_deref(), Some("local:a"));
        }
        let loading = names(&app);
        let mut without = self::app(view);
        if open {
            drop(without.update(Message::Library(Msg::Open("local:a".into()))));
        }
        reply(&mut without, "local:a", Picture::Missing);
        assert_eq!(
            names(&without),
            loading + 1,
            "{view} {open}: its logo failed"
        );
        reply(&mut app, "local:a", baked(296, 146).unwrap());
        assert_eq!(names(&app), loading, "{view} {open}: the logo came");
        let labels = crate::accessibility::tests::labels(&app);
        assert!(labels.iter().any(|label| label == NAME), "{view} {open}");
    }
}

#[test]
fn the_neighbours_are_read_ahead_and_a_game_without_a_logo_is_not_asked() {
    let mut app = app("shelf");
    let asked = |app: &App| {
        let mut keys: Vec<_> = app.covers.logos.asked.keys().cloned().collect();
        keys.sort();
        keys
    };
    assert_eq!(asked(&app), ["local:a", "local:b"]);
    reply(&mut app, "local:b", baked(296, 146).unwrap());
    let titles = shelf(&app);
    app.library.focused = Some(titles[1].key.clone());
    app.library.detail = None;
    drop(sync(&mut app));
    assert_eq!(asked(&app), ["local:a", "local:c"], "b is there already");
    app.library.focused = Some(titles[3].key.clone());
    drop(sync(&mut app));
    assert_eq!(asked(&app), ["local:a", "local:c"]);
}

#[test]
fn an_answer_that_was_overtaken_is_dropped_and_no_change_keeps_the_picture() {
    let mut app = app("grid");
    let old = app.covers.logos.asked["local:a"];
    drop(renew(&mut app, "local:a", &[json!("background")]));
    let late = said(Some(Picture::Missing));
    drop(received(&mut app, "local:a".into(), old, late));
    assert!(app.covers.logos.get("local:a").is_none());
    reply(&mut app, "local:a", baked(296, 146).unwrap());
    drop(renew(&mut app, "local:a", &[json!("logo")]));
    let serial = app.covers.logos.asked["local:a"];
    drop(received(&mut app, "local:a".into(), serial, said(None)));
    assert!(matches!(
        app.covers.logos.get("local:a").unwrap().picture,
        Picture::Baked(_)
    ));
}

#[test]
fn a_filter_that_puts_another_game_in_the_heading_asks_for_its_logo() {
    let mut app = app("grid");
    assert!(!app.covers.logos.asked.contains_key("local:c"));
    drop(app.update(Message::Library(Msg::Query("Northwind".into()))));
    assert!(app.covers.logos.asked.contains_key("local:c"));
}

#[test]
fn only_what_the_host_itself_said_is_final() {
    let mut app = app("grid");
    let asked = |app: &App| app.covers.logos.asked.contains_key("local:a");
    reply(&mut app, "local:a", Picture::Missing);
    drop(ask(&mut app, false));
    assert!(!asked(&app), "it has none");
    let open = |picture| Kept {
        key: "local:a".into(),
        picture,
        checked: false,
    };
    app.covers.logos.put(open(Picture::Missing));
    drop(ask(&mut app, false));
    assert!(asked(&app), "its host was away");
    // A kept picture is drawn at once and its host asked behind it, once.
    let serial = app.covers.logos.asked["local:a"];
    let kept = Reply {
        picture: baked(296, 146),
        checked: false,
    };
    drop(received(&mut app, "local:a".into(), serial, kept));
    assert!(asked(&app) && app.covers.logos.get("local:a").is_some());
    let serial = app.covers.logos.asked["local:a"];
    drop(received(&mut app, "local:a".into(), serial, said(None)));
    drop(ask(&mut app, false));
    assert!(!asked(&app));
}

#[test]
fn a_baked_logo_needs_its_halo_and_keeps_its_own_pixels() {
    assert!(baked(96, 146).is_none(), "nothing inside the halo");
    let Some(Picture::Baked(handle)) = baked(736, 456) else {
        panic!("the largest the host makes");
    };
    assert_eq!(size(&handle), Some((736, 456)));
}
