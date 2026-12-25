//! Source order is a draft while the controller holds a row. B cancels,
//! A writes the order only when it changed.
use super::*;
use crate::i18n::{tr, tr_with};

#[derive(Clone, Default, Debug)]
pub struct Order {
    pub picked: Option<String>,
    before: Vec<Value>,
}

impl Pages {
    pub fn pick_source(&mut self, id: &str) -> bool {
        let rows = self.sources();
        if rows.len() < 2 || !rows.iter().any(|s| s["id"] == id) {
            return false;
        }
        self.order = Order {
            picked: Some(id.into()),
            before: rows,
        };
        true
    }
    pub fn move_source(&mut self, delta: isize) {
        let Some(id) = self.order.picked.as_ref() else {
            return;
        };
        let Some(sources) = self
            .metadata
            .as_mut()
            .and_then(|m| m["sources"].as_array_mut())
        else {
            return;
        };
        let Some(i) = sources.iter().position(|s| s["id"] == *id) else {
            return;
        };
        if let Some(to) = i.checked_add_signed(delta).filter(|to| *to < sources.len()) {
            sources.swap(i, to);
        }
    }
    pub fn drop_source(&mut self, save: bool) -> Vec<Request> {
        let order = std::mem::take(&mut self.order);
        let Some(id) = order.picked else {
            return vec![];
        };
        if !save {
            if let Some(m) = &mut self.metadata {
                m["sources"] = Value::Array(order.before);
            }
            return vec![];
        }
        let ids = |rows: &[Value]| rows.iter().map(|r| text(&r["id"])).collect::<Vec<_>>();
        let next = ids(&self.sources());
        if next == ids(&order.before) {
            return vec![];
        }
        vec![request(
            "metadata.set_order",
            json!({"order":next}),
            Then::Acted(format!("src:on:{id}"), "Game information"),
        )]
    }

    pub fn visible_blocks(&self, category: &str) -> Vec<Block> {
        let mut blocks = self.blocks(category);
        if category == "Extensions" {
            return self.extension_view(blocks);
        }
        if category != "Game information" {
            return blocks;
        }
        let has = |b: &Block, key: &str| b.lines.iter().any(|l| l.key.starts_with(key));
        if self.advanced_sources {
            blocks.retain(|b| !has(b, "src:on:") && !has(b, "src:up:"));
            for block in &mut blocks {
                if let Some(id) = block
                    .lines
                    .iter()
                    .find_map(|l| l.key.strip_prefix("src:test:"))
                    .map(str::to_owned)
                {
                    let locked = self
                        .metadata
                        .as_ref()
                        .is_some_and(|m| m["keyring"] == "unavailable");
                    let missing = block
                        .lines
                        .iter()
                        .any(|l| l.kind == Kind::Secret && l.value == NOT_SET);
                    let any = block
                        .lines
                        .iter()
                        .any(|l| l.kind == Kind::Secret && l.value != NOT_SET);
                    block
                        .lines
                        .retain(|l| any && l.key.starts_with("src:test:"));
                    for test in &mut block.lines {
                        test.enabled = !missing && !locked;
                    }
                    let action = |key: &str, words: &str, end: &str| {
                        let mut row = line(format!("src:{key}:{id}"), words, end, Kind::Action);
                        row.enabled = !locked;
                        row
                    };
                    if any {
                        block
                            .lines
                            .insert(0, action("clear", tr("Remove keys"), ""));
                    }
                    let words = if any {
                        tr("Replace keys")
                    } else {
                        tr("Add keys")
                    };
                    block.lines.insert(0, action("replace", words, "›"));
                }
            }
        } else {
            let advanced = blocks
                .iter()
                .flat_map(|b| &b.lines)
                .any(|l| l.key.starts_with("src:test:"));
            blocks.retain(|b| has(b, "src:on:") || b.title.is_empty());
            if advanced && let Some(block) = blocks.iter_mut().find(|b| has(b, "src:on:")) {
                block.lines.push(line(
                    "src:advanced".into(),
                    tr("Advanced"),
                    "›",
                    Kind::Action,
                ));
            }
        }
        blocks
    }
    pub fn connect_source(&self, key: &str) -> Option<Value> {
        let line = key.strip_prefix("settings:page:")?;
        let id = line
            .strip_prefix("src:on:")
            .or_else(|| line.strip_prefix("src:replace:"))?;
        let source = self.sources().into_iter().find(|s| s["id"] == id)?;
        (line.starts_with("src:replace:")
            || (source["needs_key"] == true
                && source["enabled"] != true
                && items(source.get("keys")).iter().any(|k| k["set"] != true)))
        .then_some(source)
    }
}
#[test]
fn a_source_without_keys_offers_only_to_add_them() {
    let words = |set: bool| {
        let source = json!({"id": "a", "name": "A", "needs_key": true, "keys": [{"set": set}]});
        let pages = Pages {
            metadata: Some(json!({"keyring": "ok", "sources": [source]})),
            advanced_sources: true,
            ..Default::default()
        };
        let blocks = pages.visible_blocks("Game information");
        let lines = blocks.into_iter().flat_map(|b| b.lines);
        lines.map(|l| l.label).collect::<Vec<_>>()
    };
    assert_eq!(words(false), ["Add keys"]);
    assert_eq!(words(true), ["Replace keys", "Remove keys", "Test"]);
}
#[test]
fn moving_clamps_keeps_focus_identity_and_saves_only_changes() {
    let mut p = Pages {
        metadata: Some(json!({"sources":[{"id":"a"},{"id":"b"},{"id":"c"}]})),
        ..Default::default()
    };
    assert!(p.pick_source("b"));
    p.move_source(-1);
    p.move_source(-1);
    assert_eq!(p.sources()[0]["id"], "b");
    assert!(p.drop_source(false).is_empty());
    assert_eq!(p.sources()[0]["id"], "a");
    assert!(p.pick_source("b"));
    assert!(p.drop_source(true).is_empty());
    assert!(p.pick_source("b"));
    p.move_source(1);
    let r = p.drop_source(true);
    assert_eq!(r[0].op, "metadata.set_order");
    assert_eq!(r[0].payload["order"], json!(["a", "c", "b"]));
}
impl Order {
    pub fn start_index(&self, id: &str) -> Option<usize> {
        self.before.iter().position(|s| s["id"] == id)
    }
}
impl Pages {
    /// Information is being found now, as `pass_line` says.
    pub fn passing(&self) -> bool {
        self.metadata
            .as_ref()
            .is_some_and(|m| m["pass"]["running"] == true)
    }
    pub fn pass_line(&self) -> Option<String> {
        let m = self.metadata.as_ref()?;
        let pass = m.get("pass")?;
        if self.advanced_sources {
            return None;
        }
        if pass["running"] == true {
            return Some(if pass["total"].as_u64().unwrap_or(0) == 0 {
                tr("Finding information").into()
            } else {
                tr_with(
                    "Finding information · {n} of {all}",
                    &[("n", &pass["done"]), ("all", &pass["total"])],
                )
            });
        }
        if !self
            .sources()
            .iter()
            .any(|s| s["needs_key"] == true && s["enabled"] == true)
        {
            return None;
        }
        Some(match pass["ended"].as_str()? {
            "complete" => tr_with("Last run: {n} found", &[("n", &pass["matched"])]),
            "rate-limited" => {
                tr("Stopped: the source limited requests. It will try again later.").into()
            }
            "source-error" => tr("Stopped: a source error.").into(),
            "keyring" => tr("Stopped: the keyring could not be read.").into(),
            "stopped" => tr("Stopped.").into(),
            _ => return None,
        })
    }
}
