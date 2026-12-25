//! One served page description as Settings keeps it, and which of its items show and change.
use mygs_page::{Description, Item, Kind, Section};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default)]
pub struct Described {
    pub page: Description,
    stops: BTreeMap<String, Vec<i64>>,
}

/// A row that takes no change here: locked, disabled, information, or a kind this build does
/// not edit.
pub fn inert(item: &Item) -> bool {
    item.locked.is_some()
        || item.disabled_reason.is_some()
        || !matches!(
            item.kind,
            Kind::Switch
                | Kind::Choice { .. }
                | Kind::Slider { .. }
                | Kind::Number { .. }
                | Kind::Text { .. }
        )
}

/// Whether `item`'s `visible_if` holds against the values `page` serves.
pub fn visible_on(page: &Description, item: &Item) -> bool {
    item.visible_if.as_ref().is_none_or(|rule| {
        let now = mygs_page::validate::find(page, &rule.key)
            .map_or(&serde_json::Value::Null, |(_, i)| &i.value);
        (*now == rule.equals) != rule.not
    })
}

impl Described {
    pub fn new(page: Description) -> Self {
        let stops = page
            .sections
            .iter()
            .flat_map(|s| &s.items)
            .filter_map(|i| match &i.kind {
                Kind::Slider { stops, .. } if !stops.is_empty() => {
                    Some((i.id.clone(), stops.iter().map(|s| s.value).collect()))
                }
                _ => None,
            })
            .collect();
        Self { page, stops }
    }

    /// The legal stops of a slider, for its expanded control.
    pub fn stops(&self, id: &str) -> &[i64] {
        self.stops.get(id).map_or(&[], Vec::as_slice)
    }

    pub fn item(&self, id: &str) -> Option<(&Section, &Item)> {
        mygs_page::validate::find(&self.page, id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> Described {
        let text = include_str!("../../../../core/page/tests/fixtures/settings-served.json");
        Described::new(serde_json::from_str(text).unwrap())
    }

    #[test]
    fn visible_if_and_its_negation_follow_the_served_values() {
        let mut d = fixture();
        let shown = |d: &Described, id: &str| visible_on(&d.page, d.item(id).unwrap().1);
        assert!(shown(&d, "app.update_channel") && shown(&d, "hosting.public_address"));
        d.page.sections[1].items[0].value = json!(false);
        d.page.sections[3].items[3].value = json!(false);
        assert!(!shown(&d, "app.update_channel") && !shown(&d, "hosting.public_address"));
    }

    #[test]
    fn unknown_and_locked_items_take_no_change() {
        let mut d = fixture();
        assert!(inert(d.item("display.colour_profile").unwrap().1));
        assert!(!inert(d.item("hosting.name").unwrap().1));
        d.page.sections[3].items[0].locked = Some("Den".into());
        assert!(inert(d.item("hosting.name").unwrap().1));
        assert!(d.stops("streaming.bitrate").contains(&45));
    }
}
