//! What MyGS reads from nile (GPL-3.0, a separate program; none of its code is here). nile
//! logs to stderr as `LEVEL [NAME]: message` and exits 0 after most failures, which it only
//! logs: callers check the result in its files.

pub const FINISH_PREFIX: &str = "https://www.amazon.com/";

pub fn is_error(line: &str) -> bool {
    line.starts_with("ERROR ") || line.starts_with("CRITICAL ")
}

/// nile's own log line for the MyGS log, redacted, unless it could carry a token or code.
pub fn relay(line: &str) {
    let lower = line.to_lowercase();
    if !lower.contains("token") && !lower.contains("code") {
        mygs_library::log::line("nile", &mygs_library::log::redact(line));
    }
}

/// The percentage of a nile download progress line (`... = Progress: 25.00 1/4, ...`).
pub fn percent(line: &str) -> Option<f64> {
    line.split_once("Progress: ")?
        .1
        .split_whitespace()
        .next()?
        .parse::<f64>()
        .ok()
        .filter(|p| p.is_finite())
        .map(|p| p.clamp(0.0, 100.0))
}

/// A game id that is safe as a nile argument: Amazon's `amzn1.adg.product.<uuid>` shape.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with(['-', '.'])
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
}

/// The authorization code in the address the sign-in page finished at.
pub fn code_from(finish: &str) -> Option<String> {
    let query = finish.strip_prefix(FINISH_PREFIX)?.strip_prefix('?')?;
    query
        .split('&')
        .find_map(|pair| pair.strip_prefix("openid.oa2.authorization_code="))
        .filter(|code| {
            !code.is_empty()
                && code.len() <= 512
                && code
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.~".contains(&b))
        })
        .map(str::to_owned)
}

/// The install folder name for a title: characters Windows or shells refuse are dropped (as
/// nile names it), and never empty, `.` or `..`.
pub fn folder_name(title: &str, id: &str) -> String {
    let name: String = title
        .chars()
        .filter(|c| !":/*?<>\\|\u{2122}\"\u{ae}".contains(*c) && !c.is_control())
        .collect();
    let name = name.trim().to_owned();
    if name.is_empty() || name == "." || name == ".." {
        id.to_owned()
    } else {
        name
    }
}

/// The last JSON object line of nile's output.
pub fn last_json(out: &str) -> Option<serde_json::Value> {
    out.lines()
        .rev()
        .find_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(serde_json::Value::is_object)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_is_read_only_from_the_finish_address() {
        let ok =
            "https://www.amazon.com/?openid.assoc_handle=x&openid.oa2.authorization_code=AbC-9";
        assert_eq!(code_from(ok).as_deref(), Some("AbC-9"));
        let elsewhere = "https://evil.example/?openid.oa2.authorization_code=x";
        assert_eq!(code_from(elsewhere), None);
        assert_eq!(code_from("https://www.amazon.com/?ref=nav"), None);
        let quoted = "https://www.amazon.com/?openid.oa2.authorization_code=a%22b";
        assert_eq!(code_from(quoted), None);
    }

    #[test]
    fn ids_that_nile_could_read_as_options_are_refused() {
        assert!(valid_id(
            "amzn1.adg.product.7a1c0e52-0d6b-4b8e-9a51-000000000001"
        ));
        for bad in ["", "--force", "-x", "a b", "../x", "a/b"] {
            assert!(!valid_id(bad), "{bad}");
        }
    }

    #[test]
    fn folder_names_drop_refused_characters() {
        assert_eq!(folder_name("Alpha: Quest\u{2122}", "id"), "Alpha Quest");
        assert_eq!(folder_name("..", "id"), "id");
        assert_eq!(folder_name("a/b", "id"), "ab");
    }

    #[test]
    fn nile_output_is_parsed() {
        let line = "INFO [PROGRESS]:\t = Progress: 25.00 524288/2097152, Running for: 00:00:01";
        assert_eq!(percent(line), Some(25.0));
        assert_eq!(percent("INFO [PROGRESS]:\t = Downloaded: 0.50 MiB"), None);
        assert!(is_error("ERROR [CLI]:\t User not logged in"));
        assert!(!is_error("INFO [CLI]:\t ERROR in the title"));
        let out = "Found: Alpha\n{\"download_size\": 1048576}\n";
        assert_eq!(last_json(out).unwrap()["download_size"], 1048576);
        assert_eq!(last_json("no json\n[1]\n"), None);
    }
}
