//! Public and owner-local controller layout routes, sharing validation and storage.
use super::{Shared, wire::WireReply};
use crate::controller_layouts::{self as store, Choice, Layout, Layouts};
use crate::feature::TrustedClient;
use anyhow::Result;
use mygs_store_contract::{ErrorCategory, codes};
use myinput::mapping::Profile;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::sync::Arc;

const TEMPLATE: &str = "keyboard-and-mouse";

#[derive(Debug, PartialEq)]
enum Operation<'a> {
    List,
    Get(&'a str),
    Set(&'a str),
    Delete(&'a str),
    Select,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pick {
    choice: Choice,
    layout_id: Option<String>,
    /// Every other choice is cleared in the same write, so this one is what every pad plays.
    #[serde(default)]
    only: bool,
}

enum Edit {
    Set(String, Box<Layout>),
    Delete(String),
    Select(Pick),
}

fn parse<'a>(method: &str, path: &'a str) -> Option<(&'a str, Option<Operation<'a>>)> {
    let path = path.strip_prefix("/mygs/v1/games/")?;
    let parts: Vec<_> = path.split('/').collect();
    let [game, "controller-layouts", rest @ ..] = parts.as_slice() else {
        return None;
    };
    let op = match (method, rest) {
        ("GET", []) => Some(Operation::List),
        ("PUT", ["active"]) => Some(Operation::Select),
        ("GET", ["active"]) => None,
        ("GET", [id]) => Some(Operation::Get(id)),
        ("PUT", [id]) => Some(Operation::Set(id)),
        ("DELETE", [id]) => Some(Operation::Delete(id)),
        _ => None,
    };
    Some((game, op))
}

pub(super) async fn api(
    shared: &Arc<Shared>,
    method: &str,
    path: &str,
    client: Option<&TrustedClient>,
    body: Option<&Value>,
) -> Option<WireReply> {
    let (game, op) = parse(method, path)?;
    let result = if client.is_none() || !super::controllers::paired(shared, client).await {
        Err(NOT_PAIRED)
    } else if body.is_some_and(|v| v.to_string().len() > super::api::MAX_BODY) {
        Err(TOO_LARGE)
    } else if let Some(op) = op {
        run(shared, game, op, body.cloned()).await
    } else {
        Err(METHOD)
    };
    Some(match result {
        Ok(value) => WireReply::json(200, &value),
        Err((status, code)) => WireReply::json(status, &refusal(status, code)),
    })
}

pub(super) async fn control(
    shared: &Arc<Shared>,
    kind: &str,
    request: &Map<String, Value>,
) -> Value {
    let game = request
        .get("game")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let id = request
        .get("layout_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let (op, body) = match kind {
        "layouts.list" => (Operation::List, None),
        "layouts.get" => (Operation::Get(id), None),
        "layouts.set" => (Operation::Set(id), request.get("layout").cloned()),
        "layouts.delete" => (Operation::Delete(id), None),
        "layouts.select" if request.contains_key("layout_id") => (
            Operation::Select,
            Some(json!({"choice": request.get("choice"), "layout_id": request.get("layout_id")})),
        ),
        "layouts.select" => return refusal(INVALID.0, INVALID.1),
        _ => return refusal(MISSING.0, MISSING.1),
    };
    match run(shared, game, op, body).await {
        Ok(mut reply) => {
            reply["ok"] = json!(true);
            reply
        }
        Err((status, code)) => refusal(status, code),
    }
}

// Every code is a store contract code; its category comes from `codes`.
type Refusal = (u16, &'static str);
const INVALID: Refusal = (400, codes::VALUE_INVALID);
const TOO_LARGE: Refusal = (413, codes::INVALID_REQUEST);
const METHOD: Refusal = (405, codes::INVALID_REQUEST);
const NOT_PAIRED: Refusal = (403, codes::DEVICE_NOT_ALLOWED);
const NO_GAME: Refusal = (404, codes::GAME_UNKNOWN);
const MISSING: Refusal = (404, codes::ITEM_UNKNOWN);
const LIMIT: Refusal = (409, codes::LAYOUT_LIMIT);
const FAILED: Refusal = (500, codes::STORAGE);

fn refusal(status: u16, code: &str) -> Value {
    let category = codes::category(code).unwrap_or(ErrorCategory::Internal);
    let message = match status {
        403 => "Pair this device to edit controller layouts",
        404 => "The game or controller layout is unavailable",
        409 => "This game has reached its controller layout limit",
        500 => "The host could not access the controller layouts",
        _ => "The controller layout request is invalid",
    };
    json!({"ok": false, "message": message, "error": {"category": category, "code": code}})
}

fn template() -> Layout {
    Layout {
        name: "Keyboard and mouse".into(),
        profile: Profile::keyboard_and_mouse(),
    }
}

fn list(data: &Layouts) -> Value {
    json!({
        "version": data.version,
        "layouts": data.layouts.iter().map(|(id, layout)| json!({"id":id,"name":layout.name})).collect::<Vec<_>>(),
        "active": data.active,
        "templates": [{"id": TEMPLATE, "name": "Keyboard and mouse"}],
    })
}

fn edit_for(op: Operation<'_>, body: Option<Value>) -> Result<Edit, Refusal> {
    match op {
        Operation::Set(id) if store::valid_id(id) => {
            let layout: Layout =
                serde_json::from_value(body.ok_or(INVALID)?).map_err(|_| INVALID)?;
            layout.validate().map_err(|_| INVALID)?;
            Ok(Edit::Set(id.into(), Box::new(layout)))
        }
        Operation::Delete(id) if store::valid_id(id) => Ok(Edit::Delete(id.into())),
        Operation::Select => {
            let body = body
                .filter(|v| v.get("layout_id").is_some())
                .ok_or(INVALID)?;
            Ok(Edit::Select(
                serde_json::from_value(body).map_err(|_| INVALID)?,
            ))
        }
        _ => Err(INVALID),
    }
}

fn change(data: &mut Layouts, edit: Edit) -> Result<(), Refusal> {
    match edit {
        Edit::Set(id, layout) => {
            if data.layouts.len() >= store::MAX_LAYOUTS && !data.layouts.contains_key(&id) {
                return Err(LIMIT);
            }
            data.layouts.insert(id, *layout);
        }
        Edit::Delete(id) => data.delete(&id),
        Edit::Select(pick) => {
            if pick
                .layout_id
                .as_ref()
                .is_some_and(|id| !data.layouts.contains_key(id))
            {
                return Err(MISSING);
            }
            if pick.only {
                data.active.clear();
            }
            if let Some(id) = pick.layout_id {
                data.active.insert(pick.choice, id);
            } else {
                data.active.remove(&pick.choice);
            }
        }
    }
    Ok(())
}

async fn run(
    shared: &Arc<Shared>,
    game: &str,
    op: Operation<'_>,
    body: Option<Value>,
) -> Result<Value, Refusal> {
    if !crate::launch_resolver::valid_game_id(game) {
        return Err(INVALID);
    }
    shared.library.ensure_loaded().await;
    if !shared
        .library
        .0
        .lock()
        .await
        .games()
        .iter()
        .any(|g| g.id == game)
    {
        return Err(NO_GAME);
    }
    let data = mygs_library::layout::data(&shared.options.library.data_home);
    let game = game.to_owned();
    match op {
        Operation::List | Operation::Get(_) => {
            if op == Operation::Get(TEMPLATE) {
                return Ok(json!({"id":TEMPLATE,"layout":template(),"template":true}));
            }
            let layouts = super::blocking(move || store::read(&data, &game))
                .await
                .map_err(|error| failed("layout read", &error))?;
            match op {
                Operation::Get(id) => layouts
                    .layouts
                    .get(id)
                    .map(|layout| json!({"id":id,"layout":layout}))
                    .ok_or(MISSING),
                _ => Ok(list(&layouts)),
            }
        }
        _ => {
            let edit = edit_for(op, body)?;
            let game_id = game.clone();
            // Order durable changes and worker messages together.
            let _one = shared.retype_lock.lock().await;
            let layouts = super::blocking(move || {
                let mut refusal = None;
                let result = store::update(&data, &game_id, |state| match change(state, edit) {
                    Ok(()) => Ok(()),
                    Err(code) => {
                        refusal = Some(code);
                        anyhow::bail!("layout edit refused");
                    }
                });
                result.map_err(|e| refusal.unwrap_or_else(|| failed("layout write", &e)))
            })
            .await?;
            let live = if shared.hosting.view().state == super::supervise::State::Ready {
                let request = json!({"op":"controller-layouts","game":game,"layouts":layouts.active_profiles()});
                match super::supervise::management(
                    &shared.paths.management,
                    &request,
                    shared.options.timing.management_timeout,
                )
                .await
                {
                    Ok(reply) if reply["ok"] == true => "applied",
                    Ok(reply) if reply["error"] == "not_running" => "inactive",
                    Ok(_) => "failed",
                    Err(error) => {
                        failed("live layout update", &error);
                        "failed"
                    }
                }
            } else {
                "inactive"
            };
            let mut reply = list(&layouts);
            reply["live"] = json!(live);
            Ok(reply)
        }
    }
}

fn failed(operation: &str, error: &anyhow::Error) -> Refusal {
    mygs_library::log::line(
        "host",
        &format!(
            "{operation}: {}",
            mygs_library::log::redact(&format!("{error:#}"))
        ),
    );
    FAILED
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controller_layouts_routes_parse_and_edit_one_game() {
        let game = "a".repeat(64);
        let path = format!("/mygs/v1/games/{game}/controller-layouts");
        assert_eq!(
            parse("GET", &path),
            Some((game.as_str(), Some(Operation::List)))
        );
        assert_eq!(
            parse("PUT", &format!("{path}/active")).unwrap().1,
            Some(Operation::Select)
        );
        assert_eq!(
            parse("DELETE", &format!("{path}/my-layout")).unwrap().1,
            Some(Operation::Delete("my-layout"))
        );
        assert_eq!(parse("POST", &path).unwrap().1, None);
        assert_eq!(
            edit_for(Operation::Select, Some(json!({"choice":"steam"}))).err(),
            Some(INVALID),
        );
        let mut data = Layouts::default();
        let select = || {
            edit_for(
                Operation::Select,
                Some(json!({"choice":"steam","layout_id":"my-layout"})),
            )
            .unwrap()
        };
        assert_eq!(change(&mut data, select()), Err(MISSING));
        change(
            &mut data,
            edit_for(Operation::Set("my-layout"), Some(json!(template()))).unwrap(),
        )
        .unwrap();
        change(&mut data, select()).unwrap();
        assert_eq!(list(&data)["active"]["steam"], "my-layout");
        let mut every = data.clone();
        change(
            &mut every,
            edit_for(
                Operation::Select,
                Some(json!({"choice":"default","layout_id":"my-layout","only":true})),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(list(&every)["active"], json!({"default": "my-layout"}));
        // A refused pick leaves every choice as it was.
        assert_eq!(
            change(
                &mut every,
                edit_for(
                    Operation::Select,
                    Some(json!({"choice":"default","layout_id":"gone","only":true})),
                )
                .unwrap(),
            ),
            Err(MISSING)
        );
        assert_eq!(list(&every)["active"], json!({"default": "my-layout"}));
        change(&mut data, Edit::Delete("my-layout".into())).unwrap();
        assert!(data.active.is_empty());
    }

    #[test]
    fn controller_layouts_refusals_use_contract_codes_and_categories() {
        for (status, code) in [
            INVALID, TOO_LARGE, METHOD, NOT_PAIRED, NO_GAME, MISSING, LIMIT, FAILED,
        ] {
            let category = codes::category(code).unwrap();
            assert_eq!(
                refusal(status, code)["error"],
                json!({"category": category, "code": code})
            );
        }
        assert_eq!(refusal(LIMIT.0, LIMIT.1)["error"]["category"], "conflict");
        assert_eq!(refusal(FAILED.0, FAILED.1)["error"]["category"], "storage");
    }
}
