//! Keep remote seating replies readable by peers with a strict, older emulator enum.
use myinput::EmulatorKind;

fn legacy_kind(kind: EmulatorKind) -> EmulatorKind {
    match kind {
        EmulatorKind::DualsenseEdge | EmulatorKind::Dualshock4 | EmulatorKind::SwitchPro => {
            EmulatorKind::Dualsense
        }
        other => other,
    }
}

macro_rules! reply_kinds {
    ($legacy:ident, $exact:ident) => {
        pub(crate) mod $legacy {
            use super::{EmulatorKind, legacy_kind};
            use serde::{Deserialize, Deserializer, Serializer, ser::SerializeMap};

            type Kinds = Vec<(u8, EmulatorKind)>;

            pub(crate) fn serialize<S: Serializer>(
                kinds: &[(u8, EmulatorKind)],
                serializer: S,
            ) -> Result<S::Ok, S::Error> {
                let mut fields = serializer.serialize_map(None)?;
                if kinds.iter().any(|(_, kind)| legacy_kind(*kind) != *kind) {
                    let compatible: Kinds = kinds
                        .iter()
                        .map(|&(slot, kind)| (slot, legacy_kind(kind)))
                        .collect();
                    fields.serialize_entry(stringify!($legacy), &compatible)?;
                    fields.serialize_entry(stringify!($exact), kinds)?;
                } else if !kinds.is_empty() {
                    fields.serialize_entry(stringify!($legacy), kinds)?;
                }
                fields.end()
            }

            pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
                deserializer: D,
            ) -> Result<Kinds, D::Error> {
                #[derive(Deserialize)]
                struct Fields {
                    #[serde(default)]
                    $legacy: Kinds,
                    $exact: Option<Kinds>,
                }

                let fields = Fields::deserialize(deserializer)?;
                Ok(fields.$exact.unwrap_or(fields.$legacy))
            }
        }
    };
}

reply_kinds!(admitted, admitted_v2);
reply_kinds!(emulators, emulators_v2);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Reply, controller_attachments::AttachReply};
    use serde::Deserialize;
    use serde_json::json;

    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum OldKind {
        Dualsense,
        Xbox,
    }

    #[derive(Deserialize)]
    struct OldReply {
        admitted: Option<Vec<(u8, OldKind)>>,
        emulators: Option<Vec<(u8, OldKind)>>,
    }

    #[test]
    fn controller_reply_kinds_keep_old_clients_seated() {
        let exact = vec![
            (0, EmulatorKind::Dualshock4),
            (3, EmulatorKind::DualsenseEdge),
            (5, EmulatorKind::Xbox),
            (7, EmulatorKind::SwitchPro),
        ];
        let legacy = vec![
            (0, OldKind::Dualsense),
            (3, OldKind::Dualsense),
            (5, OldKind::Xbox),
            (7, OldKind::Dualsense),
        ];

        let attach = serde_json::to_value(AttachReply {
            ok: true,
            epoch: Some(42),
            admitted: exact.clone(),
            ..AttachReply::default()
        })
        .unwrap();
        assert_eq!(
            serde_json::from_value::<OldReply>(attach.clone())
                .unwrap()
                .admitted
                .unwrap(),
            legacy
        );
        let decoded = serde_json::from_value::<AttachReply>(attach).unwrap();
        assert!(decoded.ok);
        assert_eq!(decoded.epoch, Some(42));
        assert_eq!(decoded.admitted, exact);

        let launch = serde_json::to_value(Reply {
            ok: true,
            emulators: exact.clone(),
            ..Reply::default()
        })
        .unwrap();
        assert_eq!(
            serde_json::from_value::<OldReply>(launch.clone())
                .unwrap()
                .emulators
                .unwrap(),
            legacy
        );
        let decoded = serde_json::from_value::<Reply>(launch).unwrap();
        assert!(decoded.ok);
        assert_eq!(decoded.emulators, exact);

        let attach = json!({"ok": true, "admitted": [[1, "dualsense"]]});
        let attach = serde_json::from_value::<AttachReply>(attach).unwrap();
        assert_eq!(attach.admitted, [(1, EmulatorKind::Dualsense)]);
        let encoded = serde_json::to_value(attach).unwrap();
        assert_eq!(encoded, json!({"ok": true, "admitted": [[1, "dualsense"]]}));

        let mut launch = serde_json::to_value(Reply::default()).unwrap();
        assert!(launch.get("emulators").is_none());
        launch["emulators"] = json!([[1, "xbox"]]);
        assert_eq!(
            serde_json::from_value::<Reply>(launch).unwrap().emulators,
            [(1, EmulatorKind::Xbox)]
        );
    }
}
