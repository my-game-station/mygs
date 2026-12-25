//! Steam's own reported play time, read once as the play record's starting figure: the
//! `Playtime` (minutes) of each app in `<root>/userdata/<account>/config/localconfig.vdf`,
//! under `UserLocalConfigStore > Software > Valve > Steam > apps` (keys matched without case;
//! the names follow Steam's file and are not documented by Valve).
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// A localconfig.vdf larger than this is not read.
const LIMIT: u64 = 32 * 1024 * 1024;

fn child<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a Map<String, Value>> {
    map.iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(key))?
        .1
        .as_object()
}

/// App id to minutes, from one localconfig.vdf.
pub fn minutes_in(bytes: &[u8]) -> BTreeMap<String, u64> {
    let apps = crate::vdf::parse(bytes).and_then(|root| {
        let mut at = child(&root, "UserLocalConfigStore")?;
        for key in ["Software", "Valve", "Steam", "apps"] {
            at = child(at, key)?;
        }
        Some(at.clone())
    });
    apps.into_iter()
        .flatten()
        .filter(|(app, _)| !app.is_empty() && app.bytes().all(|b| b.is_ascii_digit()))
        .filter_map(|(app, fields)| {
            let fields = fields.as_object()?;
            let minutes = fields
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("Playtime"))?
                .1
                .as_str()?
                .parse::<u64>()
                .ok()?;
            Some((app, minutes))
        })
        .collect()
}

/// App id to minutes across every account under each of `roots`. The same app under two
/// accounts or roots keeps the larger figure, never the sum.
pub fn reported_minutes(roots: &[PathBuf]) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    for root in roots {
        let Ok(accounts) = std::fs::read_dir(root.join("userdata")) else {
            continue;
        };
        for account in accounts.flatten() {
            let file = account.path().join("config/localconfig.vdf");
            let Ok(meta) = file.symlink_metadata() else {
                continue;
            };
            if !meta.is_file() || meta.len() > LIMIT {
                continue;
            }
            let Ok(bytes) = std::fs::read(&file) else {
                continue;
            };
            for (app, minutes) in minutes_in(&bytes) {
                let kept = out.entry(app).or_insert(0);
                *kept = (*kept).max(minutes);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#""UserLocalConfigStore"
{
	"Software"
	{
		"Valve"
		{
			"Steam"
			{
				"Apps"
				{
					"620"
					{
						"LastPlayed"		"1700000000"
						"Playtime"		"754"
						"Playtime2wks"		"12"
					}
					"268910"
					{
						"LastPlayed"		"1600000000"
					}
					"bad"
					{
						"Playtime"		"3"
					}
				}
			}
		}
	}
}
"#;

    #[test]
    fn minutes_are_read_per_app_and_the_larger_figure_wins() {
        assert_eq!(
            minutes_in(FILE.as_bytes()),
            BTreeMap::from([("620".into(), 754)])
        );
        assert!(minutes_in(b"not keyvalues").is_empty());
        let dir = tempfile::tempdir().unwrap();
        for (root, account, file) in [
            ("a", "1", FILE.to_owned()),
            ("b", "2", FILE.replace("754", "800")),
            ("b", "3", FILE.replace("754", "10")),
        ] {
            let config = dir
                .path()
                .join(root)
                .join("userdata")
                .join(account)
                .join("config");
            std::fs::create_dir_all(&config).unwrap();
            std::fs::write(config.join("localconfig.vdf"), file).unwrap();
        }
        let roots = [
            dir.path().join("a"),
            dir.path().join("b"),
            dir.path().join("none"),
        ];
        assert_eq!(
            reported_minutes(&roots),
            BTreeMap::from([("620".into(), 800)])
        );
    }
}
