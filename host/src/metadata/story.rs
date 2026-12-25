//! What the Store's page of a game tells of it: a few sentences, the year and pictures. IGDB
//! answers when the owner set it up; else Wikipedia, which needs no key and goes with the
//! Wikidata switch. The game need not be in the library.
use super::identify::{Ctx, Fail};
use super::{IGDB, WIKIDATA};
use crate::host_library::cover_source::encode;
use crate::host_library::files::{Fetched, Request, WIKIPEDIA_HOST};
use crate::host_library::title_key::title_parts;
use serde_json::{Value, json};

/// As much text as a page shows; it ends with a sentence.
const TEXT: usize = 700;
const PICTURES: usize = 3;

/// The start of `text`, whole sentences of its first paragraphs.
fn start(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= TEXT {
        return text;
    }
    let part: String = text.chars().take(TEXT).collect();
    match part.rfind(". ") {
        Some(end) => part[..=end].to_owned(),
        None => format!("{part}…"),
    }
}

/// The page about the game `name` among those Wikipedia found, the one of `year` first.
fn page<'a>(reply: &'a Value, name: &str, year: Option<i64>) -> Option<&'a Value> {
    let key = title_parts(name).0;
    let about = |page: &Value| page["description"].as_str().unwrap_or_default().to_owned();
    let is = |page: &&Value| {
        let title = page["title"].as_str().unwrap_or_default();
        let title = title.split(" (").next().unwrap_or(title);
        title_parts(title).0 == key && about(page).contains("video game")
    };
    let mut pages: Vec<&Value> = reply["query"]["pages"].as_object()?.values().collect();
    pages.sort_by_key(|page| page["index"].as_i64());
    let of_year = |page: &&&Value| year.is_some_and(|y| about(page).contains(&y.to_string()));
    let pages: Vec<&Value> = pages.into_iter().filter(is).collect();
    pages.iter().find(of_year).or(pages.first()).copied()
}

fn wikipedia(ctx: &Ctx, name: &str, year: Option<i64>) -> Result<Value, Fail> {
    let url = format!(
        "https://{WIKIPEDIA_HOST}/w/api.php?action=query&format=json&generator=search&gsrlimit=5\
         &prop=extracts%7Cdescription&exintro=1&explaintext=1&exlimit=5&redirects=1&gsrsearch={}",
        encode(&format!("{name} video game"))
    );
    let reply = (ctx.fetch)(&Request {
        method: "GET",
        url: &url,
        allowed: &[WIKIPEDIA_HOST],
        headers: &[],
        body: None,
        limit: 512 * 1024,
    });
    let reply: Value = match reply {
        Fetched::Body(bytes) => serde_json::from_slice(&bytes).map_err(|_| Fail::Connection)?,
        Fetched::Status(429) => return Err(Fail::RateLimited),
        _ => return Err(Fail::Connection),
    };
    let page = page(&reply, name, year).ok_or(Fail::NotFound)?;
    let text = start(page["extract"].as_str().unwrap_or_default());
    Ok(json!({"summary": text, "source": "Wikipedia", "pictures": []}))
}

fn igdb(ctx: &Ctx, name: &str) -> Result<Value, Fail> {
    let mut client = ctx.igdb()?;
    let key = title_parts(name).0;
    let found = client.candidates(name).map_err(Fail::from)?;
    let game = found.iter().find(|c| title_parts(&c.name).0 == key);
    let id = game.ok_or(Fail::NotFound)?.id;
    let (info, _, artworks) = client.details(id)?.ok_or(Fail::NotFound)?;
    let shots = client.screenshots(id).unwrap_or_default();
    let pictures = shots.into_iter().chain(artworks).take(PICTURES);
    let urls = pictures.map(|image| vec![super::igdb::image_url("t_screenshot_big", &image)]);
    let pictures = ctx.download_all(&urls.collect::<Vec<_>>(), false);
    let pictures: Vec<String> = pictures.into_iter().flatten().collect();
    Ok(json!({
        "summary": start(&info.summary.unwrap_or_default()), "source": "IGDB",
        "year": info.year, "genres": info.genres, "pictures": pictures,
    }))
}

/// The story of the game `name`, of the first source that knows it.
pub(crate) fn story(ctx: &Ctx, name: &str, year: Option<i64>) -> Result<Value, Fail> {
    let told = match ctx.keys.igdb {
        Some(_) => igdb(ctx, name),
        None => Err(Fail::Unavailable(IGDB)),
    };
    match told {
        Err(_) if ctx.keys.wikidata => wikipedia(ctx, name, year),
        Err(_) if ctx.keys.igdb.is_none() => Err(Fail::Unavailable(WIKIDATA)),
        told => told,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_of_the_game_and_its_year_is_taken() {
        let reply = json!({"query": {"pages": {
            "9": {"index": 1, "title": "Star Quest (series)", "description": "Video game series"},
            "1": {"index": 2, "title": "Star Quest", "description": "1998 video game"},
            "2": {"index": 3, "title": "Star Quest (2026 video game)", "description": "2026 video game remake"},
            "3": {"index": 0, "title": "Star Quest 2", "description": "2001 video game"}}}});
        let title = |year| page(&reply, "STAR QUEST", year).unwrap()["title"].clone();
        assert_eq!(title(Some(2026)), "Star Quest (2026 video game)");
        assert_eq!(title(Some(1998)), "Star Quest");
        assert_eq!(page(&reply, "Moon Race", None), None);
    }

    #[test]
    #[ignore = "asks Wikipedia"]
    fn wikipedia_knows_real_games() {
        let ctx = Ctx {
            fetch: crate::metadata::live_fetch(),
            tokens: Default::default(),
            cache: crate::host_library::CoverCache::new(std::env::temp_dir()),
            keys: super::super::identify::Keys {
                igdb: None,
                sgdb: None,
                steam_store: false,
                wikidata: true,
                order: vec![],
                unavailable: vec![],
            },
            steam_app: None,
        };
        let year = Some(2026);
        for (name, year) in [
            ("The Legend of Zelda: Ocarina of Time", year),
            ("Skate 3", None),
            ("Pokémon Legends: Z-A", None),
        ] {
            let told = story(&ctx, name, year).unwrap_or_else(|_| panic!("{name}"));
            println!("{name}: {}\n", told["summary"]);
            assert!(told["summary"].as_str().is_some_and(|text| text.len() > 80));
        }
    }

    #[test]
    fn a_long_text_ends_with_a_sentence() {
        let text = format!("One.\n\nTwo. {}", "word ".repeat(300));
        assert_eq!(start(&text), "One. Two.");
        assert_eq!(start(" Short\n text "), "Short text");
    }
}
