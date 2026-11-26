<p align="center">
  <img src="assets/banner.webp" alt="dumpveil: scrub personal data out of SQL dumps. Consistent fakes. Verified clean." width="100%">
</p>

<p align="center"><b>Turn a production SQL dump into one you can safely hand to a laptop, a staging server or a contractor.</b><br>
dumpveil finds the personal data, swaps it for consistent fakes, and proves nothing real is left. PostgreSQL, MySQL and SQLite dumps. One static binary.</p>

<p align="center">
  <a href="https://github.com/celaldrg/dumpveil/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/celaldrg/dumpveil/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/celaldrg/dumpveil/releases"><img alt="Release" src="https://img.shields.io/github/v/release/celaldrg/dumpveil?sort=semver"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-blue.svg"></a>
  <img alt="Rust 1.80+" src="https://img.shields.io/badge/rust-1.80%2B-orange">
  <img alt="Zero dependencies" src="https://img.shields.io/badge/dependencies-0-brightgreen">
</p>

## The problem

Every team eventually wants production data outside production: to reproduce a bug, to test a migration on real volumes, to give staging something better than `user1@test.com`. And every team then has to answer the same uncomfortable question: *where are the emails, phone numbers, card numbers and addresses in this 40 GB dump, and did we really get all of them?*

The usual answers are a hand-written `UPDATE users SET email = ...` script that nobody updates when the schema changes, or a hosted platform that needs a connection to your production database. dumpveil works on the dump file itself, offline:

1. **`scan`** profiles every column: column names *and* the values themselves (with real checksums: Luhn for cards, mod-97 for IBANs, the T.C. Kimlik and SSN rules), plus personal data hidden inside free text such as support tickets.
2. **`run`** rewrites only the sensitive values and leaves every other byte of the dump untouched. Fakes are keyed and deterministic, so the same email becomes the same fake in `customers`, `orders` and `users`, and your joins still work.
3. **`verify`** reads every value of the result and fails (exit 1) if anything real is left. dumpveil's fakes are recognisable on purpose (reserved `example.*` domains, documentation IP ranges, 555 numbers, card numbers with no real issuer), so a clean dump can be proven clean in CI.

## Why

Copying production data into dev is a widely felt, recurring pain, and the open-source tools for it have been abandoned or are tied to one database:

- **The two best-known open tools are gone or stalled.** [Neosync](https://github.com/nucleuscloud/neosync) (4.1k stars, launched on [Show HN](https://news.ycombinator.com/item?id=40443927) with "most teams can't [use production data] because of privacy/security issues") is now an archived repository. [Replibyte](https://github.com/Qovery/Replibyte) (4.4k stars) has 118 open issues and its last commit to `main` was in May 2024.
- **The features people keep asking for were never built.** Replibyte's roadmap still lists "Auto-detect sensitive fields" as not done ([issue #64](https://github.com/Qovery/Replibyte/issues/64)); SQLite support is an open request ([#194](https://github.com/Qovery/Replibyte/issues/194)); MySQL dumps fail to parse ([#284](https://github.com/Qovery/Replibyte/issues/284), [#170](https://github.com/Qovery/Replibyte/issues/170)).
- **Developers keep asking how to do this at all.** [Ask HN: How do you manage staging database content?](https://news.ycombinator.com/item?id=45661973) ("Staging gets a copy of prod... you'd probably need to censor some columns"), [Ask HN: What tools to grab slices of production?](https://news.ycombinator.com/item?id=20195262) ("the regulatory climate changing which discourages this"), and r/devops: [Creating test databases from the production database?](https://www.reddit.com/r/devops/comments/1io3ql6/creating_test_databases_from_the_production/)
- **Rules rot as schemas change.** From the [PostgreSQL Anonymizer thread](https://news.ycombinator.com/item?id=42694732): "The masking rules do need maintenance as our DB schema changes." Neon's guide states it plainly: "Neon does not detect PII automatically" ([Neon blog](https://neon.com/blog/handle-pii-staging-databases)). dumpveil's `scan` and `verify` exist so a new `customer_phone` column cannot slip through unnoticed.

dumpveil is the local, dependency-free version: no database connection, no account, no upload. Pipe a dump in, get a safe dump out.

<p align="center">
  <img src="assets/terminal-scan.webp" alt="dumpveil scan on the demo shop dump: 19 sensitive columns in 7 of 8 tables, with detected kind, confidence, suggested transformer and evidence" width="900">
</p>

## Install

```bash
cargo install --git https://github.com/celaldrg/dumpveil --tag v0.1.0
```

or download a prebuilt binary for Linux (x86_64 glibc/musl), macOS (Intel/Apple Silicon) or Windows from the [latest release](https://github.com/celaldrg/dumpveil/releases/latest). No runtime dependencies; the crate itself has zero dependencies.

## Quick start

```bash
# 1. What is in there?
dumpveil scan prod.sql

# 2. Write a starter config, review it, commit it next to your schema
dumpveil scan prod.sql --emit-config dumpveil.toml

# 3. Produce the safe copy (set a secret key so fakes are stable across runs)
export DUMPVEIL_KEY="$(openssl rand -hex 32)"
dumpveil run prod.sql -c dumpveil.toml --auto -o safe.sql

# 4. Prove it, e.g. as a CI gate before the dump is published anywhere
dumpveil verify safe.sql
```

Works with what your database already produces:

| Source | Command |
|---|---|
| PostgreSQL | `pg_dump --no-owner mydb > prod.sql` (plain format; COPY or `--inserts` both work) |
| MySQL / MariaDB | `mysqldump mydb > prod.sql` (extended INSERTs, backslash escapes, `/*!...*/` comments) |
| SQLite | `sqlite3 app.db .dump > prod.sql` |
| Compressed | `gzip -dc prod.sql.gz \| dumpveil run - -c dumpveil.toml > safe.sql` |

## Architecture

```
dump ──► lexer ──► statements / COPY rows ──► sql + copy parsers ──► values with byte spans
                                                     │
                       schema (CREATE TABLE) ────────┤
                                                     ▼
            scan:  detect (validators, free-text scanner, column names) ──► findings / leaks
            run:   plan per table ──► transform (keyed HMAC fakes) ──► splice into original bytes
```

| Module | What it does |
|---|---|
| `lexer` | Streaming statement splitter with a quote-aware state machine per dialect (standard strings, `E''`, backslash escapes, `$tag$` bodies, backticks, `[brackets]`, `--`/`#`/`/* */` comments, COPY blocks). Never loads the dump into memory; concatenating its events reproduces the input byte for byte (fuzz-tested). |
| `sql` | Parses `CREATE TABLE` (column names, types), multi-row `INSERT`/`REPLACE ... VALUES` in all three dialects and `COPY` headers. Returns spans, not copies. |
| `copy` | PostgreSQL COPY text format codec (`\N`, octal/hex/control escapes). |
| `detect` | Value validators: email, phone, IPv4/IPv6, cards (Luhn + issuer range), IBAN (69 countries, mod-97), US SSN, T.C. Kimlik No (both check digits), JWTs, well-known API token prefixes, and bcrypt, argon2, PBKDF2 and crypt password hashes. A free-text scanner finds the same inside sentences. Column-name classifier with camelCase/snake_case word splitting. |
| `scan` | Samples each column (default 1,000 values; `verify` checks all), combines name and value evidence into a confidence, suggests a transformer, and separates real hits from dumpveil's own fakes. |
| `transform` | 20+ transformers driven by HMAC-SHA256(key, value): format-preserving phones, checksum-valid fake cards/IBANs that no detector will flag, date shifting (Hinnant's civil-day algorithm), free-text scrubbing that keeps the sentence. |
| `scrub` | Rewrites only targeted values and splices them back into the original statement. Fails closed: data for a table with rules that cannot be parsed stops the run. |
| `sha256`, `config` | SHA-256/HMAC from FIPS 180-4 (NIST and RFC 4231 test vectors) and a TOML-subset parser, so there are no dependencies to audit. |

## Example

<p align="center">
  <img src="assets/demo.gif" alt="Terminal recording: dumpveil run --auto on the demo dump, the first customer rows before and after, then dumpveil verify reporting the result clean" width="900">
</p>

Real output on [`examples/shop.pg.sql`](examples/shop.pg.sql), a synthetic shop database (generated by [`examples/gen_demo.py`](examples/gen_demo.py); the same data also ships as a MySQL and a SQLite dump):

```text
$ dumpveil run examples/shop.pg.sql --auto -o safe.sql
dumpveil run  examples/shop.pg.sql → safe.sql · postgres
  2,674 rows read · 2,642 rows rewritten · 7,145 values replaced · 210.1 KB in 0.01s (15 MB/s)

  public.addresses.city            city         400
  public.addresses.postcode        digits       400
  public.addresses.street          address      400
  public.customers.date_of_birth   date:180     400
  public.customers.email           email        400
  public.customers.full_name       name         400
  public.customers.phone           phone        367
  public.orders.contact_email      email        608
  public.orders.ip_address         ip           608
  public.orders.shipping_name      name         608
  public.payments.card_number      card         429
  public.payments.iban             iban         179
  public.sessions.ip               ip           120
  public.sessions.session_token    token        120
  public.support_tickets.body      scrub        106
  public.users.email               email        400
  public.users.encrypted_password  password     400
  public.users.last_login_ip       ip           400
  public.users.username            username     400
```

Free text keeps its meaning, only the personal parts change:

```text
before: Order arrived damaged.\nYou can reach me at wei.hernandez56@corpmail.io or +49 30 817 8477.
after:  Order arrived damaged.\nYou can reach me at bea.marsh_ik2bm4@example.net or +49 55 501 1936.
```

And the gate, on the original and on the result:

```text
$ dumpveil verify examples/shop.pg.sql        # exit 1
  LEAK  public.customers.email           email           400/400 values  e.g. p•••••.d••••••@p••••••.a••
  LEAK  public.payments.card_number      card number     429/429 values  e.g. 5•••••••••••••••
  LEAK  public.payments.iban             iban            179/179 values  e.g. N•••••••••••••••••
  ...
✗ 14 column(s) still contain real personal data

$ dumpveil verify safe.sql                    # exit 0
✓ clean: no real emails, phones, IPs, card numbers, IBANs, SSNs, keys or password hashes found
  3,303 values recognised as dumpveil fakes
```

## Configuration

`dumpveil scan --emit-config` writes a commented starting point. The format:

```toml
[options]
key_env = "DUMPVEIL_KEY"        # env var holding the secret key

[columns]                       # a column with this name in any table
email = "email"

[tables."public.customers"]     # schema-qualified or bare table name
full_name     = "name"
date_of_birth = "date:90"       # shift up to ±90 days
notes         = "scrub"         # only rewrite PII found inside the text
vip           = "keep"          # never touch, even with --auto

[tables.sessions]
"@table" = "truncate"           # drop all rows, keep the schema
```

Rule precedence: table rule, then `[columns]`, then `--auto` detection. `dumpveil transformers` lists them all:

| Transformer | Output |
|---|---|
| `email` | `lena.marlowe_k3x9q2@example.net` (reserved domain, unique per input) |
| `phone` | same format, national part starts with 555 |
| `ip` | 192.0.2.0/24, 198.51.100.0/24, 203.0.113.0/24, 2001:db8::/32 |
| `card` / `iban` / `ssn` | checksum-valid but unissuable (9-prefix card, `ZZ` IBAN, 9xx SSN) |
| `name`, `first_name`, `last_name`, `username`, `address`, `city` | fictional values from built-in lists |
| `digits` | replace every digit, keep separators (postcodes, ids) |
| `date[:days]` | shift by a keyed offset, keep the time part |
| `geo` | coarsen to one decimal (~11 km) |
| `password` | bcrypt hash of `password`, so local logins work |
| `token`, `hash`, `uuid` | random-looking but deterministic replacements |
| `scrub` | rewrite emails, phones, IPs, cards, IBANs and keys inside free text |
| `redact[:text]`, `fixed:text`, `null`, `keep` | the obvious |

## Guarantees and limits

- **Byte-exact passthrough.** With no matching rules the output is identical to the input; with rules, only the targeted literals change (tested on all three dialects).
- **Consistent, keyed fakes.** Same key and value, same fake, across tables and runs. Without `DUMPVEIL_KEY` a random key is used and dumpveil says so. Keep the key secret: anyone with it can test guesses against the fakes.
- **Fails closed.** An `INSERT ... SELECT`, a positional INSERT for a table whose columns are unknown, or a COPY row with the wrong field count, for a table that has rules, stops the run with the line number. `--allow-unparsed` overrides.
- **Pseudonymisation, not anonymity.** Primary keys, timestamps and amounts are untouched, so records can still be linked to each other (that is the point for debugging). Treat the output as less sensitive, not as public.
- **Not detected by value:** names, addresses and birth dates are found by column name and value shape, not proven by checksum; bare digit runs (`4155552671`) are not treated as phone numbers to avoid flagging ids. Review `scan` output once per schema change.
- Plain SQL dumps only: convert custom-format archives with `pg_restore -f dump.sql dump.pgdump`.

## Development

```bash
cargo test                     # 70+ unit, fuzz and end-to-end tests
python3 examples/gen_demo.py   # regenerate the demo dumps
```

CI also restores the original and the scrubbed dumps into real PostgreSQL 16 and MySQL 8 servers, checks row counts and foreign keys, and runs `verify` on fresh `pg_dump`/`mysqldump` output.

## Credits

Ideas, not code, from [Replibyte](https://github.com/Qovery/Replibyte) (transformers on dump streams), [PostgreSQL Anonymizer](https://postgresql-anonymizer.readthedocs.io/) (declarative masking) and [Greenmask](https://github.com/GreenmaskIO/greenmask). Date arithmetic follows Howard Hinnant's public-domain [civil calendar algorithms](https://howardhinnant.github.io/date_algorithms.html). Demo card numbers are public test numbers; demo IBANs are the published example IBANs.

## License

[MIT](LICENSE)
