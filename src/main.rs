use dumpveil::config::Config;
use dumpveil::lexer::Dialect;
use dumpveil::report::{self, Style};
use dumpveil::scan::{self, Conf};
use dumpveil::scrub::{self, Options};
use dumpveil::transform::{self, Engine};
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, IsTerminal, Read, Write};
use std::process::ExitCode;
use std::time::Instant;

const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP: &str = "dumpveil: scrub personal data out of PostgreSQL, MySQL and SQLite dumps

USAGE
  dumpveil scan   <dump.sql|->  [--emit-config FILE] [--format text|json] [--sample N] [--min-confidence low|medium|high]
  dumpveil run    <dump.sql|->  [-c dumpveil.toml] [--auto] [-o OUT] [--key-env VAR] [--allow-unparsed]
  dumpveil verify <dump.sql|->  [--format text|json]
  dumpveil transformers

COMMANDS
  scan          profile every column and report the ones holding personal data
  run           write a scrubbed copy of the dump (rules from -c and/or --auto)
  verify        check every value of a (scrubbed) dump; exit 1 if real PII remains
  transformers  list the available transformers

COMMON OPTIONS
  --dialect postgres|mysql|sqlite   override dialect detection
  --color auto|always|never         colour output (NO_COLOR is honoured)
  -h, --help    -V, --version

Fakes are keyed: set DUMPVEIL_KEY (or --key-env VAR) to a long random secret to get
the same fake for the same value on every run. Without it a random key is used.

Compressed dumps: gzip -dc prod.sql.gz | dumpveil run - -c dumpveil.toml > safe.sql";

struct Args {
    cmd: String,
    input: Option<String>,
    config: Option<String>,
    output: Option<String>,
    emit_config: Option<String>,
    format: String,
    sample: u64,
    min_conf: Conf,
    auto: bool,
    key_env: Option<String>,
    dialect: Option<Dialect>,
    color: Option<bool>,
    allow_unparsed: bool,
    quiet: bool,
}

fn parse_args(argv: Vec<String>) -> Result<Args, String> {
    let mut a = Args {
        cmd: String::new(),
        input: None,
        config: None,
        output: None,
        emit_config: None,
        format: "text".into(),
        sample: 1000,
        min_conf: Conf::Medium,
        auto: false,
        key_env: None,
        dialect: None,
        color: None,
        allow_unparsed: false,
        quiet: false,
    };
    let mut it = argv.into_iter().peekable();
    let need = |it: &mut std::iter::Peekable<std::vec::IntoIter<String>>, flag: &str| {
        it.next().ok_or_else(|| format!("{flag} needs a value"))
    };
    while let Some(arg) = it.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (arg.clone(), None),
        };
        let val = |it: &mut std::iter::Peekable<std::vec::IntoIter<String>>| -> Result<String, String> {
            match &inline {
                Some(v) => Ok(v.clone()),
                None => need(it, &flag),
            }
        };
        match flag.as_str() {
            "-h" | "--help" | "help" if a.cmd.is_empty() || flag != "help" => a.cmd = "help".into(),
            "-V" | "--version" => a.cmd = "version".into(),
            "-c" | "--config" => a.config = Some(val(&mut it)?),
            "-o" | "--output" => a.output = Some(val(&mut it)?),
            "--emit-config" => a.emit_config = Some(val(&mut it)?),
            "--format" => {
                a.format = val(&mut it)?;
                if a.format != "text" && a.format != "json" {
                    return Err("--format must be text or json".into());
                }
            }
            "--sample" => a.sample = val(&mut it)?.parse().map_err(|_| "--sample needs a number (0 = every value)")?,
            "--min-confidence" => {
                a.min_conf = Conf::parse(&val(&mut it)?).ok_or("--min-confidence must be low, medium or high")?
            }
            "--auto" => a.auto = true,
            "--key-env" => a.key_env = Some(val(&mut it)?),
            "--dialect" => {
                a.dialect = Some(Dialect::parse(&val(&mut it)?).ok_or("--dialect must be postgres, mysql or sqlite")?)
            }
            "--color" => {
                a.color = match val(&mut it)?.as_str() {
                    "always" => Some(true),
                    "never" => Some(false),
                    "auto" => None,
                    _ => return Err("--color must be auto, always or never".into()),
                }
            }
            "--allow-unparsed" => a.allow_unparsed = true,
            "-q" | "--quiet" => a.quiet = true,
            f if f.starts_with('-') && f != "-" => return Err(format!("unknown option {f}")),
            _ => {
                if a.cmd.is_empty() {
                    a.cmd = arg;
                } else if a.input.is_none() {
                    a.input = Some(arg);
                } else {
                    return Err(format!("unexpected argument {arg}"));
                }
            }
        }
    }
    Ok(a)
}

fn open_input(path: &str) -> Result<Box<dyn BufRead>, String> {
    let r: Box<dyn Read> = if path == "-" {
        Box::new(io::stdin())
    } else {
        Box::new(File::open(path).map_err(|e| format!("cannot open {path}: {e}"))?)
    };
    Ok(Box::new(BufReader::with_capacity(1 << 20, r)))
}

fn sniff(r: &mut Box<dyn BufRead>, forced: Option<Dialect>) -> Result<Dialect, String> {
    let head = r.fill_buf().map_err(|e| e.to_string())?;
    if head.starts_with(&[0x1f, 0x8b]) {
        return Err("input is gzip-compressed; pipe it in: gzip -dc dump.sql.gz | dumpveil <cmd> -".into());
    }
    if head.starts_with(b"PGDMP") {
        return Err(
            "this is a pg_dump custom-format archive; convert it to SQL first: pg_restore -f dump.sql dump.pgdump"
                .into(),
        );
    }
    if head.starts_with(b"SQLite format 3") {
        return Err(
            "this is a SQLite database file, not a dump; create one with: sqlite3 app.db .dump > dump.sql".into()
        );
    }
    Ok(forced.unwrap_or_else(|| Dialect::sniff(head)))
}

fn random_key() -> Vec<u8> {
    let mut k = vec![0u8; 32];
    if let Ok(mut f) = File::open("/dev/urandom") {
        if f.read_exact(&mut k).is_ok() {
            return k;
        }
    }
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let local = 0u8;
    let seed = format!("{t}:{}:{:p}", std::process::id(), &local);
    dumpveil::sha256::sha256(seed.as_bytes()).to_vec()
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1).collect()) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("dumpveil: {e}\nrun `dumpveil --help` for usage");
            return ExitCode::from(2);
        }
    };
    match real_main(args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("dumpveil: {e}");
            ExitCode::from(2)
        }
    }
}

fn real_main(a: Args) -> Result<ExitCode, String> {
    let color_for = |tty: bool| a.color.unwrap_or(tty && std::env::var_os("NO_COLOR").is_none());
    match a.cmd.as_str() {
        "" | "help" => {
            println!("{HELP}");
            return Ok(ExitCode::SUCCESS);
        }
        "version" => {
            println!("dumpveil {VERSION}");
            return Ok(ExitCode::SUCCESS);
        }
        "transformers" => {
            let st = Style { color: color_for(io::stdout().is_terminal()) };
            for (n, d) in transform::ALL {
                println!("  {}  {}", st.cyan(&format!("{n:<30}")), d);
            }
            return Ok(ExitCode::SUCCESS);
        }
        "scan" | "run" | "verify" => {}
        other => return Err(format!("unknown command {other:?}; try scan, run, verify or transformers")),
    }
    let input = a.input.clone().ok_or("missing input file (use - for stdin)")?;
    let shown = if input == "-" { "<stdin>".to_string() } else { input.clone() };

    match a.cmd.as_str() {
        "scan" => {
            let mut r = open_input(&input)?;
            let d = sniff(&mut r, a.dialect)?;
            let t = Instant::now();
            let res = scan::scan(r, d, a.sample).map_err(|e| e.to_string())?;
            let secs = t.elapsed().as_secs_f64();
            let findings: Vec<_> = res.findings().into_iter().filter(|f| f.conf >= a.min_conf).collect();
            if let Some(path) = &a.emit_config {
                let key_env = a.key_env.clone().unwrap_or_else(|| "DUMPVEIL_KEY".into());
                std::fs::write(path, report::emit_config(&findings, &key_env))
                    .map_err(|e| format!("cannot write {path}: {e}"))?;
            }
            if a.format == "json" {
                print!("{}", report::scan_json(&shown, &res, &findings));
            } else {
                let st = Style { color: color_for(io::stdout().is_terminal()) };
                print!("{}", report::scan_text(&st, &shown, &res, &findings, secs));
                if let Some(p) = &a.emit_config {
                    println!("wrote {p}: review it, then  dumpveil run {shown} -c {p} -o safe.sql");
                } else if !findings.is_empty() {
                    println!("{}", st.dim(&format!("next: dumpveil scan {shown} --emit-config dumpveil.toml   or   dumpveil run {shown} --auto -o safe.sql")));
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        "verify" => {
            let mut r = open_input(&input)?;
            let d = sniff(&mut r, a.dialect)?;
            let t = Instant::now();
            let res = scan::scan(r, d, 0).map_err(|e| e.to_string())?;
            let leaks = scan::leaks(&res);
            if a.format == "json" {
                print!("{}", report::verify_json(&shown, &leaks));
            } else {
                let st = Style { color: color_for(io::stdout().is_terminal()) };
                print!("{}", report::verify_text(&st, &shown, &res, &leaks, t.elapsed().as_secs_f64()));
            }
            Ok(if leaks.is_empty() { ExitCode::SUCCESS } else { ExitCode::from(1) })
        }
        "run" => {
            let config = match &a.config {
                Some(p) => {
                    let src = std::fs::read_to_string(p).map_err(|e| format!("cannot read {p}: {e}"))?;
                    Config::parse(&src).map_err(|e| format!("{p}: {e}"))?
                }
                None => Config::default(),
            };
            if a.config.is_none() && !a.auto {
                return Err("nothing to do: pass -c dumpveil.toml and/or --auto".into());
            }
            let t = Instant::now();
            let findings = if a.auto {
                if input == "-" {
                    return Err("--auto needs a file (it reads the dump twice: once to detect, once to rewrite)".into());
                }
                let mut r = open_input(&input)?;
                let d = sniff(&mut r, a.dialect)?;
                let res = scan::scan(r, d, a.sample).map_err(|e| e.to_string())?;
                res.findings().into_iter().filter(|f| f.conf >= a.min_conf).collect()
            } else {
                Vec::new()
            };
            let mut opts = Options::with_findings(config, &findings);
            opts.allow_unparsed = a.allow_unparsed;
            let key_env =
                a.key_env.clone().or_else(|| opts.config.key_env.clone()).unwrap_or_else(|| "DUMPVEIL_KEY".into());
            let key = match std::env::var(&key_env) {
                Ok(k) if !k.is_empty() => k.into_bytes(),
                _ => {
                    if !a.quiet {
                        eprintln!(
                            "dumpveil: {key_env} is not set; using a random key (fakes will differ between runs)"
                        );
                    }
                    random_key()
                }
            };
            let engine = Engine::new(key);
            let mut r = open_input(&input)?;
            let d = sniff(&mut r, a.dialect)?;
            let (stats, dst) = match &a.output {
                Some(p) if p != "-" => {
                    let tmp = format!("{p}.partial");
                    let f = File::create(&tmp).map_err(|e| format!("cannot create {tmp}: {e}"))?;
                    let mut w = BufWriter::with_capacity(1 << 20, f);
                    let s = scrub::run(r, &mut w, d, &opts, &engine);
                    drop(w);
                    match s {
                        Ok(s) => {
                            std::fs::rename(&tmp, p).map_err(|e| format!("cannot write {p}: {e}"))?;
                            (s, p.clone())
                        }
                        Err(e) => {
                            let _ = std::fs::remove_file(&tmp);
                            return Err(e.to_string());
                        }
                    }
                }
                _ => {
                    let stdout = io::stdout();
                    let mut w = BufWriter::with_capacity(1 << 20, stdout.lock());
                    let s = scrub::run(r, &mut w, d, &opts, &engine).map_err(|e| e.to_string())?;
                    w.flush().map_err(|e| e.to_string())?;
                    (s, "<stdout>".to_string())
                }
            };
            if !a.quiet {
                let st = Style { color: color_for(io::stderr().is_terminal()) };
                eprint!("{}", report::run_text(&st, &shown, &dst, d.name(), &stats, t.elapsed().as_secs_f64()));
            }
            Ok(ExitCode::SUCCESS)
        }
        _ => unreachable!(),
    }
}
