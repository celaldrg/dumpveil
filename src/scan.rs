//! Profiling pass: stream the dump, sample every column's values, run the detectors,
//! and turn the evidence into findings with a confidence and a suggested transformer.
//! The same pass powers `verify`, which only counts values that are real PII and
//! not one of dumpveil's recognisable fakes.

use crate::copy;
use crate::detect::{self, Kind};
use crate::lexer::{Dialect, Event, Reader};
use crate::schema::{display_name, Schema};
use crate::sql::{self, ValueKind};
use std::collections::{BTreeMap, HashMap};
use std::io::{self, BufRead};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Conf {
    Low,
    Medium,
    High,
}

impl Conf {
    pub fn label(self) -> &'static str {
        match self {
            Conf::Low => "low",
            Conf::Medium => "medium",
            Conf::High => "high",
        }
    }
    pub fn parse(s: &str) -> Option<Conf> {
        match s {
            "low" => Some(Conf::Low),
            "medium" => Some(Conf::Medium),
            "high" => Some(Conf::High),
            _ => None,
        }
    }
}

#[derive(Default, Clone, Debug)]
pub struct Profile {
    pub table: String,
    pub column: String,
    pub col_type: String,
    pub values: u64,
    pub nulls: u64,
    pub sampled: u64,
    pub kinds: BTreeMap<Kind, u64>,
    pub embedded: u64,
    pub embedded_kinds: BTreeMap<Kind, u64>,
    pub name_like: u64,
    pub date_like: u64,
    pub numeric: u64,
    pub empty: u64,
    pub fakes: u64,
    /// Real (non-fake) PII hits: full values plus embedded matches.
    pub leaks: BTreeMap<Kind, u64>,
    pub leak_examples: BTreeMap<Kind, String>,
    pub example: Option<String>,
}

impl Profile {
    fn observe(&mut self, v: &str, limit: u64) {
        self.values += 1;
        if limit != 0 && self.sampled >= limit {
            return;
        }
        self.sampled += 1;
        let t = v.trim();
        if t.is_empty() {
            self.empty += 1;
            return;
        }
        if sql::is_number(t.as_bytes()) {
            self.numeric += 1;
        }
        if t.len() >= 10
            && t.as_bytes()[4] == b'-'
            && t.as_bytes()[7] == b'-'
            && t[..4].bytes().all(|c| c.is_ascii_digit())
        {
            self.date_like += 1;
        }
        if detect::looks_like_name(t) {
            self.name_like += 1;
        }
        if let Some(k) = detect::classify_value(t) {
            *self.kinds.entry(k).or_default() += 1;
            if detect::is_known_fake(k, t) {
                self.fakes += 1;
            } else {
                *self.leaks.entry(k).or_default() += 1;
                self.leak_examples.entry(k).or_insert_with(|| detect::mask(t));
            }
            if self.example.is_none() {
                self.example = Some(detect::mask(t));
            }
            return;
        }
        if t.len() < 7 {
            return;
        }
        let ms = detect::find_embedded(t);
        if !ms.is_empty() {
            self.embedded += 1;
            for m in &ms {
                *self.embedded_kinds.entry(m.kind).or_default() += 1;
                let frag = &t[m.start..m.end];
                if !detect::is_known_fake(m.kind, frag) {
                    *self.leaks.entry(m.kind).or_default() += 1;
                    self.leak_examples.entry(m.kind).or_insert_with(|| detect::mask(frag));
                }
            }
            if self.example.is_none() {
                self.example = Some(detect::mask(&t[ms[0].start..ms[0].end]));
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Finding {
    pub table: String,
    pub column: String,
    pub kind: Kind,
    pub conf: Conf,
    pub evidence: String,
    pub transformer: String,
    pub sampled: u64,
    pub example: Option<String>,
}

#[derive(Default, Debug)]
pub struct ScanResult {
    pub dialect: Option<Dialect>,
    pub bytes: u64,
    pub statements: u64,
    pub table_rows: BTreeMap<String, u64>,
    pub profiles: Vec<Profile>,
    pub unparsed_inserts: Vec<(u64, String)>,
    pub unknown_columns: Vec<(u64, String)>,
}

fn kinds_list(m: &BTreeMap<Kind, u64>) -> String {
    let mut v: Vec<_> = m.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1));
    v.iter().map(|(k, _)| k.label()).collect::<Vec<_>>().join(", ")
}

impl ScanResult {
    pub fn findings(&self) -> Vec<Finding> {
        self.profiles.iter().filter_map(classify).collect()
    }
}

pub fn classify(p: &Profile) -> Option<Finding> {
    let sig = detect::classify_column(&p.table, &p.column);
    let s = p.sampled.saturating_sub(p.empty);
    let sf = s.max(1) as f64;
    let (top_kind, top_n) = p.kinds.iter().max_by_key(|(_, n)| **n).map(|(k, n)| (*k, *n)).unwrap_or((Kind::Email, 0));
    let top_ratio = top_n as f64 / sf;
    let emb_ratio = p.embedded as f64 / sf;
    let mk = |kind: Kind, conf: Conf, evidence: String| {
        let mut evidence = evidence;
        if kind.value_verifiable() && p.fakes > 0 && p.leaks.is_empty() {
            evidence.push_str(" · all dumpveil fakes");
        }
        Some(Finding {
            table: p.table.clone(),
            column: p.column.clone(),
            kind,
            conf,
            evidence,
            transformer: kind.transformer().to_string(),
            sampled: s,
            example: p.example.clone(),
        })
    };
    let frac = |n: u64| format!("{n}/{s}");
    match sig {
        Some(Kind::FreeText) => {
            if p.embedded == 0 {
                return None;
            }
            let conf = if emb_ratio >= 0.05 { Conf::High } else { Conf::Medium };
            mk(Kind::FreeText, conf, format!("{} values contain {}", frac(p.embedded), kinds_list(&p.embedded_kinds)))
        }
        Some(k) if k.value_verifiable() => {
            let n = *p.kinds.get(&k).unwrap_or(&0);
            if n as f64 / sf >= 0.3 {
                mk(k, Conf::High, format!("{} values · column name", frac(n)))
            } else if top_ratio >= 0.6 && top_kind != k {
                mk(top_kind, Conf::High, format!("{} values are {}", frac(top_n), top_kind.label()))
            } else if p.embedded > 0 && emb_ratio >= 0.3 {
                mk(
                    Kind::FreeText,
                    Conf::Medium,
                    format!("{} values contain {}", frac(p.embedded), kinds_list(&p.embedded_kinds)),
                )
            } else {
                mk(
                    k,
                    Conf::Medium,
                    if s == 0 {
                        "column name (no values seen)".into()
                    } else {
                        format!("column name · {} values match", frac(n))
                    },
                )
            }
        }
        Some(Kind::Secret) => {
            let n = p.kinds.get(&Kind::Jwt).copied().unwrap_or(0) + p.kinds.get(&Kind::ApiKey).copied().unwrap_or(0);
            if n > 0 {
                mk(Kind::Secret, Conf::High, format!("{} values are tokens · column name", frac(n)))
            } else if p.numeric as f64 / sf > 0.9 {
                None
            } else {
                mk(Kind::Secret, Conf::Medium, "column name".into())
            }
        }
        Some(k @ (Kind::Name | Kind::FirstName | Kind::LastName)) => {
            if p.name_like as f64 / sf >= 0.6 {
                mk(k, Conf::High, format!("{} look like names · column name", frac(p.name_like)))
            } else if p.numeric as f64 / sf > 0.9 {
                None
            } else {
                mk(k, Conf::Medium, "column name".into())
            }
        }
        Some(Kind::BirthDate) => {
            let c = if p.date_like as f64 / sf >= 0.6 { Conf::High } else { Conf::Medium };
            mk(
                Kind::BirthDate,
                c,
                if c == Conf::High {
                    format!("{} are dates · column name", frac(p.date_like))
                } else {
                    "column name".into()
                },
            )
        }
        Some(Kind::Geo) => {
            if s > 0 && (p.numeric as f64 / sf) < 0.6 {
                return None;
            }
            mk(Kind::Geo, Conf::Medium, "column name · numeric".into())
        }
        Some(k) => {
            if s > 0 && p.numeric as f64 / sf > 0.9 && !matches!(k, Kind::Postcode) {
                return None;
            }
            mk(k, Conf::Medium, "column name".into())
        }
        None => {
            if top_n > 0 && top_ratio >= 0.6 {
                let conf = if top_ratio >= 0.9 { Conf::High } else { Conf::Medium };
                mk(top_kind, conf, format!("{} values are {}", frac(top_n), top_kind.label()))
            } else if p.embedded > 0 && emb_ratio >= 0.01 {
                let conf = if emb_ratio >= 0.1 { Conf::Medium } else { Conf::Low };
                mk(
                    Kind::FreeText,
                    conf,
                    format!("{} values contain {}", frac(p.embedded), kinds_list(&p.embedded_kinds)),
                )
            } else {
                None
            }
        }
    }
}

/// A column that fails `verify`.
#[derive(Clone, Debug)]
pub struct Leak {
    pub table: String,
    pub column: String,
    pub kind: Kind,
    pub hits: u64,
    pub sampled: u64,
    pub example: Option<String>,
}

pub fn leaks(r: &ScanResult) -> Vec<Leak> {
    let mut out = Vec::new();
    for p in &r.profiles {
        let sig = detect::classify_column(&p.table, &p.column);
        let s = p.sampled.saturating_sub(p.empty).max(1);
        for (&k, &n) in &p.leaks {
            let ratio = n as f64 / s as f64;
            let flagged = k.strong() || sig == Some(k) || sig == Some(Kind::FreeText) || ratio >= 0.1;
            if flagged && n > 0 {
                out.push(Leak {
                    table: p.table.clone(),
                    column: p.column.clone(),
                    kind: k,
                    hits: n,
                    sampled: s,
                    example: p.leak_examples.get(&k).cloned(),
                });
            }
        }
    }
    out
}

struct Profiles {
    index: HashMap<(String, String), usize>,
    list: Vec<Profile>,
}

impl Profiles {
    fn get(&mut self, table: &str, col: &str, ty: &str) -> &mut Profile {
        let key = (table.to_ascii_lowercase(), col.to_ascii_lowercase());
        let idx = match self.index.get(&key) {
            Some(i) => *i,
            None => {
                self.list.push(Profile {
                    table: table.to_string(),
                    column: col.to_string(),
                    col_type: ty.to_string(),
                    ..Default::default()
                });
                self.index.insert(key, self.list.len() - 1);
                self.list.len() - 1
            }
        };
        &mut self.list[idx]
    }
}

pub fn scan<R: BufRead>(input: R, dialect: Dialect, sample: u64) -> io::Result<ScanResult> {
    let mut rd = Reader::new(input, dialect);
    let mut schema = Schema::default();
    let mut res = ScanResult { dialect: Some(dialect), ..Default::default() };
    let mut profs = Profiles { index: HashMap::new(), list: Vec::new() };
    let mut copy_ctx: Option<(String, Vec<String>, Vec<String>)> = None; // table, cols, types

    while let Some(ev) = rd.next_event()? {
        match ev {
            Event::Stmt(stmt) => {
                res.bytes += stmt.len() as u64;
                let kw = sql::first_keyword(&stmt);
                if kw.is_empty() {
                    continue;
                }
                res.statements += 1;
                match kw.as_str() {
                    "create" => {
                        if let Some(ct) = sql::parse_create_table(&stmt) {
                            schema.add(&ct.table, ct.columns);
                        }
                    }
                    "insert" | "replace" => match sql::parse_insert(&stmt, dialect) {
                        Some(ins) => {
                            let tname = display_name(&ins.table);
                            let cols = match ins.columns.clone().or_else(|| schema.names(&ins.table)) {
                                Some(c) => c,
                                None => {
                                    res.unknown_columns.push((rd.stmt_line(), tname));
                                    continue;
                                }
                            };
                            let types: Vec<String> = cols.iter().map(|c| schema.col_type(&ins.table, c)).collect();
                            *res.table_rows.entry(tname.clone()).or_default() += ins.rows.len() as u64;
                            for row in &ins.rows {
                                for (i, v) in row.iter().enumerate() {
                                    let Some(col) = cols.get(i) else { continue };
                                    let p = profs.get(&tname, col, &types[i]);
                                    match v.kind {
                                        ValueKind::Str { body_start, body_end, escapes } => {
                                            let q = stmt[body_start - 1];
                                            let raw = sql::decode_str(&stmt[body_start..body_end], q, escapes);
                                            p.observe(&String::from_utf8_lossy(&raw), sample);
                                        }
                                        ValueKind::Num => {
                                            p.observe(&String::from_utf8_lossy(&stmt[v.start..v.end]), sample)
                                        }
                                        ValueKind::Null => {
                                            p.values += 1;
                                            p.nulls += 1;
                                        }
                                        ValueKind::Other => p.values += 1,
                                    }
                                }
                            }
                        }
                        None => res.unparsed_inserts.push((rd.stmt_line(), insert_target(&stmt))),
                    },
                    "copy" => {
                        if let Some((t, cols)) = sql::parse_copy(&stmt) {
                            let tname = display_name(&t);
                            match cols.or_else(|| schema.names(&t)) {
                                Some(c) => {
                                    let types = c.iter().map(|x| schema.col_type(&t, x)).collect();
                                    res.table_rows.entry(tname.clone()).or_default();
                                    copy_ctx = Some((tname, c, types));
                                }
                                None => {
                                    res.unknown_columns.push((rd.stmt_line(), tname));
                                    copy_ctx = None;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::CopyRow(line) => {
                res.bytes += line.len() as u64;
                if let Some((t, cols, types)) = &copy_ctx {
                    *res.table_rows.get_mut(t).unwrap() += 1;
                    let row = crate::lexer::trim_eol(&line);
                    for (i, (a, b)) in copy::split_fields(row).into_iter().enumerate() {
                        let Some(col) = cols.get(i) else { continue };
                        let p = profs.get(t, col, &types[i]);
                        match copy::decode(&row[a..b]) {
                            Some(v) => p.observe(&String::from_utf8_lossy(&v), sample),
                            None => {
                                p.values += 1;
                                p.nulls += 1;
                            }
                        }
                    }
                }
            }
            Event::CopyEnd(line) => {
                res.bytes += line.len() as u64;
                copy_ctx = None;
            }
        }
    }
    res.profiles = profs.list;
    Ok(res)
}

/// Best-effort table name of an INSERT we could not fully parse.
pub fn insert_target(stmt: &[u8]) -> String {
    let lower = String::from_utf8_lossy(&stmt[..stmt.len().min(400)]).to_string();
    let l = lower.to_ascii_lowercase();
    if let Some(p) = l.find(" into ") {
        let rest = &lower[p + 6..];
        let name: String = rest.trim_start().chars().take_while(|c| !c.is_whitespace() && *c != '(').collect();
        return name.replace(['"', '`', '[', ']'], "");
    }
    "?".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan_str(src: &str, d: Dialect) -> ScanResult {
        scan(src.as_bytes(), d, 1000).unwrap()
    }

    fn finding<'a>(f: &'a [Finding], col: &str) -> Option<&'a Finding> {
        f.iter().find(|x| x.column == col)
    }

    #[test]
    fn value_only_detection_without_helpful_names() {
        let mut src = String::from("CREATE TABLE t (id int, c1 text, c2 text, c3 text);\n");
        for i in 0..50 {
            src.push_str(&format!("INSERT INTO t VALUES ({i}, 'user{i}@corp.io', 'Shipped order {i}', 'see ticket, reply to agent{i}@corp.io');\n"));
        }
        let r = scan_str(&src, Dialect::Postgres);
        let f = r.findings();
        let c1 = finding(&f, "c1").unwrap();
        assert_eq!((c1.kind, c1.conf), (Kind::Email, Conf::High));
        assert!(finding(&f, "c2").is_none());
        let c3 = finding(&f, "c3").unwrap();
        assert_eq!(c3.kind, Kind::FreeText);
        assert_eq!(c3.transformer, "scrub");
        assert_eq!(r.table_rows["t"], 50);
    }

    #[test]
    fn names_need_person_tables_and_numeric_columns_are_skipped() {
        let src = "CREATE TABLE products (id int, name text, zip_count int);\nINSERT INTO products VALUES (1, 'Rain Jacket', 3), (2, 'Headlamp', 4);\nCREATE TABLE users (id int, name text, token text);\nINSERT INTO users VALUES (1, 'Ada Lovelace', '12'), (2, 'Alan Turing', '13');\n";
        let f = scan_str(src, Dialect::Postgres).findings();
        assert!(f.iter().all(|x| x.table != "products"), "{f:?}");
        let n = f.iter().find(|x| x.table == "users" && x.column == "name").unwrap();
        assert_eq!((n.kind, n.conf), (Kind::Name, Conf::High));
        assert!(f.iter().all(|x| x.column != "token"), "numeric tokens are ids: {f:?}");
    }

    #[test]
    fn misnamed_column_follows_the_values() {
        let mut src = String::from("CREATE TABLE t (phone text);\n");
        for i in 0..20 {
            src.push_str(&format!("INSERT INTO t VALUES ('p{i}@corp.io');\n"));
        }
        let f = scan_str(&src, Dialect::Sqlite).findings();
        assert_eq!(f[0].kind, Kind::Email);
    }

    #[test]
    fn copy_blocks_and_fakes_are_recognised() {
        let src = "COPY public.users (id, email, ip) FROM stdin;\n1\tada.vale_abc123@example.com\t203.0.113.4\n2\t\\N\t192.0.2.1\n\\.\n";
        let r = scan_str(src, Dialect::Postgres);
        let f = r.findings();
        assert!(f[0].evidence.contains("all dumpveil fakes"), "{:?}", f[0]);
        assert!(leaks(&r).is_empty());
        let email = r.profiles.iter().find(|p| p.column == "email").unwrap();
        assert_eq!((email.values, email.nulls), (2, 1));
    }

    #[test]
    fn verify_thresholds() {
        // One stray phone-looking value in a non-phone column is noise; a card is not.
        let mut src = String::from("CREATE TABLE t (id int, note text, ref text);\n");
        for i in 0..40 {
            let note = if i == 0 { "call +1 415 867 5309 asap".to_string() } else { format!("note {i}") };
            let r = if i == 0 { "4111 1111 1111 1111" } else { "n/a" };
            src.push_str(&format!("INSERT INTO t VALUES ({i}, '{note}', '{r}');\n"));
        }
        let r = scan_str(&src, Dialect::Postgres);
        let l = leaks(&r);
        assert_eq!(l.len(), 2, "{l:?}"); // note is a FreeText column by name -> phone flagged; card always
        assert!(l.iter().any(|x| x.kind == Kind::Card && x.column == "ref"));
    }

    #[test]
    fn unparsed_and_unknown_are_reported() {
        let r = scan_str("INSERT INTO a SELECT 1;\nINSERT INTO b VALUES (1);\n", Dialect::Postgres);
        assert_eq!(r.unparsed_inserts.len(), 1);
        assert_eq!(r.unparsed_inserts[0].1, "a");
        assert_eq!(r.unknown_columns.len(), 1);
    }

    #[test]
    fn sampling_limits_work_but_counts_all_rows() {
        let mut src = String::from("CREATE TABLE t (email text);\n");
        for i in 0..30 {
            src.push_str(&format!("INSERT INTO t VALUES ('u{i}@corp.io');\n"));
        }
        let r = scan(src.as_bytes(), Dialect::Postgres, 10).unwrap();
        let p = &r.profiles[0];
        assert_eq!((p.values, p.sampled), (30, 10));
    }
}
