//! Per-game UMU ids, so Proton applies the game's own fixes. The ids come from the UMU
//! database (Open-Wine-Components/umu-database, GPL-3.0), which MyGS does not ship: the
//! host downloads `umu-database.csv` into the Epic state folder at most once a week and
//! reads its `egs` rows. A table in the same folder (`umu-ids.json`, app name to id)
//! adds to it or overrides an entry. Unknown games keep `umu-default`.
use crate::files::read_json_limited;
use std::{collections::BTreeMap, path::Path, time::Duration};

const DATABASE_URL: &str =
    "https://raw.githubusercontent.com/Open-Wine-Components/umu-database/main/umu-database.csv";
const DATABASE: &str = "umu-database.csv";
const DATABASE_LIMIT: u64 = 4 << 20;
const REFRESH: Duration = Duration::from_secs(7 * 24 * 60 * 60);

fn valid(id: &str) -> bool {
    id.strip_prefix("umu-").is_some_and(|rest| {
        !rest.is_empty()
            && id.len() < 100
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    })
}

/// `egs` rows of the database: TITLE,STORE,CODENAME,UMU_ID,... (titles may be quoted).
fn database_ids(text: &str) -> BTreeMap<String, String> {
    let mut ids = BTreeMap::new();
    for line in text.lines().skip(1) {
        let mut fields = Vec::new();
        let (mut field, mut quoted) = (String::new(), false);
        for c in line.chars() {
            match c {
                '"' => quoted = !quoted,
                ',' if !quoted => fields.push(std::mem::take(&mut field)),
                c => field.push(c),
            }
        }
        fields.push(field);
        if let [_, store, code, id, ..] = fields.as_slice()
            && store.trim() == "egs"
            && !code.trim().is_empty()
            && valid(id.trim())
        {
            ids.entry(code.trim().to_owned())
                .or_insert_with(|| id.trim().to_owned());
        }
    }
    ids
}

/// The UMU id for an Epic app, from the state folder's table first, then the database.
pub(crate) fn game_id(root: &Path, app: &str) -> Option<String> {
    let local: BTreeMap<String, String> = read_json_limited(&root.join("umu-ids.json"), 1 << 20)
        .ok()
        .flatten()
        .unwrap_or_default();
    let database = || {
        let path = root.join(DATABASE);
        let fits = std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= DATABASE_LIMIT);
        fits.then(|| std::fs::read_to_string(&path).ok())
            .flatten()
            .and_then(|text| database_ids(&text).remove(app))
    };
    local
        .get(app)
        .cloned()
        .filter(|id| valid(id))
        .or_else(database)
}

/// Download the database when the copy is missing or older than a week. Never fatal.
pub(crate) async fn refresh(root: &Path) {
    // Only the real Epic state folder downloads; test and scratch roots stay offline.
    if crate::service::default_root().ok().as_deref() != Some(root) {
        return;
    }
    let path = root.join(DATABASE);
    let fresh = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .is_ok_and(|time| time.elapsed().is_ok_and(|age| age < REFRESH));
    if fresh {
        return;
    }
    let partial = root.join(format!("{DATABASE}.partial"));
    let status = tokio::process::Command::new("curl")
        .args([
            "-q",
            "--fail",
            "--silent",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--tlsv1.2",
            "--connect-timeout",
            "20",
            "--max-time",
            "45",
            "--max-filesize",
            &DATABASE_LIMIT.to_string(),
            "--output",
        ])
        .arg(&partial)
        .arg(DATABASE_URL)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .status()
        .await;
    let usable = status.is_ok_and(|s| s.success())
        && std::fs::read_to_string(&partial).is_ok_and(|text| !database_ids(&text).is_empty());
    if usable {
        let _ = std::fs::rename(&partial, &path);
    } else {
        let _ = std::fs::remove_file(&partial);
        mygs_library::log::line("epic", "UMU database not refreshed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn database_egs_rows_give_ids_and_a_local_entry_wins_unless_it_is_malformed() {
        let csv = "TITLE,STORE,CODENAME,UMU_ID,ACRONYM,NOTE,EXE\n\
            Cyberpunk 2077,egs,Ginger,umu-1091500,,,\n\
            \"Rocket League, Deluxe\",egs,Sugar,umu-252950,rl,,\n\
            Steam Game,steam,620,umu-620,,,\n\
            Bad,egs,Bad,not-an-id,,,\n";
        let ids = database_ids(csv);
        assert_eq!(ids.get("Ginger").map(String::as_str), Some("umu-1091500"));
        assert_eq!(ids.get("Sugar").map(String::as_str), Some("umu-252950"));
        assert!(!ids.contains_key("620") && !ids.contains_key("Bad"));
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(game_id(dir.path(), "Ginger"), None);
        std::fs::write(dir.path().join(DATABASE), csv).unwrap();
        assert_eq!(
            game_id(dir.path(), "Ginger").as_deref(),
            Some("umu-1091500")
        );
        std::fs::write(
            dir.path().join("umu-ids.json"),
            r#"{"Ginger":"umu-42","nothing":"umu-7","Sugar":"; rm"}"#,
        )
        .unwrap();
        assert_eq!(game_id(dir.path(), "Ginger").as_deref(), Some("umu-42"));
        assert_eq!(game_id(dir.path(), "nothing").as_deref(), Some("umu-7"));
        assert_eq!(game_id(dir.path(), "Sugar").as_deref(), Some("umu-252950"));
        assert_eq!(game_id(dir.path(), "other"), None);
    }
}
