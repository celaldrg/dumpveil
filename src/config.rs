//! `dumpveil.toml`: which columns to rewrite and how. Parsed by a small TOML-subset
//! reader (tables with dotted/quoted headers, string/integer/bool/array values,
//! comments) so the binary keeps zero dependencies.
//!
//! ```toml
//! [options]
//! key_env = "DUMPVEIL_KEY"     # env var holding the secret key (default DUMPVEIL_KEY)
//!
//! [columns]                    # applies to a column of this name in any table
//! email = "email"
//!
//! [tables."public.users"]
//! full_name = "name"
//! notes     = "scrub"
//!
//! [tables.sessions]
//! "@table" = "truncate"        # drop every row, keep the schema
//! ```

use crate::transform::Transform;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub enum TomlValue {
    Str(String),
    Int(i64),
    Bool(bool),
    Array(Vec<TomlValue>),
}

pub type TomlDoc = BTreeMap<Vec<String>, BTreeMap<String, (TomlValue, usize)>>;

#[derive(Debug)]
pub struct ParseError {
    pub line: usize,
    pub msg: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.msg)
    }
}

fn err<T>(line: usize, msg: impl Into<String>) -> Result<T, ParseError> {
    Err(ParseError { line, msg: msg.into() })
}

struct P<'a> {
    s: &'a [u8],
    i: usize,
    line: usize,
}

impl<'a> P<'a> {
    fn sp(&mut self) {
        while self.i < self.s.len() && (self.s[self.i] == b' ' || self.s[self.i] == b'\t') {
            self.i += 1;
        }
    }

    fn key(&mut self) -> Result<String, ParseError> {
        self.sp();
        match self.s.get(self.i) {
            Some(b'"') | Some(b'\'') => self.string(),
            Some(c) if c.is_ascii_alphanumeric() || *c == b'_' || *c == b'-' => {
                let st = self.i;
                while self.i < self.s.len()
                    && (self.s[self.i].is_ascii_alphanumeric() || self.s[self.i] == b'_' || self.s[self.i] == b'-')
                {
                    self.i += 1;
                }
                Ok(String::from_utf8_lossy(&self.s[st..self.i]).into_owned())
            }
            _ => err(self.line, "expected a key"),
        }
    }

    fn dotted(&mut self) -> Result<Vec<String>, ParseError> {
        let mut parts = vec![self.key()?];
        loop {
            self.sp();
            if self.s.get(self.i) == Some(&b'.') {
                self.i += 1;
                parts.push(self.key()?);
            } else {
                return Ok(parts);
            }
        }
    }

    fn string(&mut self) -> Result<String, ParseError> {
        let q = self.s[self.i];
        self.i += 1;
        let mut out = Vec::new();
        while self.i < self.s.len() {
            let c = self.s[self.i];
            if c == b'\n' {
                break;
            }
            if c == q {
                self.i += 1;
                return String::from_utf8(out).or_else(|_| err(self.line, "invalid UTF-8 in string"));
            }
            if q == b'"' && c == b'\\' {
                self.i += 1;
                match self.s.get(self.i) {
                    Some(b'n') => out.push(b'\n'),
                    Some(b't') => out.push(b'\t'),
                    Some(b'\\') => out.push(b'\\'),
                    Some(b'"') => out.push(b'"'),
                    _ => return err(self.line, "unsupported escape in string"),
                }
                self.i += 1;
                continue;
            }
            out.push(c);
            self.i += 1;
        }
        err(self.line, "unterminated string")
    }

    fn value(&mut self) -> Result<TomlValue, ParseError> {
        self.sp();
        match self.s.get(self.i) {
            Some(b'"') | Some(b'\'') => Ok(TomlValue::Str(self.string()?)),
            Some(b'[') => {
                self.i += 1;
                let mut items = Vec::new();
                loop {
                    self.ws_nl();
                    if self.s.get(self.i) == Some(&b']') {
                        self.i += 1;
                        return Ok(TomlValue::Array(items));
                    }
                    items.push(self.value()?);
                    self.ws_nl();
                    match self.s.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b']') => {}
                        _ => return err(self.line, "expected , or ] in array"),
                    }
                }
            }
            Some(_) => {
                let st = self.i;
                while self.i < self.s.len() && !b" \t\r\n#,]".contains(&self.s[self.i]) {
                    self.i += 1;
                }
                let raw = std::str::from_utf8(&self.s[st..self.i]).unwrap_or("");
                match raw {
                    "true" => Ok(TomlValue::Bool(true)),
                    "false" => Ok(TomlValue::Bool(false)),
                    _ => raw
                        .replace('_', "")
                        .parse::<i64>()
                        .map(TomlValue::Int)
                        .or_else(|_| err(self.line, format!("unsupported value {raw:?} (quote strings)"))),
                }
            }
            None => err(self.line, "missing value"),
        }
    }

    fn ws_nl(&mut self) {
        loop {
            self.sp();
            match self.s.get(self.i) {
                Some(b'\n') => {
                    self.line += 1;
                    self.i += 1;
                }
                Some(b'\r') => self.i += 1,
                Some(b'#') => {
                    while self.i < self.s.len() && self.s[self.i] != b'\n' {
                        self.i += 1;
                    }
                }
                _ => return,
            }
        }
    }

    fn eol(&mut self) -> Result<(), ParseError> {
        self.sp();
        match self.s.get(self.i) {
            None | Some(b'\n') | Some(b'\r') | Some(b'#') => Ok(()),
            _ => err(self.line, "unexpected text after value"),
        }
    }
}

pub fn parse_toml(src: &str) -> Result<TomlDoc, ParseError> {
    let mut doc: TomlDoc = BTreeMap::new();
    let mut cur: Vec<String> = Vec::new();
    doc.insert(cur.clone(), BTreeMap::new());
    let mut p = P { s: src.as_bytes(), i: 0, line: 1 };
    loop {
        p.ws_nl();
        if p.i >= p.s.len() {
            break;
        }
        if p.s[p.i] == b'[' {
            p.i += 1;
            if p.s.get(p.i) == Some(&b'[') {
                return err(p.line, "arrays of tables are not supported");
            }
            cur = p.dotted()?;
            p.sp();
            if p.s.get(p.i) != Some(&b']') {
                return err(p.line, "expected ] after table name");
            }
            p.i += 1;
            p.eol()?;
            if doc.contains_key(&cur) && !doc[&cur].is_empty() {
                return err(p.line, format!("table [{}] defined twice", cur.join(".")));
            }
            doc.entry(cur.clone()).or_default();
            continue;
        }
        let line = p.line;
        let k = p.dotted()?;
        p.sp();
        if p.s.get(p.i) != Some(&b'=') {
            return err(p.line, "expected = after key");
        }
        p.i += 1;
        let v = p.value()?;
        p.eol()?;
        let (mut table, key) = (cur.clone(), k.last().unwrap().clone());
        table.extend(k[..k.len() - 1].iter().cloned());
        let t = doc.entry(table).or_default();
        if t.insert(key.clone(), (v, line)).is_some() {
            return err(line, format!("duplicate key {key:?}"));
        }
    }
    Ok(doc)
}

#[derive(Clone, Debug, PartialEq)]
pub enum TableAction {
    Rewrite,
    Truncate,
    Keep,
}

#[derive(Clone, Debug, Default)]
pub struct Config {
    pub key_env: Option<String>,
    /// Column-name rules for any table.
    pub columns: BTreeMap<String, Transform>,
    /// Per-table rules, keyed by lowercase table name as written (`public.users` or `users`).
    pub tables: BTreeMap<String, TableRules>,
}

#[derive(Clone, Debug)]
pub struct TableRules {
    pub action: TableAction,
    pub columns: BTreeMap<String, Transform>,
}

impl Config {
    pub fn parse(src: &str) -> Result<Config, String> {
        let doc = parse_toml(src).map_err(|e| e.to_string())?;
        let mut cfg = Config::default();
        for (path, entries) in &doc {
            let p: Vec<&str> = path.iter().map(|s| s.as_str()).collect();
            match p.as_slice() {
                [] => {
                    if let Some((k, (_, line))) = entries.iter().next() {
                        return Err(format!(
                            "line {line}: key {k:?} must be inside a section ([options], [columns] or [tables.NAME])"
                        ));
                    }
                }
                ["options"] => {
                    for (k, (v, line)) in entries {
                        match (k.as_str(), v) {
                            ("key_env", TomlValue::Str(s)) => cfg.key_env = Some(s.clone()),
                            _ => return Err(format!("line {line}: unknown option {k:?}")),
                        }
                    }
                }
                ["columns"] => {
                    for (k, (v, line)) in entries {
                        cfg.columns.insert(k.to_ascii_lowercase(), transform_of(v, *line)?);
                    }
                }
                ["tables"] => {
                    if let Some((k, (_, line))) = entries.iter().next() {
                        return Err(format!("line {line}: {k:?} needs a table section, e.g. [tables.users]"));
                    }
                }
                ["tables", rest @ ..] => {
                    let name = rest.join(".").to_ascii_lowercase();
                    let mut rules = TableRules { action: TableAction::Rewrite, columns: BTreeMap::new() };
                    for (k, (v, line)) in entries {
                        if k == "@table" {
                            rules.action = match v {
                                TomlValue::Str(s) if s == "truncate" => TableAction::Truncate,
                                TomlValue::Str(s) if s == "keep" => TableAction::Keep,
                                TomlValue::Str(s) if s == "rewrite" => TableAction::Rewrite,
                                _ => {
                                    return Err(format!(
                                        "line {line}: \"@table\" must be \"truncate\", \"keep\" or \"rewrite\""
                                    ))
                                }
                            };
                        } else {
                            rules.columns.insert(k.to_ascii_lowercase(), transform_of(v, *line)?);
                        }
                    }
                    cfg.tables.insert(name, rules);
                }
                other => return Err(format!("unknown section [{}]", other.join("."))),
            }
        }
        Ok(cfg)
    }

    /// Find table rules by qualified name first, then by bare table name.
    pub fn table(&self, parts: &[String]) -> Option<&TableRules> {
        let full = parts.join(".").to_ascii_lowercase();
        if let Some(t) = self.tables.get(&full) {
            return Some(t);
        }
        let bare = parts.last()?.to_ascii_lowercase();
        self.tables.get(&bare)
    }
}

fn transform_of(v: &TomlValue, line: usize) -> Result<Transform, String> {
    match v {
        TomlValue::Str(s) => Transform::parse(s).map_err(|e| format!("line {line}: {e}")),
        _ => Err(format!("line {line}: transformer must be a string such as \"email\"")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_config() {
        let src = r#"
# comment
[options]
key_env = "MY_KEY"   # trailing comment

[columns]
email = "email"
"Phone Number" = 'phone'

[tables."public.users"]
full_name = "name"
born = "date:30"

[tables.sessions]
"@table" = "truncate"
"#;
        let c = Config::parse(src).unwrap();
        assert_eq!(c.key_env.as_deref(), Some("MY_KEY"));
        assert_eq!(c.columns["email"], Transform::Email);
        assert_eq!(c.columns["phone number"], Transform::Phone);
        let u = c.table(&["public".into(), "users".into()]).unwrap();
        assert_eq!(u.columns["born"], Transform::Date { max_days: 30 });
        let s = c.table(&["public".into(), "sessions".into()]).unwrap();
        assert_eq!(s.action, TableAction::Truncate);
        assert!(c.table(&["orders".into()]).is_none());
    }

    #[test]
    fn errors_have_lines() {
        let e = Config::parse("[columns]\nemail = \"emial\"\n").unwrap_err();
        assert!(e.contains("line 2") && e.contains("unknown transformer"), "{e}");
        let e = Config::parse("[columns]\nemail = email\n").unwrap_err();
        assert!(e.contains("line 2"), "{e}");
        let e = Config::parse("[columns]\na = \"x\"\na = \"y\"\n").unwrap_err();
        assert!(e.contains("duplicate"), "{e}");
        assert!(Config::parse("[bogus]\n").is_err());
        assert!(Config::parse("email = \"email\"\n").is_err());
        assert!(Config::parse("[tables.t]\n\"@table\" = \"drop\"\n").is_err());
    }

    #[test]
    fn toml_values() {
        let d = parse_toml("[a.b]\nx = [\"1\", 'two',\n  3]\ny = true\nz = 1_000\n").unwrap();
        let t = &d[&vec!["a".to_string(), "b".to_string()]];
        assert_eq!(
            t["x"].0,
            TomlValue::Array(vec![TomlValue::Str("1".into()), TomlValue::Str("two".into()), TomlValue::Int(3)])
        );
        assert_eq!(t["y"].0, TomlValue::Bool(true));
        assert_eq!(t["z"].0, TomlValue::Int(1000));
        assert!(parse_toml("x = \"open\n").is_err());
        assert!(parse_toml("[[arr]]\n").is_err());
    }
}
