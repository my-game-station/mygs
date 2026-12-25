//! `identity.*` control ops (Identify): search the game
//! information sources by name, list the images they offer, and set a game's match, title
//! and art by hand. Only on `control.sock` (this host's own app); a key is never part of a
//! reply or a log line.
use super::Shared;
use crate::host_library::{CoverCache, IdentityParts};
use crate::metadata::identify::{self, Ctx, Fail};
use crate::metadata::identity::{ArtIds, Logo};
use crate::metadata::{self, IGDB, Keyring, STEAM_STORE, SecretService};
use mygs_store_contract::{ErrorCategory, StoreError, codes};
use serde_json::{Map, Value, json};
use std::sync::Arc;

type Outcome<T> = Result<T, StoreError>;

fn error(category: ErrorCategory, code: &'static str, message: &str) -> StoreError {
    StoreError::new(category, code, message)
}

fn refused(message: &str) -> StoreError {
    error(ErrorCategory::Unsupported, codes::UNSUPPORTED, message)
}

fn invalid() -> StoreError {
    refused("This request is not valid.")
}

impl From<Fail> for StoreError {
    fn from(fail: Fail) -> Self {
        match fail {
            Fail::Unavailable("keyring") => error(
                ErrorCategory::Account,
                codes::KEYRING_LOCKED,
                "The desktop keyring is not available.",
            ),
            Fail::Unavailable(_) => error(
                ErrorCategory::Account,
                codes::SIGNIN_REQUIRED,
                "Set up this source in Settings first.",
            ),
            Fail::Connection => error(
                ErrorCategory::Temporary,
                codes::CONNECTION_REQUIRED,
                "The source did not answer.",
            ),
            Fail::RateLimited => error(
                ErrorCategory::Temporary,
                codes::RATE_LIMITED,
                "The source asked to wait. Try again later.",
            ),
            Fail::NotFound => error(
                ErrorCategory::Internal,
                codes::GAME_UNKNOWN,
                "The source has no such game.",
            ),
            Fail::Gone => error(
                ErrorCategory::Conflict,
                codes::CONFLICT,
                "That image is not available any more. Choose another.",
            ),
            Fail::Invalid(message) => refused(message),
        }
    }
}

/// An optional text field: absent or null is `None`; anything but a string is refused.
fn text(request: &Map<String, Value>, name: &str) -> Outcome<Option<String>> {
    match request.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        // A numeric source id is as good as its text.
        Some(Value::Number(number)) if name == "id" => Ok(Some(number.to_string())),
        Some(_) => Err(invalid()),
    }
}

fn required(request: &Map<String, Value>, name: &str) -> Outcome<String> {
    text(request, name)?
        .filter(|text| !text.is_empty())
        .ok_or_else(invalid)
}

/// An art store id: 64 lower-case hex digits.
fn art_id(request: &Map<String, Value>, name: &str) -> Outcome<Option<String>> {
    text(request, name)?
        .map(|id| {
            (id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
                .then_some(id)
                .ok_or_else(|| {
                    error(
                        ErrorCategory::Internal,
                        codes::STORE_ID_INVALID,
                        "This image id is not valid.",
                    )
                })
        })
        .transpose()
}

/// `logo`: absent `None` (chosen automatically), null `Some(None)` (No logo), or an art
/// store id.
fn logo(request: &Map<String, Value>) -> Outcome<identify::LogoNamed> {
    match request.get("logo") {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(_) => Ok(Some(art_id(request, "logo")?)),
    }
}

fn game_required() -> StoreError {
    error(
        ErrorCategory::Internal,
        codes::GAME_REQUIRED,
        "Name the game to change.",
    )
}

/// A refused image file (`CoverCache::import`): `storage` or `unsupported`.
fn import_refused((code, message): (&'static str, &'static str)) -> StoreError {
    match code {
        "storage" => error(ErrorCategory::Storage, codes::STORAGE, message),
        _ => refused(message),
    }
}

/// The owner's title: trimmed, 1 to 200 characters, no control characters.
fn title(request: &Map<String, Value>) -> Outcome<Option<String>> {
    text(request, "name")?
        .map(|name| {
            let name = name.trim().to_owned();
            (!name.is_empty() && name.chars().count() <= 200 && !name.chars().any(char::is_control))
                .then_some(name)
                .ok_or_else(|| refused("Enter a title of up to 200 characters."))
        })
        .transpose()
}

/// The source of a result: one that can name a game.
fn source(request: &Map<String, Value>) -> Outcome<&'static str> {
    match required(request, "source")?.as_str() {
        IGDB => Ok(IGDB),
        STEAM_STORE => Ok(STEAM_STORE),
        _ => Err(refused("Choose a source from the results.")),
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn storage(error: std::io::Error) -> StoreError {
    mygs_library::log::line("host", &format!("myhost: game identity: {error}"));
    self::error(
        ErrorCategory::Storage,
        codes::STORAGE,
        "The game's identity could not be saved.",
    )
}

/// The game `gameId` names in this host's library.
async fn game(
    shared: &Arc<Shared>,
    request: &Map<String, Value>,
) -> Outcome<Option<IdentityParts>> {
    let Some(id) = text(request, "gameId")? else {
        return Ok(None);
    };
    shared.library.ensure_loaded().await;
    let parts = shared.library.0.lock().await.identity_parts(&id);
    parts.map(Some).ok_or_else(|| {
        error(
            ErrorCategory::Internal,
            codes::GAME_UNKNOWN,
            "This game is not in this host's library.",
        )
    })
}

pub async fn handle(shared: &Arc<Shared>, kind: &str, request: &Map<String, Value>) -> Value {
    match run(shared, &SecretService, kind, request).await {
        Ok(reply) => reply,
        Err(error) => super::errors::typed_reply(&error, &error.message, None),
    }
}

/// The lookup context: switches and keys read now, the real fetch.
async fn lookup(
    shared: &Arc<Shared>,
    keyring: &dyn Keyring,
    cache: std::path::PathBuf,
    target: Option<&IdentityParts>,
) -> Ctx {
    Ctx {
        steam_app: target.and_then(|target| target.steam_app),
        keys: identify::load_keys(shared.metadata.settings_path(), keyring).await,
        fetch: metadata::live_fetch(),
        tokens: shared.metadata.tokens(),
        cache: CoverCache::new(cache),
    }
}

fn arts(list: &[identify::Art]) -> Value {
    list.iter()
        .map(|art| json!({"art": art.id, "source": art.source}))
        .collect()
}

async fn run(
    shared: &Arc<Shared>,
    keyring: &dyn Keyring,
    kind: &str,
    request: &Map<String, Value>,
) -> Outcome<Value> {
    if !matches!(
        kind,
        "identity.search" | "identity.about" | "identity.art" | "identity.set" | "identity.edit"
    ) {
        return Ok(super::control::fail("unknown-request"));
    }
    if request.get("hostId").is_some_and(|host| host != "local") {
        return Err(refused("Identify a game on its own host."));
    }
    let target = game(shared, request).await?;
    let cache = shared.options.library.cover_cache();
    match kind {
        "identity.search" => {
            let query = required(request, "query")?.trim().to_owned();
            if query.is_empty() || query.chars().count() > 200 {
                return Err(refused("Enter a name of up to 200 characters."));
            }
            let ctx = lookup(shared, keyring, cache, target.as_ref()).await;
            let found = super::blocking(move || identify::search(&ctx, &query)).await;
            Ok(json!({
                "ok": true,
                "results": found.results,
                "sources": found.sources,
                "unavailable": found.unavailable.iter()
                    .map(|(source, code)| json!({"source": source, "code": code}))
                    .collect::<Vec<_>>(),
            }))
        }
        // A game of the Store, which this host's library need not have.
        "identity.about" => {
            let name = required(request, "name")?.trim().to_owned();
            if name.is_empty() || name.chars().count() > 200 {
                return Err(refused("Enter a name of up to 200 characters."));
            }
            let year = request.get("year").and_then(Value::as_i64);
            let ctx = lookup(shared, keyring, cache, None).await;
            let mut told =
                super::blocking(move || crate::metadata::story::story(&ctx, &name, year)).await?;
            told["ok"] = json!(true);
            Ok(told)
        }
        "identity.art" => {
            let record = target.as_ref().and_then(|t| t.store.get(&t.game_id));
            let named = match (text(request, "source")?, text(request, "id")?) {
                (Some(_), Some(id)) => Some((source(request)?, id)),
                (None, None) if target.is_some() => record
                    .as_ref()
                    .filter(|r| !r.miss)
                    .and_then(|r| Some((r.source.as_str(), r.game?.to_string())))
                    .and_then(|(source, id)| match source {
                        IGDB => Some((IGDB, id)),
                        STEAM_STORE => Some((STEAM_STORE, id)),
                        _ => None,
                    }),
                _ => return Err(invalid()),
            };
            // `None`: no candidate was named. Else whether it is the record's own match.
            let own = text(request, "source")?
                .and(named.as_ref())
                .map(|(source, id)| {
                    record.as_ref().is_some_and(|r| {
                        !r.miss
                            && r.source == *source
                            && r.game.map(|g| g.to_string()).as_ref() == Some(id)
                    })
                });
            let lists = match named {
                Some((source, id)) => {
                    let ctx = lookup(shared, keyring, cache, target.as_ref()).await;
                    super::blocking(move || identify::art(&ctx, source, &id)).await?
                }
                None => Default::default(),
            };
            // The owner's choice counts for the game's own match, not for another candidate.
            let own = own.is_none_or(|own| own);
            let (chosen, chosen_logo) = record.map(|r| (r.chosen, r.logo)).unwrap_or_default();
            Ok(json!({
                "ok": true,
                "covers": arts(&lists.covers),
                "backgrounds": arts(&lists.backgrounds),
                "logos": arts(&lists.logos),
                "selected": {
                    "cover": identify::selected(chosen.cover, own, &lists.covers),
                    "background": identify::selected(chosen.background, own, &lists.backgrounds),
                    "logo": identify::selected_logo(chosen_logo, own, &lists.logos),
                },
            }))
        }
        "identity.set" => {
            let target = target.ok_or_else(game_required)?;
            let source = source(request)?;
            let id = required(request, "id")?;
            let (name, cover, background, logo) = (
                title(request)?,
                art_id(request, "cover")?,
                art_id(request, "background")?,
                logo(request)?,
            );
            let ctx = lookup(shared, keyring, cache, Some(&target)).await;
            let (store, game_id) = (target.store.clone(), target.game_id.clone());
            let record = super::blocking(move || {
                let record = identify::manual_from_source(
                    &ctx,
                    source,
                    &id,
                    name,
                    cover,
                    background,
                    logo,
                    now(),
                )?;
                store.put(&game_id, record.clone()).map_err(storage)?;
                Ok::<_, StoreError>(record)
            })
            .await?;
            Ok(changed(shared, &target, &record.chosen, record.logo.as_ref(), false).await)
        }
        _ => {
            let target = target.ok_or_else(game_required)?;
            if request.get("reset") == Some(&Value::Bool(true)) {
                let (store, game_id) = (target.store.clone(), target.game_id.clone());
                super::blocking(move || store.forget(&game_id))
                    .await
                    .map_err(storage)?;
                return Ok(changed(shared, &target, &ArtIds::default(), None, true).await);
            }
            let name = title(request)?;
            let pick = |kind: &str| -> Outcome<(Option<String>, Option<std::path::PathBuf>)> {
                let id = art_id(request, kind)?;
                let file = text(request, &format!("{kind}_file"))?.map(std::path::PathBuf::from);
                (id.is_none() || file.is_none())
                    .then_some((id, file))
                    .ok_or_else(invalid)
            };
            let (cover, cover_file) = pick("cover")?;
            let (background, background_file) = pick("background")?;
            let logo = logo(request)?;
            let logo_file = text(request, "logo_file")?.map(std::path::PathBuf::from);
            if logo.is_some() && logo_file.is_some() {
                return Err(invalid());
            }
            if name.is_none()
                && cover.is_none()
                && background.is_none()
                && logo.is_none()
                && cover_file.is_none()
                && background_file.is_none()
                && logo_file.is_none()
            {
                return Err(invalid());
            }
            let store = target.store.clone();
            let game_id = target.game_id.clone();
            // The sources are asked only for an image named by id.
            let ctx = if cover.is_some() || background.is_some() || matches!(logo, Some(Some(_))) {
                Some(lookup(shared, keyring, cache.clone(), Some(&target)).await)
            } else {
                None
            };
            let record = super::blocking(move || {
                let cache = CoverCache::new(cache);
                let import = |file: Option<std::path::PathBuf>| {
                    file.map(|file| cache.import(&file).map_err(import_refused))
                        .transpose()
                };
                let (cover, background, logo) = match &ctx {
                    Some(ctx) => identify::chosen(
                        ctx,
                        store.get(&game_id).as_ref(),
                        cover,
                        background,
                        logo,
                    )?,
                    // Only No logo can be named without the sources.
                    None => (None, None, logo.map(|_| Logo::NoLogo)),
                };
                let cover = import(cover_file)?.or(cover);
                let background = import(background_file)?.or(background);
                let logo = logo_file
                    .map(|file| cache.import_logo(&file).map_err(import_refused))
                    .transpose()?
                    .map(Logo::Art)
                    .or(logo);
                // Read and written under the store's lock: a background result arriving
                // meanwhile neither replaces this record nor is lost into it.
                let record = store
                    .change(&game_id, |current| {
                        identify::edited(current, name, cover, background, logo, now())
                    })
                    .map_err(storage)?;
                Ok::<_, StoreError>(record)
            })
            .await?;
            Ok(changed(shared, &target, &record.chosen, record.logo.as_ref(), false).await)
        }
    }
}

/// After a change: the library revision moves and the game's art is announced, so every app
/// reads the library and the images again. After a reset the background pass matches the
/// game again.
async fn changed(
    shared: &Arc<Shared>,
    target: &IdentityParts,
    chosen: &ArtIds,
    logo: Option<&Logo>,
    reset: bool,
) -> Value {
    target.changes.library_changed();
    target
        .changes
        .art_ready(&target.library_id, ["cover", "background", "logo"].into());
    if reset {
        shared.library.request_pass().await;
    }
    json!({
        "ok": true,
        "gameId": target.game_id,
        "selected": {
            "cover": chosen.cover,
            "background": chosen.background,
            "logo": logo.and_then(Logo::art),
        },
    })
}
