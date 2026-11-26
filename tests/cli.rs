//! End-to-end tests: run the real binary on the three demo dumps.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn bin() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_dumpveil"));
    c.env("DUMPVEIL_KEY", "integration-test-key").env_remove("NO_COLOR");
    c
}

fn example(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples").join(name)
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dumpveil-test-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d.join(name)
}

fn run(args: &[&str]) -> Output {
    bin().args(args).output().unwrap()
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

const DUMPS: [&str; 3] = ["shop.pg.sql", "shop.mysql.sql", "shop.sqlite.sql"];

#[test]
fn passthrough_is_byte_exact_when_no_rule_matches() {
    let cfg = tmp("noop.toml");
    std::fs::write(&cfg, "[tables.nonexistent]\nemail = \"email\"\n").unwrap();
    for d in DUMPS {
        let out = tmp(&format!("noop-{d}"));
        let o = run(&["run", s(&example(d)), "-c", s(&cfg), "-o", s(&out), "-q"]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(std::fs::read(example(d)).unwrap(), std::fs::read(&out).unwrap(), "{d} changed");
    }
}

#[test]
fn auto_scrub_then_verify_is_clean_for_every_dialect() {
    for d in DUMPS {
        let orig = run(&["verify", s(&example(d)), "--color", "never"]);
        assert_eq!(orig.status.code(), Some(1), "original {d} should fail verify");
        assert!(String::from_utf8_lossy(&orig.stdout).contains("LEAK"));

        let out = tmp(&format!("auto-{d}"));
        let o = run(&["run", s(&example(d)), "--auto", "-o", s(&out), "--color", "never"]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(err.contains("2,674 rows read"), "{err}");
        let v = run(&["verify", s(&out), "--color", "never"]);
        assert_eq!(v.status.code(), Some(0), "{d}: {}", String::from_utf8_lossy(&v.stdout));
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(
            !text.contains("@acmemail.com") && !text.contains("4111111111111111") && !text.contains("GB82WEST"),
            "{d} leaked"
        );
        // Non-sensitive data survives.
        assert!(text.contains("Trail Runner Shoes") && text.contains("Refund request"), "{d}");
    }
}

#[test]
fn same_key_same_output_different_key_different_output() {
    let a = tmp("det-a.sql");
    let b = tmp("det-b.sql");
    let c = tmp("det-c.sql");
    for (p, key) in [(&a, "k1"), (&b, "k1"), (&c, "k2")] {
        let o = bin()
            .env("DUMPVEIL_KEY", key)
            .args(["run", s(&example("shop.pg.sql")), "--auto", "-o", s(p), "-q"])
            .output()
            .unwrap();
        assert!(o.status.success());
    }
    assert_eq!(std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
    assert_ne!(std::fs::read(&a).unwrap(), std::fs::read(&c).unwrap());
}

fn copy_rows(dump: &str, table: &str) -> Vec<Vec<String>> {
    let header = format!("COPY public.{table} (");
    let mut rows = Vec::new();
    let mut on = false;
    for line in dump.lines() {
        if line.starts_with(&header) {
            on = true;
            continue;
        }
        if on {
            if line == "\\." {
                break;
            }
            rows.push(line.split('\t').map(|x| x.to_string()).collect());
        }
    }
    rows
}

#[test]
fn joins_survive_because_fakes_are_consistent() {
    let out = tmp("joins.sql");
    assert!(run(&["run", s(&example("shop.pg.sql")), "--auto", "-o", s(&out), "-q"]).status.success());
    let before = std::fs::read_to_string(example("shop.pg.sql")).unwrap();
    let after = std::fs::read_to_string(&out).unwrap();
    let (c0, c1) = (copy_rows(&before, "customers"), copy_rows(&after, "customers"));
    let (o0, o1) = (copy_rows(&before, "orders"), copy_rows(&after, "orders"));
    let (u1, c1b) = (copy_rows(&after, "users"), c1.clone());
    assert_eq!(c0.len(), c1.len());
    assert_eq!(o0.len(), o1.len());
    let email_of = |rows: &Vec<Vec<String>>, id: &str| rows.iter().find(|r| r[0] == id).unwrap()[2].clone();
    let mut checked = 0;
    for (r0, r1) in o0.iter().zip(&o1) {
        assert_eq!(r0[0], r1[0], "ids untouched");
        assert_eq!(r0[2], r1[2], "totals untouched");
        if email_of(&c0, &r0[1]) == r0[4] {
            assert_eq!(email_of(&c1, &r1[1]), r1[4], "order email must still match its customer");
            checked += 1;
        }
    }
    assert!(checked > 500, "{checked}");
    // users.email (same values as customers.email) maps to the same fakes.
    for u in &u1 {
        assert_eq!(u[2], email_of(&c1b, &u[0]));
        assert_eq!(u[3], dumpveil::detect::FAKE_PASSWORD_HASH);
    }
    // Every email is now on a reserved domain, every customer row changed.
    assert!(c1.iter().all(|r| r[2].contains("@example.")));
    assert!(c0.iter().zip(&c1).all(|(a, b)| a[1] != b[1] || a[1] == b[1] && a[2] != b[2]));
}

#[test]
fn config_rules_truncate_keep_and_null() {
    let cfg = tmp("rules.toml");
    std::fs::write(
        &cfg,
        "[columns]\nemail = \"keep\"\n\n[tables.sessions]\n\"@table\" = \"truncate\"\n\n[tables.customers]\nphone = \"null\"\nfull_name = \"redact:[gone]\"\n",
    )
    .unwrap();
    for d in DUMPS {
        let out = tmp(&format!("rules-{d}"));
        let o = run(&["run", s(&example(d)), "-c", s(&cfg), "--auto", "-o", s(&out), "--color", "never"]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(err.contains("truncate") && err.contains("120 rows dropped"), "{d}: {err}");
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(text.contains("pierre.dubois5@postbox.app"), "{d}: keep must win over --auto");
        assert!(text.contains("[gone]"), "{d}");
        assert!(!text.contains("+44 20 2705 5826"), "{d}");
        let schema_kept = text.contains("CREATE TABLE public.sessions")
            || text.contains("CREATE TABLE `sessions`")
            || text.contains("CREATE TABLE sessions");
        assert!(schema_kept, "{d}");
    }
}

#[test]
fn fails_closed_on_unparseable_data_for_ruled_tables() {
    let dump = tmp("weird.sql");
    std::fs::write(&dump, "CREATE TABLE users (id int, email text);\nINSERT INTO users SELECT 1, 'a@corp.io';\nINSERT INTO other SELECT 1;\n").unwrap();
    let cfg = tmp("weird.toml");
    std::fs::write(&cfg, "[tables.users]\nemail = \"email\"\n").unwrap();
    let o = run(&["run", s(&dump), "-c", s(&cfg), "--dialect", "postgres"]);
    assert_eq!(o.status.code(), Some(2));
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(e.contains("line 2") && e.contains("users") && e.contains("--allow-unparsed"), "{e}");
    let o = run(&["run", s(&dump), "-c", s(&cfg), "--allow-unparsed", "-q"]);
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stdout).contains("INSERT INTO users SELECT"));
}

#[test]
fn positional_insert_without_schema_fails_closed() {
    let dump = tmp("noschema.sql");
    std::fs::write(&dump, "INSERT INTO users VALUES (1, 'a@corp.io');\n").unwrap();
    let cfg = tmp("noschema.toml");
    std::fs::write(&cfg, "[tables.users]\nemail = \"email\"\n").unwrap();
    let o = run(&["run", s(&dump), "-c", s(&cfg)]);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("no CREATE TABLE"));
}

#[test]
fn stdin_and_stdout_streaming() {
    let cfg = tmp("stdin.toml");
    std::fs::write(&cfg, "[columns]\nemail = \"email\"\ncontact_email = \"email\"\nbody = \"scrub\"\n").unwrap();
    let mut child =
        bin().args(["run", "-", "-c", s(&cfg), "-q"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let data = std::fs::read(example("shop.mysql.sql")).unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(&data).unwrap());
    let o = child.wait_with_output().unwrap();
    writer.join().unwrap();
    assert!(o.status.success());
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.contains("@example.") && !out.contains("@acmemail.com"));
    assert_eq!(
        out.matches("INSERT INTO `orders`").count(),
        std::fs::read_to_string(example("shop.mysql.sql")).unwrap().matches("INSERT INTO `orders`").count()
    );
}

#[test]
fn helpful_errors() {
    let o = run(&["run", "-", "--auto"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("needs a file"));

    let gz = tmp("dump.sql.gz");
    std::fs::write(&gz, [0x1f, 0x8b, 8, 0, 0, 0]).unwrap();
    let o = run(&["scan", s(&gz)]);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("gzip -dc"));

    let bad = tmp("bad.toml");
    std::fs::write(&bad, "[columns]\nemail = \"e-mail\"\n").unwrap();
    let o = run(&["run", s(&example("shop.pg.sql")), "-c", s(&bad)]);
    assert_eq!(o.status.code(), Some(2));
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(e.contains("line 2") && e.contains("unknown transformer"), "{e}");

    let o = run(&["scan"]);
    assert_eq!(o.status.code(), Some(2));
    let o = run(&["frobnicate", "x"]);
    assert_eq!(o.status.code(), Some(2));
    let o = run(&["scan", "x", "--bogus"]);
    assert_eq!(o.status.code(), Some(2));
    let o = run(&["run", s(&example("shop.pg.sql"))]);
    assert!(String::from_utf8_lossy(&o.stderr).contains("nothing to do"));
}

#[test]
fn scan_json_and_emit_config_roundtrip() {
    let o = run(&["scan", s(&example("shop.pg.sql")), "--format", "json"]);
    assert!(o.status.success());
    let j = String::from_utf8_lossy(&o.stdout);
    assert!(
        j.starts_with("{\"source\":") && j.contains("\"rows\":2674") && j.contains("\"column\":\"card_number\""),
        "{j}"
    );
    assert_eq!(j.matches("\"table\":").count(), 19);

    let cfg = tmp("emitted.toml");
    let o = run(&["scan", s(&example("shop.sqlite.sql")), "--emit-config", s(&cfg), "--color", "never"]);
    assert!(o.status.success());
    let text = std::fs::read_to_string(&cfg).unwrap();
    assert!(text.contains("[tables.\"payments\"]") && text.contains("\"card_number\""), "{text}");
    let out = tmp("emitted-out.sql");
    let o = run(&["run", s(&example("shop.sqlite.sql")), "-c", s(&cfg), "-o", s(&out), "-q"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(run(&["verify", s(&out)]).status.code(), Some(0));
}

#[test]
fn verify_json_reports_leaks() {
    let o = run(&["verify", s(&example("shop.mysql.sql")), "--format", "json"]);
    assert_eq!(o.status.code(), Some(1));
    let j = String::from_utf8_lossy(&o.stdout);
    assert!(j.contains("\"clean\":false") && j.contains("\"kind\":\"iban\""), "{j}");
}

#[test]
fn version_help_transformers() {
    let o = run(&["--version"]);
    assert!(String::from_utf8_lossy(&o.stdout).starts_with("dumpveil 0."));
    let o = run(&["--help"]);
    assert!(String::from_utf8_lossy(&o.stdout).contains("USAGE"));
    let o = run(&["transformers", "--color", "never"]);
    let t = String::from_utf8_lossy(&o.stdout);
    for name in ["email", "phone", "card", "iban", "scrub", "password", "date[:days]"] {
        assert!(t.contains(name), "{name}");
    }
}

#[test]
fn mysql_escapes_survive_rewrite() {
    let dump = tmp("esc.sql");
    std::fs::write(
        &dump,
        "-- MySQL dump\nCREATE TABLE `t` (\n  `id` int,\n  `note` text,\n  `email` varchar(80)\n);\nINSERT INTO `t` VALUES (1,'it\\'s \\\"quoted\\\"\\nline2 mail me: zoe@corp.io','zoe@corp.io'),(2,'back\\\\slash; semi','x@y.io');\n",
    )
    .unwrap();
    let cfg = tmp("esc.toml");
    std::fs::write(&cfg, "[tables.t]\nnote = \"scrub\"\nemail = \"email\"\n").unwrap();
    let o = run(&["run", s(&dump), "-c", s(&cfg), "-q"]);
    assert!(o.status.success());
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.contains("'it\\'s \\\"quoted\\\"\\nline2 mail me: "), "{out}");
    assert!(out.contains("'back\\\\slash; semi'"), "{out}");
    assert!(!out.contains("zoe@corp.io") && !out.contains("x@y.io"), "{out}");
    // The fake inside the note equals the fake in the email column of the same row.
    let fake = out.split("mail me: ").nth(1).unwrap().split('\'').next().unwrap().to_string();
    assert!(out.contains(&format!(",'{fake}')")), "{out}");
}
