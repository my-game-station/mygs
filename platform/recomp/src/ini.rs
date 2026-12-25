//! Line-by-line INI editing that keeps comments, order and spacing.

fn body(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

fn line_ending(line: &str) -> &'static str {
    if line.ends_with("\r\n") {
        "\r\n"
    } else if line.ends_with('\n') {
        "\n"
    } else {
        ""
    }
}

fn section_name(line: &str) -> Option<&str> {
    let text = body(line).trim();
    if text.len() >= 2 && text.starts_with('[') && text.ends_with(']') {
        Some(text[1..text.len() - 1].trim())
    } else {
        None
    }
}

fn is_comment(line: &str) -> bool {
    let text = body(line).trim_start();
    text.starts_with(';') || text.starts_with('#')
}

fn key_and_rest(line: &str) -> Option<(&str, &str)> {
    if is_comment(line) || section_name(line).is_some() {
        return None;
    }
    let text = body(line);
    let eq = text.find('=')?;
    let key = text[..eq].trim();
    if key.is_empty() {
        return None;
    }
    Some((key, &text[eq + 1..]))
}

fn section_range(lines: &[String], name: &str) -> Option<(usize, usize)> {
    let start = lines
        .iter()
        .position(|line| section_name(line) == Some(name))?;
    let end = lines
        .iter()
        .enumerate()
        .skip(start + 1)
        .find(|(_, line)| section_name(line).is_some())
        .map_or(lines.len(), |(index, _)| index);
    Some((start + 1, end))
}

fn find_key(lines: &[String], range: (usize, usize), key: &str) -> Option<usize> {
    (range.0..range.1)
        .find(|&index| key_and_rest(&lines[index]).is_some_and(|(candidate, _)| candidate == key))
}

fn split_comment(rest: &str) -> (&str, &str) {
    let bytes = rest.as_bytes();
    for (index, &byte) in bytes.iter().enumerate() {
        if (byte == b';' || byte == b'#') && (index == 0 || bytes[index - 1].is_ascii_whitespace())
        {
            let mut start = index;
            while start > 0 && bytes[start - 1].is_ascii_whitespace() {
                start -= 1;
            }
            return (rest[..start].trim_end(), &rest[start..]);
        }
    }
    (rest.trim_end(), "")
}

fn updated_line(line: &str, value: &str) -> String {
    let nl = line_ending(line);
    let text = body(line);
    let Some(eq) = text.find('=') else {
        return line.to_string();
    };
    let left = &text[..=eq];
    let after = &text[eq + 1..];
    let ws_len = after.len() - after.trim_start_matches([' ', '\t']).len();
    let ws = &after[..ws_len];
    let rest = &after[ws_len..];
    let (_, comment) = split_comment(rest);
    let separator =
        if !comment.is_empty() && !comment.starts_with(char::is_whitespace) && !value.is_empty() {
            " "
        } else {
            ""
        };
    format!("{left}{ws}{value}{separator}{comment}{nl}")
}

fn insert_at_end(lines: &mut Vec<String>, range: (usize, usize), key: &str, value: &str, nl: &str) {
    let mut pos = range.1;
    while pos > range.0 && (body(&lines[pos - 1]).trim().is_empty() || is_comment(&lines[pos - 1]))
    {
        pos -= 1;
    }
    if pos > 0 && !lines[pos - 1].ends_with('\n') {
        lines[pos - 1].push_str(nl);
    }
    lines.insert(pos, format!("{key}={value}{nl}"));
}

fn append_section(lines: &mut Vec<String>, name: &str, key: &str, value: &str, nl: &str) {
    if let Some(last) = lines.last_mut()
        && !last.ends_with('\n')
    {
        last.push_str(nl);
    }
    if let Some(last) = lines.last()
        && !body(last).trim().is_empty()
    {
        lines.push(nl.to_string());
    }
    lines.push(format!("[{name}]{nl}"));
    lines.push(format!("{key}={value}{nl}"));
}

fn set_section(lines: &mut Vec<String>, name: &str, key: &str, value: &str, nl: &str) {
    if let Some(range) = section_range(lines, name) {
        if let Some(index) = find_key(lines, range, key) {
            let updated = updated_line(&lines[index], value);
            lines[index] = updated;
        } else {
            insert_at_end(lines, range, key, value, nl);
        }
    } else {
        append_section(lines, name, key, value, nl);
    }
}

pub fn set(text: &str, key: &str, value: &str) -> String {
    if key.is_empty() {
        return text.to_string();
    }
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_owned).collect();

    if let Some((section, rest)) = key.split_once('/')
        && !section.trim().is_empty()
        && !rest.is_empty()
    {
        set_section(&mut lines, section.trim(), rest, value, nl);
        return lines.concat();
    }
    if let Some((head, rest)) = key.split_once('.')
        && !rest.is_empty()
        && section_range(&lines, head).is_some()
    {
        set_section(&mut lines, head, rest, value, nl);
        return lines.concat();
    }

    let first_header = lines.iter().position(|line| section_name(line).is_some());
    let mut bare_range = (0, lines.len());
    if let Some(header) = first_header {
        let end = lines
            .iter()
            .enumerate()
            .skip(header + 1)
            .find(|(_, line)| section_name(line).is_some())
            .map_or(lines.len(), |(index, _)| index);
        let section = (header + 1, end);
        if let Some(index) = find_key(&lines, section, key) {
            lines[index] = updated_line(&lines[index], value);
            return lines.concat();
        }
        if let Some(index) = find_key(&lines, (0, header), key) {
            lines[index] = updated_line(&lines[index], value);
            return lines.concat();
        }
        bare_range = section;
    } else if let Some(index) = find_key(&lines, (0, lines.len()), key) {
        lines[index] = updated_line(&lines[index], value);
        return lines.concat();
    }
    insert_at_end(&mut lines, bare_range, key, value, nl);
    lines.concat()
}

fn key_value_at(lines: &[String], index: usize) -> String {
    let rest = key_and_rest(&lines[index])
        .map(|(_, rest)| rest)
        .unwrap_or("");
    let rest = rest.trim_start_matches([' ', '\t']);
    split_comment(rest).0.trim().to_string()
}

pub fn get(text: &str, key: &str) -> Option<String> {
    if key.is_empty() {
        return None;
    }
    let lines: Vec<String> = text.split_inclusive('\n').map(str::to_owned).collect();
    if let Some((section, rest)) = key.split_once('/')
        && !section.trim().is_empty()
        && !rest.is_empty()
    {
        let range = section_range(&lines, section.trim())?;
        let index = find_key(&lines, range, rest)?;
        return Some(key_value_at(&lines, index));
    }
    if let Some((head, rest)) = key.split_once('.')
        && !rest.is_empty()
        && section_range(&lines, head).is_some()
    {
        let range = section_range(&lines, head)?;
        let index = find_key(&lines, range, rest)?;
        return Some(key_value_at(&lines, index));
    }
    let first_header = lines.iter().position(|line| section_name(line).is_some());
    if let Some(header) = first_header {
        let end = lines
            .iter()
            .enumerate()
            .skip(header + 1)
            .find(|(_, line)| section_name(line).is_some())
            .map_or(lines.len(), |(index, _)| index);
        if let Some(index) = find_key(&lines, (header + 1, end), key) {
            return Some(key_value_at(&lines, index));
        }
        if let Some(index) = find_key(&lines, (0, header), key) {
            return Some(key_value_at(&lines, index));
        }
        return None;
    }
    let index = find_key(&lines, (0, lines.len()), key)?;
    Some(key_value_at(&lines, index))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "; top comment\n[Graphics]\nresolution_scale = 1\nwidth=1280 ; keep note\n\n; about audio\n[Audio]\nvolume=80\n";

    #[test]
    fn ini_set_keeps_comments_and_order() {
        let updated = set(TEXT, "Graphics/resolution_scale", "2");
        assert_eq!(
            updated,
            "; top comment\n[Graphics]\nresolution_scale = 2\nwidth=1280 ; keep note\n\n; about audio\n[Audio]\nvolume=80\n"
        );
        let updated = set(&updated, "Graphics/width", "2560");
        assert!(updated.contains("width=2560 ; keep note"));
        let updated = set(&updated, "Graphics/new_key", "7");
        let graphics = updated.find("[Graphics]").unwrap();
        let new_key = updated.find("new_key=7").unwrap();
        let audio = updated.find("[Audio]").unwrap();
        assert!(graphics < new_key && new_key < audio, "{updated}");
        assert!(updated.contains("; about audio\n[Audio]\nvolume=80\n"));
        let updated = set(&updated, "Audio/volume", "55");
        assert!(updated.contains("[Audio]\nvolume=55\n"));
        let updated = set(&updated, "resolution_scale", "3");
        assert!(updated.contains("[Graphics]\nresolution_scale = 3\n"));

        let dotted = set(TEXT, "Graphics.volume", "9");
        assert!(
            dotted.contains("[Graphics]\nresolution_scale = 1\nwidth=1280 ; keep note\nvolume=9\n"),
            "{dotted}"
        );

        let added = set("[A]\nx=1\n", "B/y", "2");
        assert!(added.contains("[A]\nx=1\n"), "{added}");
        assert!(added.contains("[B]\ny=2\n"), "{added}");

        assert_eq!(set("", "key", "value"), "key=value\n");
        assert_eq!(set("", "A/key", "value"), "[A]\nkey=value\n");
        let bare_dotted = set(TEXT, "key.cross", "Enter");
        assert!(bare_dotted.contains("key.cross=Enter"), "{bare_dotted}");
        assert!(!bare_dotted.contains("[key]"), "{bare_dotted}");
        assert_eq!(set("x=1", "x", "2"), "x=2");
    }

    #[test]
    fn ini_get_reads_back() {
        let text = "preamble=yes\n[Graphics]\nresolution_scale = 1\nwidth=1280 ; wide\nkey.cross = Space\n\n[Audio]\nvolume=80\n";
        assert_eq!(get(text, "Graphics/resolution_scale").as_deref(), Some("1"));
        assert_eq!(get(text, "Graphics.width").as_deref(), Some("1280"));
        assert_eq!(get(text, "Audio/volume").as_deref(), Some("80"));
        assert_eq!(get(text, "resolution_scale").as_deref(), Some("1"));
        assert_eq!(get(text, "key.cross").as_deref(), Some("Space"));
        assert_eq!(get(text, "preamble").as_deref(), Some("yes"));
        assert_eq!(get(text, "Graphics/missing"), None);
        assert_eq!(get(text, "missing"), None);
        assert_eq!(get(text, "Audio/resolution_scale"), None);
        assert_eq!(get("bare=1\n", "bare").as_deref(), Some("1"));
        assert_eq!(get("empty=\n", "empty").as_deref(), Some(""));
        assert_eq!(get("; comment only\n", "x"), None);
        assert_eq!(get(text, "Graphics/key.cross").as_deref(), Some("Space"));
    }
}
