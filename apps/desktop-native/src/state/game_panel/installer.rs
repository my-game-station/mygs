//! Files and resumable sessions in LocalGames.svelte. A setup program can
//! never be registered as the executable that launches the game.
use super::*;
use crate::i18n::tr;

#[derive(Default)]
pub struct Registration {
    pub executable: String,
    pub cwd: String,
    pub arguments: iced::widget::text_editor::Content,
    pub sessions: Vec<Value>,
    pub drive: String,
}

pub fn installer(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    path.starts_with('/') && (lower.ends_with(".exe") || lower.ends_with(".msi"))
}

pub fn disc_files(disc: &Value) -> Vec<&str> {
    let Some(root) = disc["mountPath"].as_str().filter(|s| !s.is_empty()) else {
        return vec![];
    };
    if disc["state"] != "mounted" || disc["readonly"] != true {
        return vec![];
    }
    let prefix = format!("{}/", root.trim_end_matches('/'));
    disc["installers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|path| {
            path.starts_with(&prefix) && !path.split('/').any(|s| s == "..") && installer(path)
        })
        .collect()
}
pub fn awaiting(s: &Value) -> bool {
    matches!(
        s["state"].as_str(),
        Some("awaitingExecutable" | "failed" | "interrupted")
    )
}
pub fn session_label(s: &Value) -> &'static str {
    match s["state"].as_str() {
        Some("running") => tr("Installer running"),
        Some("awaitingExecutable") => tr("Choose the installed game"),
        Some("cancelled") => tr("Installer cancelled"),
        Some("failed" | "interrupted") => tr("Review installed files"),
        _ => tr("Game registered"),
    }
}
impl Registration {
    pub fn load(&mut self, data: &Value, id: &Value) {
        self.sessions = data["sessions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| s["gameId"] == *id && (s["state"] == "running" || awaiting(s)))
            .cloned()
            .collect();
        let args = data["games"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|g| g["gameId"] == *id)
            .and_then(|g| g["game"]["args"].as_array())
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        self.arguments = iced::widget::text_editor::Content::with_text(&args);
    }
    pub fn choose(&mut self, path: &str) {
        self.executable = path.into();
        self.cwd = path
            .rsplit_once('/')
            .map(|(dir, _)| dir)
            .filter(|d| !d.is_empty())
            .unwrap_or("/")
            .into()
    }
    pub fn valid(&self, s: &Value) -> bool {
        awaiting(s)
            && self.executable.starts_with('/')
            && self.executable.to_ascii_lowercase().ends_with(".exe")
            && s["source"] != self.executable
            && s["id"].is_string()
    }
    pub fn payload(&self, s: &Value, name: &str) -> Value {
        let args = self
            .arguments
            .text()
            .lines()
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        json!({"sessionId":s["id"],"name":name,"executable":self.executable,"cwd":self.cwd,"args":args})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requires_a_distinct_final_executable_and_preserves_arguments() {
        let mut edit = Registration::default();
        let mut s = json!({"id":"s","source":"/setup.exe","state":"running"});
        edit.choose("/games/play.EXE");
        assert!(!edit.valid(&s));
        s["state"] = json!("awaitingExecutable");
        for path in ["game.exe", "/setup.exe", "/setup.msi", "/bin/test"] {
            edit.choose(path);
            assert!(!edit.valid(&s))
        }
        edit.choose("/games/play.EXE");
        assert!(edit.valid(&s));
        edit.load(
            &json!({"games":[{"gameId":"g","game":{"args":["-one","a b"]}}]}),
            &json!("g"),
        );
        assert_eq!(
            edit.payload(&s, "Game"),
            json!({"sessionId":"s","name":"Game","executable":"/games/play.EXE","cwd":"/games","args":["-one","a b"]})
        );
    }
    #[test]
    fn only_matching_unfinished_sessions_can_resume() {
        let mut edit = Registration::default();
        edit.load(&json!({"sessions":[{"gameId":"g","state":"interrupted"},{"gameId":"g","state":"cancelled"},{"gameId":"other","state":"running"}]}),&json!("g"));
        assert_eq!(edit.sessions.len(), 1);
        assert_eq!(session_label(&edit.sessions[0]), "Review installed files");
    }
    #[test]
    fn only_readonly_disc_installers_below_the_mount() {
        let mut d = json!({"state":"mounted","readonly":true,"mountPath":"/disc/","installers":["/disc/x.EXE","/disc/../a.exe","/disc2/x.msi","/disc/y.MSI","/disc/file"]});
        assert_eq!(disc_files(&d), ["/disc/x.EXE", "/disc/y.MSI"]);
        d["readonly"] = json!(false);
        assert!(disc_files(&d).is_empty());
        assert!(!installer("relative.msi"));
    }
}
