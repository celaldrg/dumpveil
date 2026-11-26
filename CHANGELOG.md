# Changelog

## 0.1.0

First release.

- `scan`: profile every column of a PostgreSQL, MySQL or SQLite dump; detect emails, phones, IPs, cards (Luhn), IBANs (mod-97), SSNs, T.C. Kimlik numbers, JWTs, API keys, password hashes, names, addresses, birth dates, coordinates and PII inside free text; `--emit-config` writes a starter `dumpveil.toml`; text and JSON output
- `run`: rewrite only sensitive values with keyed, deterministic fakes (24 transformers), byte-exact passthrough for everything else, `--auto` detection, table truncation, fail-closed on unparseable data
- `verify`: check every value and exit 1 if real personal data remains; recognises dumpveil's own fakes
- Streaming: dumps of any size, stdin/stdout, COPY blocks, multi-row INSERTs, `$tag$` bodies, MySQL conditional comments, psql `\restrict` lines
- Zero dependencies; prebuilt binaries for Linux, macOS and Windows
