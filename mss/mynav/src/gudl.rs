// Adapted from Xalia Gudl, Copyright (c) 2022 Esme Povirk. MIT, see ../LICENSE-Xalia.

pub const MAIN: &str = include_str!("../tests/fixtures/main.gudl");

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Expr {
    Id(String),
    Text(String),
    Integer(num_bigint::BigInt),
    Number(f64),
    Unary(String, Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
}
use Expr::*;

#[derive(Debug)]
pub(crate) struct Rule {
    /// The block that holds it, an index into `Rules::blocks`.
    pub block: usize,
    pub declarations: Vec<(String, Expr)>,
}
/// A `{}` block. It holds where `own` and the `parent` block hold for the same node, so a parent
/// is judged once for everything nested in it.
#[derive(Debug)]
pub(crate) struct Block {
    pub parent: Option<usize>,
    pub own: Expr,
}
#[derive(Debug)]
pub struct Rules {
    pub(crate) blocks: Vec<Block>,
    pub(crate) rules: Vec<Rule>,
}

fn lex(mut s: &str) -> Result<Vec<&str>, String> {
    let mut tokens = vec![];
    while !s.is_empty() {
        s = s.trim_start();
        if s.is_empty() {
            break;
        }
        if s.starts_with("//") {
            s = s.split_once('\n').map_or("", |v| v.1);
            continue;
        }
        if s.starts_with("/*") {
            s = s[2..].split_once("*/").ok_or("unclosed comment")?.1;
            continue;
        }
        let b = s.as_bytes();
        let mut n = 1;
        match b[0] {
            b'"' => loop {
                match b.get(n) {
                    Some(b'"') => {
                        n += 1;
                        break;
                    }
                    Some(b'\\') => n += 2,
                    Some(_) => n += 1,
                    None => return Err("unclosed string".into()),
                }
            },
            b'0' if s.starts_with("0x") => {
                n = 2;
                while b.get(n).is_some_and(u8::is_ascii_hexdigit) {
                    n += 1
                }
            }
            b'0'..=b'9' => {
                while b.get(n).is_some_and(u8::is_ascii_digit) {
                    n += 1
                }
                if b.get(n) == Some(&b'.') {
                    n += 1;
                    while b.get(n).is_some_and(u8::is_ascii_digit) {
                        n += 1
                    }
                }
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                while b
                    .get(n)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
                {
                    n += 1
                }
            }
            _ if matches!(s.get(..2), Some("==" | "!=" | "<=" | ">=" | "~/")) => n = 2,
            c if b"(){}.,:;+-*/%=<>".contains(&c) => {}
            _ => {
                return Err(format!(
                    "invalid character near {:?}",
                    s.chars().take(20).collect::<String>()
                ));
            }
        }
        tokens.push(&s[..n]);
        s = &s[n..];
    }
    Ok(tokens)
}
struct Parser<'a> {
    tokens: std::vec::IntoIter<&'a str>,
    blocks: Vec<Block>,
    rules: Vec<Rule>,
}
fn binary(op: &str, a: Expr, b: Expr) -> Expr {
    Binary(op.into(), Box::new(a), Box::new(b))
}
fn id(s: &str) -> Expr {
    Id(s.into())
}
fn name(t: &str) -> Result<String, String> {
    if t.starts_with('"') {
        let mut chars = t[1..t.len() - 1].chars().peekable();
        let mut units = vec![];
        while let Some(c) = chars.next() {
            if matches!(c, '\r' | '\n') {
                return Err("newline in string".into());
            }
            let c = if c == '\\' {
                match chars.next().ok_or("bad escape")? {
                    '0' => '\0',
                    'a' => '\x07',
                    'b' => '\x08',
                    'f' => '\x0c',
                    'v' => '\x0b',
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    '\r' | '\n' => return Err("newline in escape".into()),
                    k @ ('u' | 'x') if chars.peek().is_some_and(char::is_ascii_hexdigit) => {
                        let mut v = 0;
                        for _ in 0..if k == 'u' { 4 } else { 2 } {
                            let Some(d) = chars.peek().and_then(|c| c.to_digit(16)) else {
                                break;
                            };
                            chars.next();
                            v = v * 16 + d as u16;
                        }
                        units.push(v);
                        continue;
                    }
                    v => v,
                }
            } else {
                c
            };
            units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
        }
        return String::from_utf16(&units).map_err(|_| "invalid Unicode".into());
    }
    if matches!(t, "and" | "or" | "not") {
        return Err("reserved word".into());
    }
    if t.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
        Ok(t.into())
    } else {
        Err(format!("expected identifier, got {t}"))
    }
}
impl<'a> Parser<'a> {
    fn next(&mut self) -> Result<&'a str, String> {
        self.tokens.next().ok_or("unexpected end".into())
    }
    fn peek(&self) -> &'a str {
        self.tokens.as_slice().first().copied().unwrap_or("")
    }
    fn eat(&mut self, s: &str) -> bool {
        if self.peek() == s {
            self.tokens.next();
            true
        } else {
            false
        }
    }
    fn expect(&mut self, s: &str) -> Result<(), String> {
        if self.eat(s) {
            Ok(())
        } else {
            Err(format!("expected {s}, found {}", self.peek()))
        }
    }
    fn expr(&mut self, min: u8) -> Result<Expr, String> {
        let t = self.next()?;
        let mut a = match t {
            "(" => {
                let e = self.expr(0)?;
                self.expect(")")?;
                e
            }
            "not" | "-" | "+" => Unary(
                t.into(),
                Box::new(self.expr(if t == "not" { 3 } else { 7 })?),
            ),
            _ if t.starts_with('"') => Text(name(t)?),
            _ if t.starts_with("0x") => {
                let digits = &t[2..];
                let mut n =
                    num_bigint::BigInt::parse_bytes(digits.as_bytes(), 16).ok_or("bad hex")?;
                if digits.as_bytes()[0] >= b'8' {
                    n -= num_bigint::BigInt::from(1) << (4 * digits.len());
                }
                Integer(n)
            }
            _ if t.as_bytes()[0].is_ascii_digit() && !t.contains('.') => {
                Integer(t.parse().map_err(|_| "bad integer")?)
            }
            _ if t.as_bytes()[0].is_ascii_digit() => Number(t.parse().map_err(|_| "bad number")?),
            _ => Id(name(t)?),
        };
        loop {
            let op = self.peek();
            let prec = match op {
                "or" => 1,
                "and" => 2,
                "=" | "==" | "!=" | "<" | ">" | "<=" | ">=" => 4,
                "+" | "-" => 5,
                "*" | "/" | "~/" | "%" => 6,
                "(" | "." => 8,
                _ => break,
            };
            if prec < min {
                break;
            }
            self.next()?;
            if op == "(" {
                let mut args = vec![];
                if !self.eat(")") {
                    loop {
                        args.push(self.expr(0)?);
                        if !self.eat(",") {
                            break;
                        }
                    }
                    self.expect(")")?;
                }
                a = Call(Box::new(a), args)
            } else {
                a = binary(op, a, self.expr(prec + 1)?)
            }
        }
        Ok(a)
    }
    /// The body of a block whose full condition is `parent`.
    fn block(&mut self, parent: Expr, block: Block) -> Result<(), String> {
        let index = self.blocks.len();
        self.blocks.push(block);
        let mut fresh = true;
        while !matches!(self.peek(), "" | "}") {
            let kind = name(self.next()?)?;
            if self.eat(":") {
                let value = self.expr(0)?;
                self.expect(";")?;
                if fresh {
                    self.rules.push(Rule {
                        block: index,
                        declarations: vec![],
                    });
                    fresh = false;
                }
                self.rules
                    .last_mut()
                    .unwrap()
                    .declarations
                    .push((kind, value));
                continue;
            }
            // What this block adds for the same node, or None when its condition looks at the
            // outer one from another node and must keep it whole.
            let mut own = match kind.as_str() {
                "if" => Some(id("true")),
                "root" | "child" | "descendent" | "parent" | "ancestor" | "previous_sibling"
                | "next_sibling" => None,
                _ => Some(id(&kind)),
            };
            let outer = match kind.as_str() {
                "if" => parent.clone(),
                "root" => id("is_root"),
                "child" | "descendent" | "parent" | "ancestor" | "previous_sibling"
                | "next_sibling" => {
                    let query = match kind.as_str() {
                        "child" => "parent_matches",
                        "descendent" => "ancestor_matches",
                        "parent" => "child_matches",
                        "ancestor" => "descendent_matches",
                        "previous_sibling" => "next_sibling_matches",
                        _ => "previous_sibling_matches",
                    };
                    Call(Box::new(id(query)), vec![parent.clone()])
                }
                _ => binary("and", id(&kind), parent.clone()),
            };
            let condition = if self.eat("(") {
                let e = self.expr(0)?;
                self.expect(")")?;
                own = own.map(|own| binary("and", own, e.clone()));
                binary("and", outer, e)
            } else {
                outer
            };
            let condition = if kind == "root" && parent != id("true") {
                binary(
                    "and",
                    condition,
                    Call(
                        Box::new(id("this_or_descendent_matches")),
                        vec![parent.clone()],
                    ),
                )
            } else {
                condition
            };
            self.expect("{")?;
            let block = Block {
                parent: own.is_some().then_some(index),
                own: own.unwrap_or_else(|| condition.clone()),
            };
            self.block(condition, block)?;
            self.expect("}")?;
            fresh = true;
        }
        Ok(())
    }
}
pub fn parse(source: &str) -> Result<Rules, String> {
    let mut p = Parser {
        tokens: lex(source)?.into_iter(),
        blocks: vec![],
        rules: vec![],
    };
    let top = Block {
        parent: None,
        own: id("true"),
    };
    p.block(id("true"), top).map_err(|e| {
        format!(
            "{e} near {:?}",
            p.tokens.as_slice().iter().take(6).collect::<Vec<_>>()
        )
    })?;
    if !p.peek().is_empty() {
        return Err("unexpected }".into());
    }
    Ok(Rules {
        blocks: p.blocks,
        rules: p.rules,
    })
}
