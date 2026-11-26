//! Parsers for the statements that carry data in a dump: `CREATE TABLE` (to learn
//! column names), `INSERT ... VALUES` (multi-row, all three dialects) and the
//! PostgreSQL `COPY` header. Values are returned as byte spans into the original
//! statement so a rewrite can splice new literals in and leave everything else intact.

use crate::lexer::Dialect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueKind {
    /// Quoted string. `escapes` is true when backslash escapes apply (MySQL, `E''`).
    Str {
        body_start: usize,
        body_end: usize,
        escapes: bool,
    },
    Num,
    Null,
    /// Anything else (function calls, casts, booleans, blobs): never rewritten.
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Value {
    pub start: usize,
    pub end: usize,
    pub kind: ValueKind,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Insert {
    pub table: Vec<String>,
    pub columns: Option<Vec<String>>,
    pub rows: Vec<Vec<Value>>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CreateTable {
    pub table: Vec<String>,
    pub columns: Vec<(String, String)>,
}

pub fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

/// Skip whitespace, `--`/`#` line comments and `/* */` block comments.
pub fn skip_ws_comments(s: &[u8], mut i: usize) -> usize {
    loop {
        while i < s.len() && s[i].is_ascii_whitespace() {
            i += 1;
        }
        if s[i..].starts_with(b"--") || s[i..].starts_with(b"#") {
            while i < s.len() && s[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if s[i..].starts_with(b"/*") && !s[i..].starts_with(b"/*!") {
            match find(s, i + 2, b"*/") {
                Some(e) => {
                    i = e + 2;
                    continue;
                }
                None => return s.len(),
            }
        }
        return i;
    }
}

fn find(s: &[u8], from: usize, pat: &[u8]) -> Option<usize> {
    if from > s.len() {
        return None;
    }
    s[from..].windows(pat.len()).position(|w| w == pat).map(|p| p + from)
}

struct Cur<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> Cur<'a> {
    fn ws(&mut self) {
        self.i = skip_ws_comments(self.s, self.i);
    }

    fn kw(&mut self, word: &str) -> bool {
        self.ws();
        let w = word.as_bytes();
        let end = self.i + w.len();
        if end <= self.s.len()
            && self.s[self.i..end].eq_ignore_ascii_case(w)
            && (end == self.s.len() || !is_ident_byte(self.s[end]))
        {
            self.i = end;
            true
        } else {
            false
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.s.get(self.i).copied()
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn ident(&mut self) -> Option<String> {
        self.ws();
        let s = self.s;
        let c = *s.get(self.i)?;
        let (open, close) = match c {
            b'"' => (b'"', b'"'),
            b'`' => (b'`', b'`'),
            b'[' => (b'[', b']'),
            _ => (0, 0),
        };
        if open != 0 {
            let mut out = Vec::new();
            let mut j = self.i + 1;
            while j < s.len() {
                if s[j] == close {
                    if s.get(j + 1) == Some(&close) && close != b']' {
                        out.push(close);
                        j += 2;
                        continue;
                    }
                    self.i = j + 1;
                    return Some(String::from_utf8_lossy(&out).into_owned());
                }
                out.push(s[j]);
                j += 1;
            }
            return None;
        }
        let st = self.i;
        while self.i < s.len() && is_ident_byte(s[self.i]) {
            self.i += 1;
        }
        if self.i == st {
            return None;
        }
        Some(String::from_utf8_lossy(&s[st..self.i]).into_owned())
    }

    fn qname(&mut self) -> Option<Vec<String>> {
        let mut parts = vec![self.ident()?];
        loop {
            let save = self.i;
            if self.s.get(self.i) == Some(&b'.') {
                self.i += 1;
                if let Some(p) = self.ident() {
                    parts.push(p);
                    continue;
                }
            }
            self.i = save;
            return Some(parts);
        }
    }

    fn ident_list(&mut self) -> Option<Vec<String>> {
        if !self.eat(b'(') {
            return None;
        }
        let mut cols = Vec::new();
        loop {
            cols.push(self.ident()?);
            if self.eat(b',') {
                continue;
            }
            if self.eat(b')') {
                return Some(cols);
            }
            return None;
        }
    }
}

/// Parse `INSERT [modifiers] INTO name [(cols)] VALUES (...), (...)`. Returns `None`
/// for anything that is not a plain VALUES insert.
pub fn parse_insert(s: &[u8], d: Dialect) -> Option<Insert> {
    let mut c = Cur { s, i: 0 };
    if !c.kw("insert") && !c.kw("replace") {
        return None;
    }
    loop {
        if c.kw("ignore") || c.kw("low_priority") || c.kw("delayed") || c.kw("high_priority") {
            continue;
        }
        if c.kw("or") {
            if !(c.kw("replace") || c.kw("ignore") || c.kw("abort") || c.kw("fail") || c.kw("rollback")) {
                return None;
            }
            continue;
        }
        break;
    }
    if !c.kw("into") {
        return None;
    }
    let table = c.qname()?;
    // Optional alias (`INSERT INTO t AS x`) is rare in dumps; reject to be safe.
    let columns = if c.peek() == Some(b'(') { Some(c.ident_list()?) } else { None };
    if !(c.kw("values") || c.kw("value")) {
        return None;
    }
    let mut rows = Vec::new();
    loop {
        if !c.eat(b'(') {
            break;
        }
        let mut row = Vec::new();
        if c.peek() == Some(b')') {
            c.i += 1;
            rows.push(row);
        } else {
            loop {
                let v = parse_value(s, &mut c.i, d)?;
                row.push(v);
                if c.eat(b',') {
                    continue;
                }
                if c.eat(b')') {
                    break;
                }
                return None;
            }
            rows.push(row);
        }
        if !c.eat(b',') {
            break;
        }
    }
    if rows.is_empty() {
        return None;
    }
    Some(Insert { table, columns, rows })
}

fn parse_value(s: &[u8], i: &mut usize, d: Dialect) -> Option<Value> {
    *i = skip_ws_comments(s, *i);
    let start = *i;
    let c = *s.get(start)?;
    // Plain or prefixed string literal.
    let (quote_at, escapes, rewritable) = if c == b'\'' {
        (Some(start), d.backslash_strings(), true)
    } else if (c == b'E' || c == b'e') && s.get(start + 1) == Some(&b'\'') {
        (Some(start + 1), true, true)
    } else if (c == b'N' || c == b'n') && s.get(start + 1) == Some(&b'\'') {
        (Some(start + 1), d.backslash_strings(), true)
    } else if (c == b'X' || c == b'x' || c == b'B' || c == b'b') && s.get(start + 1) == Some(&b'\'') {
        (Some(start + 1), false, false)
    } else if c == b'"' && d == Dialect::MySql {
        (Some(start), true, true)
    } else {
        (None, false, false)
    };
    if let Some(q) = quote_at {
        let qc = s[q];
        let body_start = q + 1;
        let mut j = body_start;
        loop {
            let b = *s.get(j)?;
            if escapes && b == b'\\' {
                j += 2;
                continue;
            }
            if b == qc {
                if s.get(j + 1) == Some(&qc) {
                    j += 2;
                    continue;
                }
                break;
            }
            j += 1;
        }
        let body_end = j;
        *i = j + 1;
        // A cast suffix such as `'2024-01-01'::date` keeps the value rewritable.
        let after = *i;
        let mut k = after;
        let tail = skip_to_value_end(s, &mut k)?;
        *i = tail;
        let kind = if rewritable && (tail == after || s[after..].starts_with(b"::")) {
            ValueKind::Str { body_start, body_end, escapes }
        } else {
            ValueKind::Other
        };
        return Some(Value { start, end: tail, kind });
    }
    // MySQL charset introducers such as _binary'..' / _utf8mb4'..' : leave alone.
    let mut k = start;
    let end = skip_to_value_end(s, &mut k)?;
    let raw = trim_ascii(&s[start..end]);
    *i = end;
    let kind = if raw.eq_ignore_ascii_case(b"null") {
        ValueKind::Null
    } else if is_number(raw) {
        ValueKind::Num
    } else {
        ValueKind::Other
    };
    Some(Value { start, end: start + raw.len(), kind })
}

/// Advance past one value expression: stop at a top-level `,` or `)`.
fn skip_to_value_end(s: &[u8], k: &mut usize) -> Option<usize> {
    let mut depth = 0i32;
    while *k < s.len() {
        let b = s[*k];
        match b {
            b'\'' | b'"' | b'`' => {
                let q = b;
                *k += 1;
                while *k < s.len() {
                    if s[*k] == b'\\' && q != b'`' {
                        // Conservative: treat backslash as escape for skipping purposes only
                        // inside non-rewritable expressions.
                        *k += 2;
                        continue;
                    }
                    if s[*k] == q {
                        break;
                    }
                    *k += 1;
                }
            }
            b'(' => depth += 1,
            b')' | b',' if depth == 0 => {
                let mut e = *k;
                while e > 0 && s[e - 1].is_ascii_whitespace() {
                    e -= 1;
                }
                return Some(e);
            }
            b')' => depth -= 1,
            _ => {}
        }
        *k += 1;
    }
    None
}

fn trim_ascii(s: &[u8]) -> &[u8] {
    let mut a = 0;
    let mut b = s.len();
    while a < b && s[a].is_ascii_whitespace() {
        a += 1;
    }
    while b > a && s[b - 1].is_ascii_whitespace() {
        b -= 1;
    }
    &s[a..b]
}

pub fn is_number(s: &[u8]) -> bool {
    let mut i = 0;
    if s.first() == Some(&b'-') || s.first() == Some(&b'+') {
        i = 1;
    }
    let ds = i;
    while i < s.len() && s[i].is_ascii_digit() {
        i += 1;
    }
    let mut digits = i - ds;
    if i < s.len() && s[i] == b'.' {
        i += 1;
        let fs = i;
        while i < s.len() && s[i].is_ascii_digit() {
            i += 1;
        }
        digits += i - fs;
    }
    if digits == 0 {
        return false;
    }
    if i < s.len() && (s[i] == b'e' || s[i] == b'E') {
        i += 1;
        if i < s.len() && (s[i] == b'-' || s[i] == b'+') {
            i += 1;
        }
        let es = i;
        while i < s.len() && s[i].is_ascii_digit() {
            i += 1;
        }
        if i == es {
            return false;
        }
    }
    i == s.len()
}

/// Decode the body of a string literal into raw bytes.
pub fn decode_str(body: &[u8], quote: u8, escapes: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        let b = body[i];
        if b == quote && body.get(i + 1) == Some(&quote) {
            out.push(quote);
            i += 2;
            continue;
        }
        if escapes && b == b'\\' && i + 1 < body.len() {
            let n = body[i + 1];
            i += 2;
            match n {
                b'0' if !body.get(i).is_some_and(|c| c.is_ascii_digit()) => out.push(0),
                b'n' => out.push(b'\n'),
                b'r' => out.push(b'\r'),
                b't' => out.push(b'\t'),
                b'b' => out.push(8),
                b'f' => out.push(12),
                b'Z' => out.push(26),
                b'0'..=b'7' => {
                    let mut v = (n - b'0') as u32;
                    let mut k = 0;
                    while k < 2 && i < body.len() && (b'0'..=b'7').contains(&body[i]) {
                        v = v * 8 + (body[i] - b'0') as u32;
                        i += 1;
                        k += 1;
                    }
                    out.push(v as u8);
                }
                b'x' => {
                    let mut v = 0u32;
                    let mut k = 0;
                    while k < 2 && i < body.len() && body[i].is_ascii_hexdigit() {
                        v = v * 16 + (body[i] as char).to_digit(16).unwrap();
                        i += 1;
                        k += 1;
                    }
                    if k == 0 {
                        out.push(b'x');
                    } else {
                        out.push(v as u8);
                    }
                }
                other => out.push(other),
            }
            continue;
        }
        out.push(b);
        i += 1;
    }
    out
}

/// Encode bytes as a literal body for the given quote style.
pub fn encode_str(val: &[u8], quote: u8, escapes: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(val.len() + 2);
    for &b in val {
        match b {
            b'\\' if escapes => out.extend_from_slice(b"\\\\"),
            b'\n' if escapes => out.extend_from_slice(b"\\n"),
            b'\r' if escapes => out.extend_from_slice(b"\\r"),
            0 if escapes => out.extend_from_slice(b"\\0"),
            26 if escapes => out.extend_from_slice(b"\\Z"),
            b'\'' | b'"' if escapes => {
                out.push(b'\\');
                out.push(b);
            }
            _ if b == quote => {
                out.push(quote);
                out.push(quote);
            }
            _ => out.push(b),
        }
    }
    out
}

/// Parse `CREATE TABLE name (col type, ..., constraints)`.
pub fn parse_create_table(s: &[u8]) -> Option<CreateTable> {
    let mut c = Cur { s, i: 0 };
    if !c.kw("create") {
        return None;
    }
    loop {
        if c.kw("unlogged") || c.kw("temporary") || c.kw("temp") || c.kw("global") || c.kw("local") {
            continue;
        }
        break;
    }
    if !c.kw("table") {
        return None;
    }
    if c.kw("if") && !(c.kw("not") && c.kw("exists")) {
        return None;
    }
    let table = c.qname()?;
    if !c.eat(b'(') {
        return None;
    }
    let mut columns = Vec::new();
    loop {
        c.ws();
        let item_start = c.i;
        // Find end of this item: top-level ',' or the closing ')'.
        let mut k = c.i;
        let mut depth = 0i32;
        let mut end = None;
        while k < s.len() {
            match s[k] {
                b'\'' | b'"' | b'`' => {
                    let q = s[k];
                    k += 1;
                    while k < s.len() && s[k] != q {
                        k += 1;
                    }
                }
                b'(' => depth += 1,
                b')' if depth == 0 => {
                    end = Some((k, true));
                    break;
                }
                b')' => depth -= 1,
                b',' if depth == 0 => {
                    end = Some((k, false));
                    break;
                }
                _ => {}
            }
            k += 1;
        }
        let (item_end, last) = end?;
        let mut ic = Cur { s: &s[..item_end], i: item_start };
        let is_constraint = [
            "constraint",
            "primary",
            "unique",
            "key",
            "index",
            "foreign",
            "check",
            "fulltext",
            "spatial",
            "exclude",
            "like",
        ]
        .iter()
        .any(|w| {
            let save = ic.i;
            let hit = ic.kw(w);
            ic.i = save;
            hit
        });
        if !is_constraint {
            if let Some(name) = ic.ident() {
                ic.ws();
                let ty = String::from_utf8_lossy(trim_ascii(&s[ic.i..item_end])).into_owned();
                columns.push((name, ty));
            }
        }
        c.i = item_end + 1;
        if last {
            break;
        }
    }
    Some(CreateTable { table, columns })
}

/// Parse `COPY name [(cols)] FROM stdin`.
pub fn parse_copy(s: &[u8]) -> Option<(Vec<String>, Option<Vec<String>>)> {
    let mut c = Cur { s, i: 0 };
    if !c.kw("copy") {
        return None;
    }
    let table = c.qname()?;
    let cols = if c.peek() == Some(b'(') { Some(c.ident_list()?) } else { None };
    if !c.kw("from") || !c.kw("stdin") {
        return None;
    }
    Some((table, cols))
}

/// First keyword of a statement, lowercased (for statistics and dispatch).
pub fn first_keyword(s: &[u8]) -> String {
    let i = skip_ws_comments(s, 0);
    let mut j = i;
    while j < s.len() && s[j].is_ascii_alphabetic() {
        j += 1;
    }
    String::from_utf8_lossy(&s[i..j]).to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text<'a>(s: &'a [u8], v: &Value) -> &'a str {
        std::str::from_utf8(&s[v.start..v.end]).unwrap()
    }

    #[test]
    fn postgres_column_insert() {
        let s = b"INSERT INTO public.users (id, email, note) VALUES (1, 'a@b.co', NULL), (2, 'x''y', now());";
        let ins = parse_insert(s, Dialect::Postgres).unwrap();
        assert_eq!(ins.table, vec!["public", "users"]);
        assert_eq!(ins.columns.as_deref().unwrap(), ["id", "email", "note"]);
        assert_eq!(ins.rows.len(), 2);
        assert_eq!(ins.rows[0][0].kind, ValueKind::Num);
        assert!(matches!(ins.rows[0][1].kind, ValueKind::Str { .. }));
        assert_eq!(ins.rows[0][2].kind, ValueKind::Null);
        assert_eq!(text(s, &ins.rows[1][1]), "'x''y'");
        assert_eq!(ins.rows[1][2].kind, ValueKind::Other);
    }

    #[test]
    fn mysql_extended_insert_with_escapes() {
        let s =
            b"INSERT INTO `shop`.`customers` VALUES (1,'O\\'Brien','a\\\\b',_binary 'x',-2.5e3),(2,\"q\",'',NULL,0);";
        let ins = parse_insert(s, Dialect::MySql).unwrap();
        assert_eq!(ins.table, vec!["shop", "customers"]);
        assert!(ins.columns.is_none());
        assert_eq!(ins.rows.len(), 2);
        if let ValueKind::Str { body_start, body_end, escapes } = ins.rows[0][1].kind {
            assert!(escapes);
            assert_eq!(decode_str(&s[body_start..body_end], b'\'', true), b"O'Brien");
        } else {
            panic!()
        }
        assert_eq!(ins.rows[0][3].kind, ValueKind::Other);
        assert_eq!(ins.rows[0][4].kind, ValueKind::Num);
        assert!(matches!(ins.rows[1][1].kind, ValueKind::Str { .. }));
    }

    #[test]
    fn sqlite_insert_and_cast_suffix() {
        let s = b"INSERT INTO \"people\" VALUES(7,'Ada','2024-01-02'::date,X'00ff');";
        let ins = parse_insert(s, Dialect::Sqlite).unwrap();
        assert_eq!(ins.table, vec!["people"]);
        assert!(matches!(ins.rows[0][2].kind, ValueKind::Str { .. }));
        assert_eq!(ins.rows[0][3].kind, ValueKind::Other);
    }

    #[test]
    fn rejects_insert_select_and_garbage() {
        assert!(parse_insert(b"INSERT INTO t SELECT * FROM u;", Dialect::Postgres).is_none());
        assert!(parse_insert(b"INSERT INTO t VALUES (1, 'unterminated);", Dialect::Postgres).is_none());
        assert!(parse_insert(b"UPDATE t SET a=1;", Dialect::Postgres).is_none());
    }

    #[test]
    fn on_conflict_tail_is_ignored() {
        let s = b"INSERT OR REPLACE INTO t (a) VALUES ('x') ON CONFLICT DO NOTHING;";
        let ins = parse_insert(s, Dialect::Sqlite).unwrap();
        assert_eq!(ins.rows.len(), 1);
    }

    #[test]
    fn string_codec_roundtrip() {
        for (val, q, e) in
            [(&b"it's\\ok\nnew"[..], b'\'', true), (&b"it's\\ok\nnew"[..], b'\'', false), (&b"\"q\""[..], b'"', true)]
        {
            let enc = encode_str(val, q, e);
            assert_eq!(decode_str(&enc, q, e), val);
        }
        assert_eq!(decode_str(b"\\x41\\101\\u", b'\'', true), b"AAu");
    }

    #[test]
    fn create_table_columns() {
        let s = b"CREATE TABLE IF NOT EXISTS public.users (\n    id integer NOT NULL,\n    \"Email\" character varying(255) DEFAULT 'a,b',\n    price numeric(10,2),\n    CONSTRAINT users_pk PRIMARY KEY (id)\n);";
        let ct = parse_create_table(s).unwrap();
        assert_eq!(ct.table, vec!["public", "users"]);
        let names: Vec<_> = ct.columns.iter().map(|c| c.0.as_str()).collect();
        assert_eq!(names, ["id", "Email", "price"]);
        assert!(ct.columns[2].1.starts_with("numeric(10,2)"));
        let m = b"CREATE TABLE `orders` (\n  `id` int NOT NULL,\n  `ship_to` varchar(80),\n  PRIMARY KEY (`id`),\n  KEY `ix` (`ship_to`)\n) ENGINE=InnoDB;";
        let ct = parse_create_table(m).unwrap();
        assert_eq!(ct.columns.len(), 2);
    }

    #[test]
    fn copy_header() {
        let (t, c) = parse_copy(b"COPY public.users (id, email) FROM stdin;\n").unwrap();
        assert_eq!(t, vec!["public", "users"]);
        assert_eq!(c.unwrap(), vec!["id", "email"]);
        assert!(parse_copy(b"COPY t TO stdout;").is_none());
    }

    #[test]
    fn numbers() {
        for ok in ["1", "-2", "3.5", ".5", "1e10", "-1.2E-3"] {
            assert!(is_number(ok.as_bytes()), "{ok}");
        }
        for bad in ["", "-", "1e", "abc", "1.2.3", "0x10"] {
            assert!(!is_number(bad.as_bytes()), "{bad}");
        }
    }
}
