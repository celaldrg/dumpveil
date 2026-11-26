# Contributing to dumpveil

Thanks for taking the time to help. Bug reports, ideas, docs fixes and code are all welcome.

## Before you start

- **Bugs:** open an [issue](https://github.com/celaldrg/dumpveil/issues/new) with the smallest dump snippet that reproduces it. **Never paste real personal data**: replace it by hand or run it through `dumpveil run` first.
- **Bigger changes:** open an issue first so we can agree on the approach.
- **New detectors or transformers** are very welcome; include tests with both positive and negative examples.

## Development setup

You need Rust 1.80 or newer. The crate has no dependencies.

```sh
git clone https://github.com/celaldrg/dumpveil
cd dumpveil
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
python3 examples/gen_demo.py   # regenerate the demo dumps after changing the generator
```

## Pull requests

1. Fork the repository and create a branch from `main`.
2. Keep the change focused: one fix or feature per pull request.
3. Add or update tests for any behaviour change. CI (including the PostgreSQL/MySQL round trip) must pass.
4. Update the README if you change commands, flags, output or transformers.
5. Test fixtures must be synthetic. Build token-like strings at runtime in tests so secret scanners do not flag the source.
