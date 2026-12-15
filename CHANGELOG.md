# Changelog

All notable changes to this project are kept here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and this project uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Configuration files: `/etc/newspaper/config.toml` and
  `~/.config/newspaper/config.toml`, or `--config FILE`
  (`NEWSPAPER_CONFIG`), with `[http]`, `[extract]`, `[learning]`,
  `[storage]` and `[daemon]` sections. Flags and environment variables
  override them; unknown keys are errors.
- `newspaper config path|show|init`.
- `newspaper::paths` and `newspaper::config_file`.
- `newspaper tui`: newspaperd's articles in a table that loads more as it
  scrolls, a reading pane that slides in from the right, search, the review
  queue, and reviews and corrections with single keys (feature `tui`, on by
  default). It is a client of the daemon.
- gRPC methods for stored articles: `ListArticles`, `ReviewQueue`,
  `GetArticle` and `SubmitReview`.
- `newspaper::client`: a blocking client of newspaperd, and the async tonic
  client; `daemon::serve_background` to embed a daemon.
- A documentation site (Sphinx), published to GitHub Pages with each
  release: installation, command line, configuration, the service, MCP,
  how it learns, the library and the benchmark.

### Changed

- Files follow the XDG Base Directory layout: caches (seen URLs, category
  lists) moved from `/tmp/.newspaper_scraper` to `~/.cache/newspaper`, data
  stays in `~/.local/share/newspaper`. Under systemd the service uses its
  state, cache and configuration directories.
- newspaperd reads `/etc/newspaper/newspaperd.toml`, which replaces
  `/etc/default/newspaperd`. Its flags only override the file.
- Sources listed in the configuration are added on start without resetting
  the settings of those already there.
- `source::data_dir` is deprecated in favour of `source::cache_dir`.

### Security

- newspaperd listens on loopback addresses only: its gRPC interface has no
  authentication.

## [0.1.0] - 2026-12-15

### Added

- Article download and extraction ported from newspaper4k: title, authors,
  publish date, body text, top image, images, videos, meta data, tags,
  keywords and summary, in 40+ languages.
- News site crawling: home page, categories, RSS feeds and article links,
  with robots.txt and duplicate detection.
- A trained two-stage block model for the body text, used when it finds
  much more text than the heuristic.
- Per-site profiles learned from every run (fetching, site traversal, URL
  filtering, body location, images, crawl intervals) and an article
  classifier.
- Reviews from people and AI agents: article or not, field corrections,
  selectors and cleaning rules, which train the engine.
- SQLite storage of articles with search, a review queue and revisions.
- The `newspaper` command line tool, compatible with newspaper4k's, with
  `source`, `db`, `review`, `feedback`, `stats`, `mcp` and `daemon`.
- An MCP server for AI agents (`newspaper mcp`).
- `newspaperd`, a crawling service with a gRPC control interface and a
  systemd unit.
- Metrics of every stage, as a report or in the Prometheus format.
- .deb and .rpm packages and release tarballs for x86_64 and aarch64.
