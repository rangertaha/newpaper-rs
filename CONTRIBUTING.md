# Contributing

Thanks for taking a look. Bug reports with the page URL, extraction fixes
and small focused pull requests are welcome.

## Build and test

```bash
make build        # cargo build --release
make test         # unit and integration tests
make check        # fmt, clippy, tests: run before every PR (CI runs only by hand; releases run it in Release)
make bench        # extraction scores on held-out sites
```

The tests need no network: they parse the pages in `tests/data`.

## Changing extraction

Extraction changes are judged on held-out sites, not on the pages you
looked at while making them. Run `make bench` before and after and put
both results in the pull request; it downloads the ScrapingHub and
newspaper4k data sets into `target/datasets` and scores 5-fold
cross-validation grouped by site. If the change affects the block model's
inputs, retrain it with `make train` and commit
`resources/model/blocks.json`.

A new extraction step is an `Extractor` added to the `Pipeline` in
`src/pipeline.rs`. Steps should count what they do with `metrics::incr` and
time themselves with `metrics::Timer`, and read and update the site's
profile when there is something to learn.

## Code style

```bash
cargo fmt
cargo clippy --all-targets --all-features -- -D warnings
```

Keep pull requests small and focused on one change. Update CHANGELOG.md
when the change is user-facing.

## Versions and dependencies

The version stays at 0.1.0 and dependencies stay at the versions in
`Cargo.lock`: do not bump either in a pull request. Builds use `--locked`.
Changes are listed under `[Unreleased]` in `CHANGELOG.md`.

## Code of conduct

This project follows the [Contributor Covenant](CODE_OF_CONDUCT.md).
