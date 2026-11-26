//! Human (coloured text) and machine (JSON) output.

use crate::scan::{Conf, Finding, Leak, ScanResult};
use crate::scrub::Stats;
use std::fmt::Write as _;

pub struct Style {
    pub color: bool,
}

impl Style {
    fn paint(&self, code: &str, s: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }
    pub fn bold(&self, s: &str) -> String {
        self.paint("1", s)
    }
    pub fn dim(&self, s: &str) -> String {
        self.paint("2", s)
    }
    pub fn red(&self, s: &str) -> String {
        self.paint("1;31", s)
    }
    pub fn green(&self, s: &str) -> String {
        self.paint("1;32", s)
    }
    pub fn yellow(&self, s: &str) -> String {
        self.paint("33", s)
    }
    pub fn cyan(&self, s: &str) -> String {
        self.paint("36", s)
    }
    pub fn violet(&self, s: &str) -> String {
        self.paint("38;5;141", s)
    }
}

pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn human_bytes(n: u64) -> String {
    if n >= 1 << 30 {
        format!("{:.1} GB", n as f64 / (1u64 << 30) as f64)
    } else if n >= 1 << 20 {
        format!("{:.1} MB", n as f64 / (1u64 << 20) as f64)
    } else if n >= 1 << 10 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{n} B")
    }
}

fn pad(s: &str, w: usize) -> String {
    let n = s.chars().count();
    if n >= w {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(w - n))
    }
}

fn conf_col(st: &Style, c: Conf) -> String {
    let l = pad(c.label(), 6);
    match c {
        Conf::High => st.red(&l),
        Conf::Medium => st.yellow(&l),
        Conf::Low => st.dim(&l),
    }
}

pub fn scan_text(st: &Style, src: &str, r: &ScanResult, findings: &[Finding], secs: f64) -> String {
    let mut o = String::new();
    let rows: u64 = r.table_rows.values().sum();
    let _ = writeln!(
        o,
        "{}  {} · {} · {} tables · {} rows · {} in {:.2}s\n",
        st.bold(&st.violet("dumpveil scan")),
        src,
        r.dialect.map(|d| d.name()).unwrap_or("?"),
        r.table_rows.len(),
        thousands(rows),
        human_bytes(r.bytes),
        secs
    );
    if findings.is_empty() {
        let _ = writeln!(o, "{} no columns look sensitive", st.green("✓"));
    } else {
        let w =
            findings.iter().map(|f| f.table.chars().count() + f.column.chars().count() + 1).max().unwrap_or(10).max(12);
        let _ = writeln!(
            o,
            "  {}  {}  {}  {}  {}",
            st.dim(&pad("COLUMN", w)),
            st.dim(&pad("DETECTED", 14)),
            st.dim("CONF  "),
            st.dim(&pad("SUGGEST", 11)),
            st.dim("EVIDENCE")
        );
        for f in findings {
            let col = format!("{}.{}", f.table, f.column);
            let _ = writeln!(
                o,
                "  {}  {}  {}  {}  {}",
                st.bold(&pad(&col, w)),
                pad(f.kind.label(), 14),
                conf_col(st, f.conf),
                st.cyan(&pad(&f.transformer, 11)),
                st.dim(&f.evidence)
            );
        }
        let tables: std::collections::BTreeSet<&str> = findings.iter().map(|f| f.table.as_str()).collect();
        let n = |c: Conf| findings.iter().filter(|f| f.conf == c).count();
        let _ = writeln!(
            o,
            "\n{} sensitive columns in {} of {} tables  ({} high, {} medium, {} low)",
            st.bold(&findings.len().to_string()),
            tables.len(),
            r.table_rows.len(),
            n(Conf::High),
            n(Conf::Medium),
            n(Conf::Low)
        );
    }
    if !r.unparsed_inserts.is_empty() || !r.unknown_columns.is_empty() {
        let _ = writeln!(
            o,
            "{} {} INSERT statements could not be parsed, {} had no known column list",
            st.yellow("!"),
            r.unparsed_inserts.len(),
            r.unknown_columns.len()
        );
    }
    o
}

fn js(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

pub fn scan_json(src: &str, r: &ScanResult, findings: &[Finding]) -> String {
    let mut o = String::new();
    let rows: u64 = r.table_rows.values().sum();
    let _ = write!(
        o,
        "{{\"source\":{},\"dialect\":{},\"bytes\":{},\"tables\":{},\"rows\":{},\"findings\":[",
        js(src),
        js(r.dialect.map(|d| d.name()).unwrap_or("?")),
        r.bytes,
        r.table_rows.len(),
        rows
    );
    for (i, f) in findings.iter().enumerate() {
        if i > 0 {
            o.push(',');
        }
        let _ = write!(
            o,
            "{{\"table\":{},\"column\":{},\"kind\":{},\"confidence\":{},\"transformer\":{},\"evidence\":{},\"sampled\":{}}}",
            js(&f.table),
            js(&f.column),
            js(f.kind.label()),
            js(f.conf.label()),
            js(&f.transformer),
            js(&f.evidence),
            f.sampled
        );
    }
    let _ = write!(
        o,
        "],\"unparsed_inserts\":{},\"unknown_columns\":{}}}",
        r.unparsed_inserts.len(),
        r.unknown_columns.len()
    );
    o.push('\n');
    o
}

pub fn emit_config(findings: &[Finding], key_env: &str) -> String {
    let mut o = String::new();
    let _ = writeln!(o, "# dumpveil.toml, generated by `dumpveil scan --emit-config`.");
    let _ = writeln!(o, "# Review every rule. Transformers: `dumpveil transformers`.");
    let _ = writeln!(o, "# Set {key_env} to a long random secret to get the same fakes on every run.\n");
    let _ = writeln!(o, "[options]\nkey_env = {}\n", js(key_env));
    let mut by_table: std::collections::BTreeMap<&str, Vec<&Finding>> = Default::default();
    for f in findings {
        by_table.entry(&f.table).or_default().push(f);
    }
    for (t, fs) in by_table {
        let _ = writeln!(o, "[tables.{}]", js(t));
        let w = fs.iter().map(|f| f.column.len() + 2).max().unwrap_or(0);
        for f in fs {
            let _ = writeln!(
                o,
                "{} = {}  # {}, {} confidence: {}",
                pad(&js(&f.column), w),
                pad(&js(&f.transformer), 12),
                f.kind.label(),
                f.conf.label(),
                f.evidence
            );
        }
        o.push('\n');
    }
    o
}

pub fn run_text(st: &Style, src: &str, dst: &str, dialect: &str, s: &Stats, secs: f64) -> String {
    let mut o = String::new();
    let rate = if secs > 0.0 { s.bytes_in as f64 / secs / (1u64 << 20) as f64 } else { 0.0 };
    let _ = writeln!(o, "{}  {} → {} · {}", st.bold(&st.violet("dumpveil run")), src, dst, dialect);
    let _ = writeln!(
        o,
        "  {} rows read · {} rows rewritten · {} values replaced · {} in {:.2}s ({:.0} MB/s)\n",
        thousands(s.rows),
        thousands(s.rows_rewritten),
        st.bold(&thousands(s.values_rewritten)),
        human_bytes(s.bytes_in),
        secs,
        rate
    );
    if !s.columns.is_empty() {
        let w = s.columns.keys().map(|(t, c)| t.chars().count() + c.chars().count() + 1).max().unwrap_or(10);
        for ((t, c), (tr, n)) in &s.columns {
            let _ = writeln!(o, "  {}  {}  {}", pad(&format!("{t}.{c}"), w), st.cyan(&pad(tr, 11)), thousands(*n));
        }
    }
    for (t, n) in &s.truncated {
        let _ = writeln!(o, "  {}  {}  {} rows dropped", st.bold(t), st.yellow("truncate"), thousands(*n));
    }
    if s.unchanged_unparsable > 0 {
        let _ = writeln!(
            o,
            "{} {} date/geo values were not in a recognised format and were left unchanged",
            st.yellow("!"),
            s.unchanged_unparsable
        );
    }
    if !s.unparsed.is_empty() {
        let _ = writeln!(
            o,
            "{} {} statements for tables with rules were passed through unparsed (--allow-unparsed)",
            st.red("!"),
            s.unparsed.len()
        );
    }
    o
}

pub fn verify_text(st: &Style, src: &str, r: &ScanResult, leaks: &[Leak], secs: f64) -> String {
    let mut o = String::new();
    let rows: u64 = r.table_rows.values().sum();
    let cols = r.profiles.len();
    let _ = writeln!(
        o,
        "{}  {} · {} rows · {} columns · every value checked in {:.2}s\n",
        st.bold(&st.violet("dumpveil verify")),
        src,
        thousands(rows),
        cols,
        secs
    );
    if leaks.is_empty() {
        let fakes: u64 = r.profiles.iter().map(|p| p.fakes).sum();
        let _ = writeln!(
            o,
            "{} no real emails, phones, IPs, card numbers, IBANs, SSNs, keys or password hashes found",
            st.green("✓ clean:")
        );
        if fakes > 0 {
            let _ = writeln!(o, "  {} values recognised as dumpveil fakes", thousands(fakes));
        }
    } else {
        let w = leaks.iter().map(|l| l.table.chars().count() + l.column.chars().count() + 1).max().unwrap_or(10);
        for l in leaks {
            let _ = writeln!(
                o,
                "  {}  {}  {}  {}",
                st.red("LEAK"),
                st.bold(&pad(&format!("{}.{}", l.table, l.column), w)),
                pad(l.kind.label(), 14),
                st.dim(&format!(
                    "{}/{} values{}",
                    l.hits,
                    l.sampled,
                    l.example.as_ref().map(|e| format!("  e.g. {e}")).unwrap_or_default()
                ))
            );
        }
        let _ = writeln!(o, "\n{} {} column(s) still contain real personal data", st.red("✗"), leaks.len());
    }
    o
}

pub fn verify_json(src: &str, leaks: &[Leak]) -> String {
    let mut o = format!("{{\"source\":{},\"clean\":{},\"leaks\":[", js(src), leaks.is_empty());
    for (i, l) in leaks.iter().enumerate() {
        if i > 0 {
            o.push(',');
        }
        let _ = write!(
            o,
            "{{\"table\":{},\"column\":{},\"kind\":{},\"hits\":{},\"sampled\":{}}}",
            js(&l.table),
            js(&l.column),
            js(l.kind.label()),
            l.hits,
            l.sampled
        );
    }
    o.push_str("]}\n");
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formatting() {
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(thousands(12), "12");
        assert_eq!(human_bytes(2048), "2.0 KB");
        assert_eq!(js("a\"b\n\u{1}"), "\"a\\\"b\\n\\u0001\"");
    }
}
