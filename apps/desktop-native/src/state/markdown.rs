//! Release notes and readmes as plain lines: MyGS shows their words, without pictures, links to
//! follow or the marks of the format.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Heading,
    Text,
    Item,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub kind: Kind,
    pub text: String,
}

/// `text` without what stands between `<` and `>`; one that never closes stays.
fn untagged(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let tag = rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || "/!".contains(c));
        if !tag {
            out.push('<');
            rest = &rest[1..];
        } else if let Some(end) = rest.find('>') {
            rest = &rest[end + 1..];
        } else {
            // Nothing after this closes either.
            break;
        }
    }
    out + rest
}

/// A link is its words, a picture nothing. One walk over the text, however it is nested: the
/// words come from anyone's repository.
fn unlinked(text: &str) -> String {
    /// Stands for a mark that goes at the end.
    const GONE: char = '\0';
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    let mut open: Vec<usize> = Vec::new();
    let mut closes = true;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        match c {
            GONE => continue,
            '[' => open.push(out.len()),
            ']' => {
                let start = open.pop();
                let target = rest.starts_with('(') && closes;
                let end = target.then(|| rest.find(')')).flatten();
                closes &= !target || end.is_some();
                if let (Some(start), Some(end)) = (start, end) {
                    rest = &rest[end + 1..];
                    if start > 0 && out[start - 1] == '!' {
                        out.truncate(start - 1);
                    } else {
                        out[start] = GONE;
                    }
                    continue;
                }
            }
            _ => {}
        }
        out.push(c);
    }
    out.into_iter().filter(|c| *c != GONE).collect()
}

fn plain(text: &str) -> String {
    let text = unlinked(text).replace(['*', '`'], "").replace("__", "");
    let text = text
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether any of it is a word: rules, table borders and rows of emoji are none.
fn says(text: &str) -> bool {
    text.chars().any(char::is_alphanumeric)
}

fn numbered(line: &str) -> bool {
    let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
    rest.len() < line.len() && [". ", ") "].iter().any(|mark| rest.starts_with(mark))
}

/// The lines of a Markdown text. A paragraph that was broken over lines is one line again.
pub fn lines(markdown: &str) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    // Whether the next line of text goes on with the last.
    let mut open = false;
    let mut code = false;
    for raw in untagged(markdown).lines() {
        let line = raw.trim().trim_start_matches('>').trim_start();
        if line.starts_with("```") || line.starts_with("~~~") {
            code = !code;
            open = false;
            continue;
        }
        let marks = line.bytes().take_while(|b| *b == b'#').count();
        let item = ["- ", "* ", "+ "].iter().find_map(|m| line.strip_prefix(m));
        let (kind, words) = match item {
            _ if code => (Kind::Text, line),
            _ if (1..=6).contains(&marks) => (Kind::Heading, line[marks..].trim()),
            Some(words) => (Kind::Item, words),
            // A numbered one keeps its number.
            None if numbered(line) => {
                open = false;
                (Kind::Text, line)
            }
            None => (Kind::Text, line),
        };
        let note = words.starts_with("[!") && words.ends_with(']');
        let text = if code { words.to_owned() } else { plain(words) };
        if !says(&text) || note || (line.starts_with('|') && !code) {
            open = false;
            continue;
        }
        match out.last_mut() {
            Some(last) if open && kind == Kind::Text && !code => {
                last.text.push(' ');
                last.text.push_str(&text);
            }
            _ => out.push(Line { kind, text }),
        }
        open = kind != Kind::Heading && !code;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_readme_becomes_its_words() {
        let text = "<h1 align=\"center\">\n<img src=\"a.png\" alt=\"x\">\nLongshot\n</h1>\n\n\
            [![badge](b.svg)](https://ci) \n\nIt **runs** the [game](https://x \"t\") on\nyour `PC`.\n\n\
            ## Install &amp; play\n\n- One\n  goes on\n- Two < three\n\n---\n| a | b |\n> [!NOTE]\n> Mind this.\n\
            ```bash\nmake all\n```\n";
        let lines: Vec<_> = lines(text).into_iter().map(|l| (l.kind, l.text)).collect();
        let said: Vec<_> = lines.iter().map(|(kind, text)| (*kind, &**text)).collect();
        assert_eq!(
            said,
            [
                (Kind::Text, "Longshot"),
                (Kind::Text, "It runs the game on your PC."),
                (Kind::Heading, "Install & play"),
                (Kind::Item, "One goes on"),
                (Kind::Item, "Two < three"),
                (Kind::Text, "Mind this."),
                (Kind::Text, "make all"),
            ]
        );
    }

    /// Built to be slow: each of these took a time that grows with the square of its length.
    #[test]
    fn a_hostile_text_is_read_in_one_walk() {
        let n = 60_000;
        let nested = "[".repeat(n / 2) + "x" + &"](a)".repeat(n / 8);
        let texts = [
            "[".repeat(n),
            "<a".repeat(n / 2),
            "[](".repeat(n / 3),
            nested,
        ];
        let start = std::time::Instant::now();
        for text in &texts {
            let _ = lines(text);
        }
        assert!(start.elapsed().as_millis() < 1000, "{:?}", start.elapsed());
        assert_eq!(
            lines("[![a](b) words](c) [d [e](f)](g)")[0].text,
            "words d e"
        );
    }

    #[test]
    fn broken_marks_end_and_lose_no_words() {
        for text in ["[open", "![", "a < b", "<", "[x](", "[[a](b)", "<div"] {
            let _ = lines(text);
        }
        assert_eq!(lines("see [this")[0].text, "see [this");
        assert_eq!(lines("a [b] c")[0].text, "a [b] c");
        assert_eq!(lines("1. One\n2. Two\n3 more").len(), 2);
        assert!(lines("").is_empty() && lines("***\n\n🎮").is_empty());
    }
}
