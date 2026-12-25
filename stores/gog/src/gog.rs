//! GOG's web API. Requests go through `Web`; production uses curl with the request in its
//! config on stdin, so tokens and codes never reach a command line.
use mygs_store_contract::{Artwork, ErrorCategory, StoreError, StoreResult, codes};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// GOG Galaxy's public client, which gogdl's auth file is keyed by.
pub const CLIENT_ID: &str = "46899977096215655";
const CLIENT_SECRET: &str = "9d85c43b1482497dbbce61f6e4aa173a433796eeae2ca8c5f6129f2dc4de46d9";
const REDIRECT: &str = "https://embed.gog.com/on_login_success?origin=client";
pub const FINISH_PREFIX: &str = "https://embed.gog.com/on_login_success";

/// One HTTPS GET. Injected so tests never reach the network.
pub trait Web: Send + Sync {
    /// The HTTP status and the JSON body (`Null` when the body is not JSON). `Err` (a
    /// redacted cause) when GOG could not be reached.
    fn get(&self, url: &str, bearer: Option<&str>, seconds: u32) -> Result<(u16, Value), String>;
}

/// The `Web` of a running host: curl, its request on stdin.
pub struct Curl {
    pub program: PathBuf,
}

impl Default for Curl {
    fn default() -> Self {
        Self {
            program: "curl".into(),
        }
    }
}

fn quoted(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// The body's JSON, else `Null`. GOG's file lists come as bare zlib data.
fn json_body(body: &[u8]) -> Value {
    const LIMIT: u64 = 256 * 1024 * 1024;
    if body.first() == Some(&0x78) {
        let plain = flate2::read::ZlibDecoder::new(body).take(LIMIT);
        return serde_json::from_reader(std::io::BufReader::new(plain)).unwrap_or(Value::Null);
    }
    serde_json::from_slice(body).unwrap_or(Value::Null)
}

impl Web for Curl {
    fn get(&self, url: &str, bearer: Option<&str>, seconds: u32) -> Result<(u16, Value), String> {
        let mut config = format!("url = \"{}\"\n", quoted(url));
        if let Some(token) = bearer {
            config += &format!("header = \"Authorization: Bearer {}\"\n", quoted(token));
        }
        let mut child = Command::new(&self.program)
            .args(["--silent", "--show-error", "--proto", "=https"])
            .args(["--max-time", &seconds.to_string()])
            .args(["--write-out", "\n%{http_code}", "--config", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("curl could not start: {e}"))?;
        // Dropping stdin after the write closes it; wait_with_output drains stdout.
        let written = child
            .stdin
            .take()
            .ok_or("curl stdin")?
            .write_all(config.as_bytes());
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        written.map_err(|e| e.to_string())?;
        let end = out.stdout.iter().rposition(|b| *b == b'\n');
        let (body, status) = out.stdout.split_at(end.ok_or("curl gave no status")?);
        match String::from_utf8_lossy(status).trim().parse::<u16>() {
            Ok(0) | Err(_) => Err(format!("curl status {}", out.status)),
            Ok(status) => Ok((status, json_body(body))),
        }
    }
}

pub(crate) fn error(code: &'static str, message: &str) -> StoreError {
    let category = codes::category(code).unwrap_or(ErrorCategory::Internal);
    StoreError::new(category, code, message)
}

fn offline(cause: String) -> StoreError {
    error(codes::CONNECTION_REQUIRED, "GOG could not be reached").with_detail(cause)
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub fn login_url() -> String {
    format!(
        "https://auth.gog.com/auth?client_id={CLIENT_ID}&redirect_uri={}&response_type=code&layout=galaxy",
        encode(REDIRECT)
    )
}

/// The authorization code in the address the sign-in page finished at.
pub(crate) fn code_from(finish: &str) -> Option<String> {
    let query = finish.strip_prefix(FINISH_PREFIX)?.split_once('?')?.1;
    query
        .split('&')
        .find_map(|pair| pair.strip_prefix("code="))
        .filter(|code| {
            !code.is_empty()
                && code
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.~".contains(&b))
        })
        .map(str::to_owned)
}

/// A GET with the account's token that must succeed.
fn get(web: &dyn Web, url: &str, bearer: &str) -> StoreResult<Value> {
    match web.get(url, Some(bearer), 15).map_err(offline)? {
        (200..=299, body) => Ok(body),
        (401 | 403, _) => Err(error(codes::SIGNIN_REQUIRED, "Sign in to GOG again")),
        (429, _) => Err(error(codes::RATE_LIMITED, "GOG asks to wait a moment")),
        (status, _) => Err(
            error(codes::CONNECTION_REQUIRED, "GOG could not be reached")
                .with_detail(format!("GOG answered {status}")),
        ),
    }
}

fn token(web: &dyn Web, grant: &str, rejected: StoreError) -> StoreResult<Value> {
    let url = format!(
        "https://auth.gog.com/token?client_id={CLIENT_ID}&client_secret={CLIENT_SECRET}&{grant}"
    );
    match web.get(&url, None, 15).map_err(offline)? {
        (200..=299, body)
            if body["access_token"].is_string() && body["refresh_token"].is_string() =>
        {
            Ok(body)
        }
        (400 | 401 | 403, _) => Err(rejected),
        (status, _) => Err(
            error(codes::CONNECTION_REQUIRED, "GOG could not be reached")
                .with_detail(format!("GOG token answered {status}")),
        ),
    }
}

/// Exchanges the sign-in page's code for tokens.
pub(crate) fn exchange(web: &dyn Web, code: &str) -> StoreResult<Value> {
    let grant = format!(
        "grant_type=authorization_code&code={}&redirect_uri={}",
        encode(code),
        encode(REDIRECT)
    );
    let rejected = error(
        codes::SIGNIN_REJECTED,
        "GOG did not accept this sign in. Sign in again",
    );
    token(web, &grant, rejected)
}

/// New tokens for a refresh token. A refusal means the session is over.
pub(crate) fn refresh(web: &dyn Web, refresh_token: &str) -> StoreResult<Value> {
    let grant = format!(
        "grant_type=refresh_token&refresh_token={}",
        encode(refresh_token)
    );
    token(
        web,
        &grant,
        error(codes::SIGNIN_REQUIRED, "Sign in to GOG again"),
    )
}

/// The account's name and user id.
pub(crate) fn user(web: &dyn Web, access: &str) -> StoreResult<(String, String)> {
    let body = get(web, "https://embed.gog.com/userData.json", access)?;
    let id = body["userId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| {
            error(
                codes::SIGNIN_REJECTED,
                "GOG sign in did not finish. Sign in again",
            )
        })?;
    let name = body["username"].as_str().unwrap_or("GOG");
    Ok((
        name.chars().filter(|c| !c.is_control()).take(128).collect(),
        id.into(),
    ))
}

/// One owned game MyGS can run, as cached in `library.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Owned {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub linux: bool,
    #[serde(default)]
    pub windows: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub art: Option<Artwork>,
}

/// One page of `getFilteredProducts`: its games with a Linux or Windows build, and the page
/// count.
pub(crate) fn products(body: &Value) -> (Vec<Owned>, u64) {
    let games = body["products"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let id = match &p["id"] {
                Value::Number(n) => n.to_string(),
                Value::String(s) => s.clone(),
                _ => return None,
            };
            let (linux, windows) = (
                p["worksOn"]["Linux"] == true,
                p["worksOn"]["Windows"] == true,
            );
            let title = p["title"].as_str().unwrap_or("").trim();
            (crate::valid_id(&id) && !title.is_empty() && (linux || windows)).then(|| Owned {
                id,
                title: title.into(),
                linux,
                windows,
                art: None,
            })
        })
        .collect();
    (games, body["totalPages"].as_u64().unwrap_or(1))
}

/// The owned games MyGS can run, from every page.
pub(crate) fn owned(web: &dyn Web, access: &str) -> StoreResult<Vec<Owned>> {
    let mut games = Vec::new();
    for page in 1..=100 {
        let url =
            format!("https://embed.gog.com/account/getFilteredProducts?mediaType=1&page={page}");
        let (found, pages) = products(&get(web, &url, access)?);
        games.extend(found);
        if page >= pages {
            break;
        }
    }
    Ok(games)
}

/// Art from GOG's public games API reply: box art, Galaxy background else store background,
/// icon and logo; HTTPS links only.
pub(crate) fn art_of(body: &Value) -> Artwork {
    let link = |names: &[&str]| {
        names.iter().find_map(|name| {
            body["_links"][name]["href"]
                .as_str()
                .filter(|url| url.starts_with("https://"))
                .map(str::to_owned)
        })
    };
    Artwork {
        cover: link(&["boxArtImage"]),
        hero: link(&["galaxyBackgroundImage", "backgroundImage"]),
        icon: link(&["icon"]),
        logo: link(&["logo"]),
    }
}

/// A game's art, asked with no token. `None` when GOG could not answer, so the next sync
/// asks again.
pub(crate) fn artwork(web: &dyn Web, id: &str) -> Option<Artwork> {
    let (status, body) = web
        .get(&format!("https://api.gog.com/v2/games/{id}"), None, 15)
        .ok()?;
    match status {
        200..=299 => Some(art_of(&body)),
        404 => Some(Artwork::default()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_is_read_only_from_the_finish_address() {
        let ok = "https://embed.gog.com/on_login_success?origin=client&code=ab-C_9";
        assert_eq!(code_from(ok).as_deref(), Some("ab-C_9"));
        assert_eq!(
            code_from("https://evil.example/on_login_success?code=x"),
            None
        );
        assert_eq!(
            code_from("https://embed.gog.com/on_login_success?origin=client"),
            None
        );
        assert_eq!(
            code_from("https://embed.gog.com/on_login_success?code=a%22b"),
            None
        );
    }

    #[test]
    fn a_packed_list_is_read_like_a_plain_one() {
        let plain = br#"{"depot": 1}"#;
        let mut packed = flate2::write::ZlibEncoder::new(vec![], Default::default());
        packed.write_all(plain).unwrap();
        let packed = packed.finish().unwrap();
        assert_eq!(json_body(plain)["depot"], 1);
        assert_eq!(json_body(&packed)["depot"], 1);
        assert!(json_body(&packed[..packed.len() / 2]).is_null());
        assert!(json_body(b"").is_null());
    }

    #[test]
    fn the_login_page_returns_to_the_finish_prefix() {
        assert!(
            login_url().contains("redirect_uri=https%3A%2F%2Fembed.gog.com%2Fon_login_success")
        );
    }

    #[test]
    fn product_pages_keep_runnable_games_only() {
        let body: Value =
            serde_json::from_str(include_str!("../tests/fixtures/products-1.json")).unwrap();
        let (games, pages) = products(&body);
        assert_eq!(pages, 2);
        assert_eq!(
            games
                .iter()
                .map(|g| (g.id.as_str(), g.linux, g.windows))
                .collect::<Vec<_>>(),
            [("1000000001", true, true), ("1000000002", false, true)]
        );
        let body: Value =
            serde_json::from_str(include_str!("../tests/fixtures/products-2.json")).unwrap();
        assert!(products(&body).0.is_empty(), "a Mac-only game is left out");
    }

    #[test]
    fn art_prefers_the_galaxy_background_and_https() {
        let body: Value =
            serde_json::from_str(include_str!("../tests/fixtures/games-1000000001.json")).unwrap();
        let art = art_of(&body);
        assert!(art.cover.unwrap().ends_with("box.jpg"));
        assert!(art.hero.unwrap().ends_with("galaxy.jpg"));
        assert!(art.logo.is_none(), "an http link is refused");
        let body: Value =
            serde_json::from_str(include_str!("../tests/fixtures/games-1000000002.json")).unwrap();
        assert!(art_of(&body).hero.unwrap().ends_with("background.jpg"));
    }
}
