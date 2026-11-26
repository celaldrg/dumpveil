//! Streaming splitter that turns a SQL dump into events: whole statements, and the
//! data rows of PostgreSQL `COPY ... FROM stdin` blocks. It never loads the dump into
//! memory and it is byte-exact: concatenating every event reproduces the input.

use std::io::{self, BufRead};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    Postgres,
    MySql,
    Sqlite,
}

impl Dialect {
    pub fn name(self) -> &'static str {
        match self {
            Dialect::Postgres => "postgres",
            Dialect::MySql => "mysql",
            Dialect::Sqlite => "sqlite",
        }
    }

    pub fn parse(s: &str) -> Option<Dialect> {
        match s.to_ascii_lowercase().as_str() {
            "postgres" | "postgresql" | "pg" => Some(Dialect::Postgres),
            "mysql" | "mariadb" => Some(Dialect::MySql),
            "sqlite" | "sqlite3" => Some(Dialect::Sqlite),
            _ => None,
        }
    }

    /// Backslash is an escape character inside every quoted string (MySQL default).
    pub fn backslash_strings(self) -> bool {
        self == Dialect::MySql
    }

    /// Guess the dialect from the first bytes of a dump.
    pub fn sniff(head: &[u8]) -> Dialect {
        let h = String::from_utf8_lossy(head);
        let lower = h.to_ascii_lowercase();
        if lower.contains("postgresql database dump")
            || lower.contains("standard_conforming_strings")
            || lower.contains("from stdin;")
            || lower.contains("pg_catalog.")
        {
            return Dialect::Postgres;
        }
        if lower.contains("mysql dump") || lower.contains("mariadb dump") || h.contains("/*!40") || h.contains('`') {
            return Dialect::MySql;
        }
        if lower.contains("pragma foreign_keys") || lower.contains("begin transaction;") || lower.contains("sqlite") {
            return Dialect::Sqlite;
        }
        Dialect::Postgres
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    /// A complete statement (or a run of comments/blank lines between statements),
    /// including its terminating `;` and trailing whitespace on the same line.
    Stmt(Vec<u8>),
    /// One data line of a `COPY ... FROM stdin` block, including its newline.
    CopyRow(Vec<u8>),
    /// The `\.` terminator line of a COPY block.
    CopyEnd(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Normal,
    Single { escapes: bool },
    Double { escapes: bool },
    Backtick,
    Bracket,
    LineComment,
    BlockComment,
    Dollar,
}

pub struct Reader<R: BufRead> {
    inner: R,
    dialect: Dialect,
    state: State,
    dollar_tag: Vec<u8>,
    stmt: Vec<u8>,
    pending: Vec<u8>,
    in_copy: bool,
    line_no: u64,
    stmt_start_line: u64,
    eof: bool,
}

impl<R: BufRead> Reader<R> {
    pub fn new(inner: R, dialect: Dialect) -> Self {
        Reader {
            inner,
            dialect,
            state: State::Normal,
            dollar_tag: Vec::new(),
            stmt: Vec::new(),
            pending: Vec::new(),
            in_copy: false,
            line_no: 0,
            stmt_start_line: 1,
            eof: false,
        }
    }

    /// 1-based line on which the statement most recently returned started.
    pub fn stmt_line(&self) -> u64 {
        self.stmt_start_line
    }

    pub fn next_event(&mut self) -> io::Result<Option<Event>> {
        loop {
            if self.pending.is_empty() {
                if self.eof {
                    if self.stmt.is_empty() {
                        return Ok(None);
                    }
                    // Unterminated trailing statement: hand it out as-is.
                    self.state = State::Normal;
                    return Ok(Some(Event::Stmt(std::mem::take(&mut self.stmt))));
                }
                let n = self.inner.read_until(b'\n', &mut self.pending)?;
                if n == 0 {
                    self.eof = true;
                    continue;
                }
                self.line_no += 1;
            }

            if self.in_copy {
                let line = std::mem::take(&mut self.pending);
                if trim_eol(&line) == b"\\." {
                    self.in_copy = false;
                    return Ok(Some(Event::CopyEnd(line)));
                }
                return Ok(Some(Event::CopyRow(line)));
            }

            if self.stmt.is_empty() {
                self.stmt_start_line = self.line_no;
                // Blank lines and whole-line comments between statements pass straight through.
                let t = trim_start(&self.pending);
                if t.is_empty()
                    || t.starts_with(b"\\")
                    || t == b"\n"
                    || t == b"\r\n"
                    || t.starts_with(b"--")
                    || (self.dialect == Dialect::MySql && t.starts_with(b"#"))
                {
                    return Ok(Some(Event::Stmt(std::mem::take(&mut self.pending))));
                }
            }

            let line = std::mem::take(&mut self.pending);
            match self.scan(&line) {
                Some(end) => {
                    // Statement ends at `end` (exclusive, after ';'). Keep trailing
                    // whitespace of the line with it; anything else starts the next one.
                    let rest = &line[end..];
                    let mut out = std::mem::take(&mut self.stmt);
                    if rest.iter().all(|b| b.is_ascii_whitespace()) {
                        out.extend_from_slice(&line);
                    } else {
                        out.extend_from_slice(&line[..end]);
                        self.pending = rest.to_vec();
                    }
                    if is_copy_from_stdin(&out) {
                        self.in_copy = true;
                    }
                    return Ok(Some(Event::Stmt(out)));
                }
                None => {
                    self.stmt.extend_from_slice(&line);
                }
            }
        }
    }

    /// Advance the lexer state over `line`; return the index just past a top-level `;`.
    fn scan(&mut self, line: &[u8]) -> Option<usize> {
        let bs = self.dialect.backslash_strings();
        let mut i = 0;
        while i < line.len() {
            let c = line[i];
            match self.state {
                State::Normal => match c {
                    b';' => {
                        self.state = State::Normal;
                        return Some(i + 1);
                    }
                    b'\'' => {
                        let e = bs || is_e_prefix(line, i, &self.stmt);
                        self.state = State::Single { escapes: e };
                    }
                    b'"' => {
                        // In MySQL a double-quoted token is a string (with escapes);
                        // elsewhere it is an identifier.
                        self.state = State::Double { escapes: bs };
                    }
                    b'`' if self.dialect != Dialect::Postgres => self.state = State::Backtick,
                    b'[' if self.dialect == Dialect::Sqlite => self.state = State::Bracket,
                    b'-' if line.get(i + 1) == Some(&b'-') => {
                        self.state = State::LineComment;
                        i += 1;
                    }
                    b'#' if self.dialect == Dialect::MySql => self.state = State::LineComment,
                    b'/' if line.get(i + 1) == Some(&b'*') => {
                        self.state = State::BlockComment;
                        i += 1;
                    }
                    b'$' if self.dialect == Dialect::Postgres => {
                        if let Some(tag_end) = dollar_tag_end(line, i) {
                            // Avoid treating `$1` placeholders or identifiers with `$` as quotes.
                            let prev_ident = i > 0 && is_ident_byte(line[i - 1]);
                            if !prev_ident {
                                self.dollar_tag = line[i..=tag_end].to_vec();
                                self.state = State::Dollar;
                                i = tag_end;
                            }
                        }
                    }
                    _ => {}
                },
                State::Single { escapes } => {
                    if escapes && c == b'\\' {
                        i += 1;
                    } else if c == b'\'' {
                        self.state = State::Normal;
                    }
                }
                State::Double { escapes } => {
                    if escapes && c == b'\\' {
                        i += 1;
                    } else if c == b'"' {
                        self.state = State::Normal;
                    }
                }
                State::Backtick => {
                    if c == b'`' {
                        self.state = State::Normal;
                    }
                }
                State::Bracket => {
                    if c == b']' {
                        self.state = State::Normal;
                    }
                }
                State::LineComment => {
                    if c == b'\n' {
                        self.state = State::Normal;
                    }
                }
                State::BlockComment => {
                    if c == b'*' && line.get(i + 1) == Some(&b'/') {
                        self.state = State::Normal;
                        i += 1;
                    }
                }
                State::Dollar => {
                    if c == b'$' && line[i..].starts_with(&self.dollar_tag) {
                        i += self.dollar_tag.len() - 1;
                        self.state = State::Normal;
                    }
                }
            }
            i += 1;
        }
        None
    }
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// PostgreSQL `E'...'` strings honour backslash escapes.
fn is_e_prefix(line: &[u8], i: usize, prev: &[u8]) -> bool {
    let before = |k: usize| -> Option<u8> {
        if i >= k {
            Some(line[i - k])
        } else {
            let back = k - i;
            if prev.len() >= back {
                Some(prev[prev.len() - back])
            } else {
                None
            }
        }
    };
    match before(1) {
        Some(b'E') | Some(b'e') => !matches!(before(2), Some(b) if is_ident_byte(b)),
        _ => false,
    }
}

/// `$tag$` starting at `i`: return index of the closing `$` of the tag.
fn dollar_tag_end(line: &[u8], i: usize) -> Option<usize> {
    let mut j = i + 1;
    while j < line.len() {
        let c = line[j];
        if c == b'$' {
            return Some(j);
        }
        if !(c.is_ascii_alphabetic() || c == b'_' || (j > i + 1 && c.is_ascii_digit())) {
            return None;
        }
        j += 1;
    }
    None
}

pub fn trim_eol(line: &[u8]) -> &[u8] {
    let mut end = line.len();
    while end > 0 && (line[end - 1] == b'\n' || line[end - 1] == b'\r') {
        end -= 1;
    }
    &line[..end]
}

pub fn trim_start(s: &[u8]) -> &[u8] {
    let mut i = 0;
    while i < s.len() && (s[i] == b' ' || s[i] == b'\t') {
        i += 1;
    }
    &s[i..]
}

fn is_copy_from_stdin(stmt: &[u8]) -> bool {
    let s = crate::sql::skip_ws_comments(stmt, 0);
    let body = &stmt[s..];
    if body.len() < 5 || !body[..4].eq_ignore_ascii_case(b"copy") || is_ident_byte(body[4]) {
        return false;
    }
    let lower = body.to_ascii_lowercase();
    let t = trim_eol(&lower);
    let t = {
        let mut e = t.len();
        while e > 0 && (t[e - 1] == b';' || t[e - 1].is_ascii_whitespace()) {
            e -= 1;
        }
        &t[..e]
    };
    t.ends_with(b"from stdin") || t.windows(11).any(|w| w == b"from stdin ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(src: &str, d: Dialect) -> Vec<Event> {
        let mut r = Reader::new(src.as_bytes(), d);
        let mut v = Vec::new();
        while let Some(e) = r.next_event().unwrap() {
            v.push(e);
        }
        v
    }

    fn concat(evs: &[Event]) -> String {
        let mut out = Vec::new();
        for e in evs {
            match e {
                Event::Stmt(b) | Event::CopyRow(b) | Event::CopyEnd(b) => out.extend_from_slice(b),
            }
        }
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn splits_statements_and_is_lossless() {
        let src =
            "-- header\n\nCREATE TABLE t (a text);\nINSERT INTO t VALUES ('x;y'), ('it''s');\nSELECT 1; SELECT 2;\n";
        let ev = events(src, Dialect::Postgres);
        assert_eq!(concat(&ev), src);
        let stmts: Vec<_> = ev
            .iter()
            .filter_map(|e| if let Event::Stmt(b) = e { Some(String::from_utf8_lossy(b).to_string()) } else { None })
            .collect();
        assert!(stmts.iter().any(|s| s.starts_with("INSERT INTO t VALUES ('x;y'), ('it''s');")));
        assert!(stmts.iter().any(|s| s == "SELECT 1;"));
        assert!(stmts.iter().any(|s| s == " SELECT 2;\n"));
    }

    #[test]
    fn copy_block_rows() {
        let src = "COPY public.u (id, email) FROM stdin;\n1\ta@b.co\n2\t\\N\n\\.\nSELECT 1;\n";
        let ev = events(src, Dialect::Postgres);
        assert_eq!(concat(&ev), src);
        assert!(matches!(&ev[1], Event::CopyRow(r) if r == b"1\ta@b.co\n"));
        assert!(matches!(&ev[3], Event::CopyEnd(_)));
        assert!(matches!(&ev[4], Event::Stmt(_)));
    }

    #[test]
    fn mysql_backslash_quotes_do_not_end_strings() {
        let src = "INSERT INTO `t` VALUES ('a\\';b'),(\"c;\\\"d\");\nINSERT INTO `t` VALUES ('e');\n";
        let ev = events(src, Dialect::MySql);
        assert_eq!(ev.len(), 2);
        assert_eq!(concat(&ev), src);
    }

    #[test]
    fn postgres_standard_strings_treat_backslash_literally() {
        let src = "INSERT INTO t VALUES ('C:\\');\nINSERT INTO t VALUES (E'a\\';b');\n";
        let ev = events(src, Dialect::Postgres);
        assert_eq!(ev.len(), 2, "{ev:?}");
    }

    #[test]
    fn dollar_quoted_function_bodies() {
        let src =
            "CREATE FUNCTION f() RETURNS int AS $body$\nBEGIN; RETURN 1; END;\n$body$ LANGUAGE plpgsql;\nSELECT $1;\n";
        let ev = events(src, Dialect::Postgres);
        assert_eq!(ev.len(), 2, "{ev:?}");
        assert_eq!(concat(&ev), src);
    }

    #[test]
    fn mysql_conditional_comments_and_hash_comments() {
        let src = "/*!40101 SET NAMES utf8mb4 */;\n# note; here\nINSERT INTO `t` VALUES (1);\n";
        let ev = events(src, Dialect::MySql);
        assert_eq!(ev.len(), 3);
    }

    #[test]
    fn multiline_strings_and_unterminated_tail() {
        let src = "INSERT INTO t VALUES ('line1\nline2;still');\nSELECT 1";
        let ev = events(src, Dialect::Sqlite);
        assert_eq!(ev.len(), 2);
        assert_eq!(concat(&ev), src);
    }

    #[test]
    fn psql_meta_commands_stand_alone() {
        // pg_dump 17.6+/16.10+ wraps dumps in \restrict ... \unrestrict.
        let src = "\\restrict AbC123\nSET x = 1;\nCOPY t (a) FROM stdin;\n1\n\\.\n\\unrestrict AbC123\n";
        let ev = events(src, Dialect::Postgres);
        assert_eq!(ev.len(), 6, "{ev:?}");
        assert!(matches!(&ev[0], Event::Stmt(b) if b == b"\\restrict AbC123\n"));
        assert!(matches!(&ev[3], Event::CopyRow(_)));
    }

    #[test]
    fn sniffing() {
        assert_eq!(Dialect::sniff(b"--\n-- PostgreSQL database dump\n"), Dialect::Postgres);
        assert_eq!(Dialect::sniff(b"-- MySQL dump 10.13\n"), Dialect::MySql);
        assert_eq!(Dialect::sniff(b"PRAGMA foreign_keys=OFF;\nBEGIN TRANSACTION;\n"), Dialect::Sqlite);
    }
}

#[cfg(test)]
mod fuzz {
    use super::*;

    /// Property: whatever bytes go in, concatenating the events gives them back.
    #[test]
    fn lossless_on_random_input() {
        let alphabet: &[u8] = b"ab ;'\"`$-/*\n\\#()[],.E1\t";
        let mut seed: u64 = 0x9e3779b97f4a7c15;
        for _ in 0..3000 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let len = (seed % 200) as usize;
            let mut s = Vec::with_capacity(len);
            let mut x = seed;
            for _ in 0..len {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                s.push(alphabet[(x >> 33) as usize % alphabet.len()]);
            }
            for d in [Dialect::Postgres, Dialect::MySql, Dialect::Sqlite] {
                let mut r = Reader::new(&s[..], d);
                let mut out = Vec::new();
                while let Some(e) = r.next_event().unwrap() {
                    match e {
                        Event::Stmt(b) | Event::CopyRow(b) | Event::CopyEnd(b) => out.extend(b),
                    }
                }
                assert_eq!(out, s, "{:?} {:?}", d, String::from_utf8_lossy(&s));
            }
        }
    }
}
