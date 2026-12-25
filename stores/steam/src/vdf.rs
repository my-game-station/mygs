//! Strict reader for Steam's KeyValues text files (quoted keys and values only).
use serde_json::{Map, Value};

struct Parser {
    s: Vec<char>,
    p: usize,
}

impl Parser {
    fn space(&mut self) {
        while self.p < self.s.len() {
            if self.s[self.p].is_whitespace() {
                self.p += 1;
            } else if self.s[self.p] == '/' && self.s.get(self.p + 1) == Some(&'/') {
                while self.p < self.s.len() && self.s[self.p] != '\n' {
                    self.p += 1;
                }
            } else {
                break;
            }
        }
    }

    fn token(&mut self) -> Option<String> {
        self.space();
        if self.s.get(self.p) != Some(&'"') {
            return None;
        }
        self.p += 1;
        let mut out = String::new();
        while let Some(&c) = self.s.get(self.p) {
            self.p += 1;
            match c {
                '"' => return Some(out),
                '\\' => {
                    out.push(*self.s.get(self.p)?);
                    self.p += 1;
                }
                c => out.push(c),
            }
        }
        None
    }

    fn object(&mut self, nested: bool, depth: usize) -> Option<Map<String, Value>> {
        if depth > 16 {
            return None;
        }
        let mut out = Map::new();
        loop {
            self.space();
            match self.s.get(self.p) {
                None => return (!nested).then_some(out),
                Some('}') => {
                    self.p += 1;
                    return nested.then_some(out);
                }
                Some(_) => {}
            }
            let key = self.token()?;
            self.space();
            if out.contains_key(&key) {
                return None;
            }
            let value = if self.s.get(self.p) == Some(&'{') {
                self.p += 1;
                Value::Object(self.object(true, depth + 1)?)
            } else {
                Value::String(self.token()?)
            };
            out.insert(key, value);
        }
    }
}

pub fn parse(bytes: &[u8]) -> Option<Map<String, Value>> {
    let mut p = Parser {
        s: String::from_utf8_lossy(bytes).chars().collect(),
        p: 0,
    };
    p.object(false, 0)
}
