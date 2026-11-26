//! Rewrite pass: stream the dump and replace sensitive values in INSERT and COPY data,
//! leaving every other byte exactly as it was. Fails closed: data for a table with
//! rules that cannot be parsed is an error unless the caller explicitly allows it.

use crate::config::{Config, TableAction};
use crate::copy;
use crate::lexer::{trim_eol, Dialect, Event, Reader};
use crate::scan::{insert_target, Finding};
use crate::schema::{display_name, Schema};
use crate::sql::{self, ValueKind};
use crate::transform::{Engine, Out, Transform};
use std::collections::{BTreeMap, HashMap};
use std::io::{self, BufRead, Write};

pub struct Options {
    pub config: Config,
    /// Auto-detected rules (lowercase "table" -> lowercase column -> transformer).
    pub auto: HashMap<String, HashMap<String, Transform>>,
    pub allow_unparsed: bool,
}

impl Options {
    pub fn with_findings(config: Config, findings: &[Finding]) -> Options {
        let mut auto: HashMap<String, HashMap<String, Transform>> = HashMap::new();
        for f in findings {
            if let Ok(t) = Transform::parse(&f.transformer) {
                auto.entry(f.table.to_ascii_lowercase()).or_default().insert(f.column.to_ascii_lowercase(), t);
            }
        }
        Options { config, auto, allow_unparsed: false }
    }
}

#[derive(Default, Debug)]
pub struct Stats {
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub rows: u64,
    pub rows_rewritten: u64,
    pub values_rewritten: u64,
    /// (table, column) -> (transformer, values rewritten)
    pub columns: BTreeMap<(String, String), (String, u64)>,
    pub truncated: BTreeMap<String, u64>,
    pub unparsed: Vec<(u64, String)>,
    pub unchanged_unparsable: u64,
}

#[derive(Debug)]
pub enum RunError {
    Io(io::Error),
    Unparsed { line: u64, table: String, why: String },
}

impl From<io::Error> for RunError {
    fn from(e: io::Error) -> Self {
        RunError::Io(e)
    }
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::Io(e) => write!(f, "{e}"),
            RunError::Unparsed { line, table, why } => write!(
                f,
                "line {line}: {why} for table {table}, which has scrub rules; refusing to pass it through unchanged (use --allow-unparsed to override)"
            ),
        }
    }
}

#[derive(Clone)]
struct Plan {
    table: String,
    action: TableAction,
    cols: Vec<String>,
    rules: Vec<Option<Transform>>,
}

impl Plan {
    fn active(&self) -> bool {
        self.action == TableAction::Truncate || self.rules.iter().any(|r| r.is_some())
    }
}

fn table_has_rules(opts: &Options, parts: &[String]) -> bool {
    if let Some(t) = opts.config.table(parts) {
        return t.action == TableAction::Truncate || (t.action == TableAction::Rewrite && !t.columns.is_empty());
    }
    let key = display_name(parts).to_ascii_lowercase();
    opts.auto.get(&key).is_some_and(|m| m.values().any(|t| *t != Transform::Keep))
}

fn plan(opts: &Options, parts: &[String], cols: &[String]) -> Plan {
    let table = display_name(parts);
    let key = table.to_ascii_lowercase();
    let trules = opts.config.table(parts);
    let action = trules.map(|t| t.action.clone()).unwrap_or(TableAction::Rewrite);
    let rules = cols
        .iter()
        .map(|c| {
            if action != TableAction::Rewrite {
                return None;
            }
            let lc = c.to_ascii_lowercase();
            let r = trules
                .and_then(|t| t.columns.get(&lc).cloned())
                .or_else(|| opts.config.columns.get(&lc).cloned())
                .or_else(|| opts.auto.get(&key).and_then(|m| m.get(&lc).cloned()));
            match r {
                Some(Transform::Keep) | None => None,
                Some(t) => Some(t),
            }
        })
        .collect();
    Plan { table, action, cols: cols.to_vec(), rules }
}

pub fn run<R: BufRead, W: Write>(
    input: R,
    out: &mut W,
    dialect: Dialect,
    opts: &Options,
    engine: &Engine,
) -> Result<Stats, RunError> {
    let mut rd = Reader::new(input, dialect);
    let mut schema = Schema::default();
    let mut st = Stats::default();
    let mut copy_plan: Option<Plan> = None;
    let mut plans: HashMap<(String, Vec<String>), Plan> = HashMap::new();

    while let Some(ev) = rd.next_event()? {
        match ev {
            Event::Stmt(stmt) => {
                st.bytes_in += stmt.len() as u64;
                let kw = sql::first_keyword(&stmt);
                let written: Vec<u8> = match kw.as_str() {
                    "create" => {
                        if let Some(ct) = sql::parse_create_table(&stmt) {
                            schema.add(&ct.table, ct.columns);
                        }
                        stmt
                    }
                    "insert" | "replace" => match sql::parse_insert(&stmt, dialect) {
                        None => {
                            let target = insert_target(&stmt);
                            let parts: Vec<String> = target.split('.').map(|s| s.to_string()).collect();
                            if table_has_rules(opts, &parts) {
                                if opts.config.table(&parts).is_some_and(|t| t.action == TableAction::Truncate) {
                                    *st.truncated.entry(target).or_default() += 1;
                                    Vec::new()
                                } else if opts.allow_unparsed {
                                    st.unparsed.push((rd.stmt_line(), target));
                                    stmt
                                } else {
                                    return Err(RunError::Unparsed {
                                        line: rd.stmt_line(),
                                        table: target,
                                        why: "INSERT statement could not be parsed".into(),
                                    });
                                }
                            } else {
                                stmt
                            }
                        }
                        Some(ins) => {
                            let cols = match ins.columns.clone().or_else(|| schema.names(&ins.table)) {
                                Some(c) => c,
                                None => {
                                    if table_has_rules(opts, &ins.table) && !opts.allow_unparsed {
                                        return Err(RunError::Unparsed {
                                            line: rd.stmt_line(),
                                            table: display_name(&ins.table),
                                            why: "INSERT without a column list and no CREATE TABLE seen".into(),
                                        });
                                    }
                                    out.write_all(&stmt)?;
                                    st.bytes_out += stmt.len() as u64;
                                    continue;
                                }
                            };
                            let key = (display_name(&ins.table).to_ascii_lowercase(), cols.clone());
                            let p = plans.entry(key).or_insert_with(|| plan(opts, &ins.table, &cols)).clone();
                            st.rows += ins.rows.len() as u64;
                            if p.action == TableAction::Truncate {
                                *st.truncated.entry(p.table.clone()).or_default() += ins.rows.len() as u64;
                                Vec::new()
                            } else if !p.active() {
                                stmt
                            } else {
                                rewrite_insert(&stmt, &ins, &p, dialect, engine, &mut st)
                            }
                        }
                    },
                    "copy" => {
                        copy_plan = None;
                        if let Some((t, cols)) = sql::parse_copy(&stmt) {
                            match cols.or_else(|| schema.names(&t)) {
                                Some(c) => {
                                    let p = plan(opts, &t, &c);
                                    if p.active() {
                                        copy_plan = Some(p);
                                    }
                                }
                                None => {
                                    if table_has_rules(opts, &t) && !opts.allow_unparsed {
                                        return Err(RunError::Unparsed {
                                            line: rd.stmt_line(),
                                            table: display_name(&t),
                                            why: "COPY without a column list".into(),
                                        });
                                    }
                                }
                            }
                        }
                        stmt
                    }
                    _ => stmt,
                };
                out.write_all(&written)?;
                st.bytes_out += written.len() as u64;
            }
            Event::CopyRow(line) => {
                st.bytes_in += line.len() as u64;
                st.rows += 1;
                let written = match &copy_plan {
                    None => line,
                    Some(p) if p.action == TableAction::Truncate => {
                        *st.truncated.entry(p.table.clone()).or_default() += 1;
                        Vec::new()
                    }
                    Some(p) => {
                        let row = trim_eol(&line);
                        let eol = &line[row.len()..];
                        let fields = copy::split_fields(row);
                        if fields.len() != p.cols.len() {
                            if !opts.allow_unparsed {
                                return Err(RunError::Unparsed {
                                    line: 0,
                                    table: p.table.clone(),
                                    why: format!("COPY row with {} fields, expected {}", fields.len(), p.cols.len()),
                                });
                            }
                            st.unparsed.push((0, p.table.clone()));
                            line
                        } else {
                            let mut outl = Vec::with_capacity(line.len() + 16);
                            let mut changed = false;
                            for (i, (a, b)) in fields.iter().enumerate() {
                                if i > 0 {
                                    outl.push(b'\t');
                                }
                                let raw = &row[*a..*b];
                                match (&p.rules[i], copy::decode(raw)) {
                                    (Some(t), Some(v)) => {
                                        let s = String::from_utf8_lossy(&v);
                                        match apply_counted(engine, t, &s, p, i, &mut st) {
                                            Out::Value(n) => {
                                                outl.extend_from_slice(&copy::encode(Some(n.as_bytes())));
                                                changed = true;
                                            }
                                            Out::Null => {
                                                outl.extend_from_slice(b"\\N");
                                                changed = true;
                                            }
                                            Out::Unchanged => outl.extend_from_slice(raw),
                                        }
                                    }
                                    _ => outl.extend_from_slice(raw),
                                }
                            }
                            if changed {
                                st.rows_rewritten += 1;
                            }
                            outl.extend_from_slice(eol);
                            outl
                        }
                    }
                };
                out.write_all(&written)?;
                st.bytes_out += written.len() as u64;
            }
            Event::CopyEnd(line) => {
                st.bytes_in += line.len() as u64;
                copy_plan = None;
                out.write_all(&line)?;
                st.bytes_out += line.len() as u64;
            }
        }
    }
    out.flush()?;
    Ok(st)
}

fn apply_counted(engine: &Engine, t: &Transform, v: &str, p: &Plan, i: usize, st: &mut Stats) -> Out {
    let o = engine.apply(t, v);
    let entry = st.columns.entry((p.table.clone(), p.cols[i].clone())).or_insert_with(|| (t.name(), 0));
    match &o {
        Out::Value(_) | Out::Null => {
            entry.1 += 1;
            st.values_rewritten += 1;
        }
        Out::Unchanged => {
            if matches!(t, Transform::Date { .. } | Transform::Geo) && !v.trim().is_empty() {
                st.unchanged_unparsable += 1;
            }
        }
    }
    o
}

fn rewrite_insert(stmt: &[u8], ins: &sql::Insert, p: &Plan, d: Dialect, engine: &Engine, st: &mut Stats) -> Vec<u8> {
    let mut edits: Vec<(usize, usize, Vec<u8>)> = Vec::new();
    for row in &ins.rows {
        let mut changed = false;
        for (i, v) in row.iter().enumerate() {
            let Some(Some(t)) = p.rules.get(i) else { continue };
            match v.kind {
                ValueKind::Str { body_start, body_end, escapes } => {
                    let q = stmt[body_start - 1];
                    let raw = sql::decode_str(&stmt[body_start..body_end], q, escapes);
                    let s = String::from_utf8_lossy(&raw).into_owned();
                    match apply_counted(engine, t, &s, p, i, st) {
                        Out::Value(n) => {
                            edits.push((body_start, body_end, sql::encode_str(n.as_bytes(), q, escapes)));
                            changed = true;
                        }
                        Out::Null => {
                            // Replace the whole literal (keep any ::cast suffix).
                            edits.push((v.start, body_end + 1, b"NULL".to_vec()));
                            changed = true;
                        }
                        Out::Unchanged => {}
                    }
                }
                ValueKind::Num => {
                    let s = String::from_utf8_lossy(&stmt[v.start..v.end]).into_owned();
                    match apply_counted(engine, t, &s, p, i, st) {
                        Out::Value(n) => {
                            let lit = if sql::is_number(n.as_bytes()) {
                                n.into_bytes()
                            } else {
                                let mut l = vec![b'\''];
                                l.extend(sql::encode_str(n.as_bytes(), b'\'', d.backslash_strings()));
                                l.push(b'\'');
                                l
                            };
                            edits.push((v.start, v.end, lit));
                            changed = true;
                        }
                        Out::Null => {
                            edits.push((v.start, v.end, b"NULL".to_vec()));
                            changed = true;
                        }
                        Out::Unchanged => {}
                    }
                }
                ValueKind::Null | ValueKind::Other => {}
            }
        }
        if changed {
            st.rows_rewritten += 1;
        }
    }
    if edits.is_empty() {
        return stmt.to_vec();
    }
    let mut out = Vec::with_capacity(stmt.len() + edits.len() * 8);
    let mut last = 0;
    for (a, b, rep) in edits {
        out.extend_from_slice(&stmt[last..a]);
        out.extend_from_slice(&rep);
        last = b;
    }
    out.extend_from_slice(&stmt[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn go(src: &str, d: Dialect, cfg: &str) -> Result<(String, Stats), RunError> {
        let opts = Options { config: Config::parse(cfg).unwrap(), auto: HashMap::new(), allow_unparsed: false };
        let mut out = Vec::new();
        let st = run(src.as_bytes(), &mut out, d, &opts, &Engine::new(b"k".to_vec()))?;
        Ok((String::from_utf8(out).unwrap(), st))
    }

    #[test]
    fn numbers_stay_unquoted_and_nulls_keep_casts() {
        let src = "INSERT INTO t (zip, born, n) VALUES (90210, '1990-01-02'::date, NULL);\n";
        let (out, st) =
            go(src, Dialect::Postgres, "[tables.t]\nzip = \"digits\"\nborn = \"null\"\nn = \"email\"\n").unwrap();
        assert!(out.starts_with("INSERT INTO t (zip, born, n) VALUES ("), "{out}");
        assert!(out.contains(", NULL::date, NULL);"), "{out}");
        let zip = out.split('(').nth(2).unwrap().split(',').next().unwrap();
        assert!(zip.len() == 5 && zip.bytes().all(|c| c.is_ascii_digit()) && zip != "90210", "{zip}");
        assert_eq!(st.values_rewritten, 2);
    }

    #[test]
    fn numeric_column_with_text_fake_gets_quoted() {
        let (out, _) =
            go("INSERT INTO t (phone) VALUES (4155552671);\n", Dialect::MySql, "[columns]\nphone = \"name\"\n")
                .unwrap();
        assert!(out.contains("VALUES ('"), "{out}");
    }

    #[test]
    fn copy_rows_rewritten_and_truncated() {
        let src = "COPY public.u (id, email) FROM stdin;\n1\ta@corp.io\n2\t\\N\n\\.\nCOPY public.s (id, tok) FROM stdin;\n1\tabc\n\\.\n";
        let (out, st) =
            go(src, Dialect::Postgres, "[columns]\nemail = \"email\"\n[tables.s]\n\"@table\" = \"truncate\"\n")
                .unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert!(lines[1].starts_with("1\t") && lines[1].contains("@example."));
        assert_eq!(lines[2], "2\t\\N");
        assert_eq!(lines[3], "\\.");
        assert_eq!(lines[4], "COPY public.s (id, tok) FROM stdin;");
        assert_eq!(lines[5], "\\.");
        assert_eq!(st.truncated["public.s"], 1);
    }

    #[test]
    fn copy_field_count_mismatch_fails_closed() {
        let src = "COPY u (id, email) FROM stdin;\n1\ta@corp.io\textra\n\\.\n";
        assert!(matches!(go(src, Dialect::Postgres, "[columns]\nemail = \"email\"\n"), Err(RunError::Unparsed { .. })));
    }

    #[test]
    fn schema_qualified_and_bare_rules_match() {
        let src = "CREATE TABLE shop.users (id int, email text);\nINSERT INTO shop.users VALUES (1, 'a@corp.io');\n";
        let (out, _) = go(src, Dialect::Postgres, "[tables.users]\nemail = \"redact\"\n").unwrap();
        assert!(out.contains("'[redacted]'"), "{out}");
        let (out, _) = go(src, Dialect::Postgres, "[tables.\"shop.users\"]\nemail = \"redact:x\"\n").unwrap();
        assert!(out.contains("(1, 'x')"), "{out}");
    }

    #[test]
    fn unicode_and_quotes_roundtrip_in_standard_strings() {
        let src = "INSERT INTO t (note) VALUES ('Ömer''s note: write ömer@corp.io or çağrı@x.io');\n";
        let (out, _) = go(src, Dialect::Postgres, "[columns]\nnote = \"scrub\"\n").unwrap();
        assert!(out.contains("'Ömer''s note: write "), "{out}");
    }
}
