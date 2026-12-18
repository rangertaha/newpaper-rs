# newspaper

[![Build](https://github.com/rangertaha/rnews/actions/workflows/release.yml/badge.svg)](https://github.com/rangertaha/rnews/actions/workflows/release.yml)
[![Release](https://img.shields.io/github/v/release/rangertaha/rnews)](https://github.com/rangertaha/rnews/releases/latest)
[![crates.io](https://img.shields.io/crates/v/newspaper.svg)](https://crates.io/crates/newspaper)
[![docs.rs](https://img.shields.io/docsrs/newspaper)](https://docs.rs/newspaper)
[![Docs](https://img.shields.io/badge/docs-site-blue.svg)](https://rangertaha.github.io/rnews/)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue.svg)](LICENSE)
[![Rust 1.95+](https://img.shields.io/badge/rust-1.95%2B-orange.svg)](https://www.rust-lang.org)

News article discovery and extraction in Rust: the title, authors, publish
date, body text, top image, images, videos, meta data, keywords and a
summary of a news article, and the article links of a news site's home
page, sections and RSS feeds. It is a port of the Python
[newspaper4k](https://github.com/AndyTheFactory/newspaper4k) that keeps its
command line and its JSON output, and adds:

* a trained block model next to newspaper4k's heuristic, which extracts
  more of the article text on sites it has not seen (see
  [Benchmark](#benchmark))
* learning from every run: fetch timings, which sections and feeds of a
  site yield articles, URL shapes that are not articles, body locations,
  image fetches and crawl frequency are kept per site and used on the next
  run
* reviews by people or AI agents: whether a page is an article, corrections
  to its title, description, authors, date or text, CSS selectors and
  cleaning rules for a site. They train the classifier, fix the stored
  article with a revision history, and change how the site is parsed
* storage of articles in SQLite (sea-orm), with search and a review queue
* `rnews mcp`, a Model Context Protocol server for AI agents
* `newspaperd`, a systemd service that crawls sites on an adaptive
  schedule, keeps the feeds it finds (RSS, Atom, JSON Feed, news
  sitemaps) and reads each on its own schedule, watches new articles for keywords and regular expressions,
  learns which links and sections lead to matches, and notifies users of
  matches only. Clients on the machine use gRPC; remote ones HTTP/JSON
* a client for several servers at once (`[[servers]]`), with the
  articles merged and each shown once
* `rnews tui`, a terminal interface on ctm with Neovim-style keys: news,
  entities, topics, watches, sources and stats
* a pluggable pipeline: add, replace or remove extraction steps, and bring
  your own HTTP fetcher

## Requirements

* Linux (other Unix systems should work but are not tested)
* [Rust](https://www.rust-lang.org/tools/install) 1.95 or newer (edition
  2024) to build it; the repository pins 1.100 in `rust-toolchain.toml`

## Installation

Download the `.deb`, `.rpm` or tarball for x86_64 or aarch64 from the
[Releases](https://github.com/rangertaha/rnews/releases) page. They
hold static `rnews` and `newspaperd` binaries, the man pages, bash, zsh
and fish completions and the systemd unit.

```bash
sudo dpkg -i newspaper_0.1.0-1_amd64.deb      # or _arm64.deb
sudo rpm -i newspaper-0.1.0-1.x86_64.rpm      # or .aarch64.rpm
```

With Cargo:

```bash
cargo install newspaper
```

From source:

```bash
git clone https://github.com/rangertaha/rnews
cd rnews
make build        # target/release/rnews and newspaperd
make install      # into ~/.local/bin
```

## Usage

One article, as JSON:

```bash
rnews -u https://www.example.com/2024/05/01/some-story.html
```

Many articles, as CSV or text:

```bash
rnews --urls-from-file urls.txt --output-format csv -o articles.csv
cat urls.txt | rnews --urls-from-stdin --of text
```

A page you already have:

```bash
rnews --html-from-file page.html -u https://www.example.com/story.html
```

The options of newspaper4k's command line work the same: `-l/--language`,
`--browser-user-agent`, `--proxy`, `--request-timeout`, `--cookies`,
`--skip-ssl-verify`, `--max-nr-keywords`, `--skip-fetch-images`,
`--follow-meta-refresh`, `--skip-nlp`, `--read-more-link`. See
`rnews --help` and `man newspaper`.

### News sites

```bash
rnews source https://www.example.com --dry-run          # article URLs only
rnews source https://www.example.com -n 20 --save       # download, parse and store 20
```

### Stored articles

`--save` stores articles in the database (see
[Configuration and files](#configuration-and-files)).

```bash
rnews db list --site example.com
rnews db search climate summit
rnews db get 42
rnews db revisions 42
rnews db stats
```

### Reading in the terminal

```sh
rnews tui                # the articles of all servers, each once
```

Tabs of NEWS, ENTITIES, TOPICS, KEYWORDS, SOURCES and STATS, each a table
with row actions (`a`) and a menu to hide, move and sort columns (`m`).
NEWS loads more articles as you scroll; Enter slides a pane in from the
right with the article's text, topics and entities, Esc or `h` closes it.
Neovim keys throughout (`j`/`k`, `gg`/`G`, `gt`, `/`); see
[docs/cli.md](docs/cli.md#reading-in-the-terminal).

### Reviews and corrections

```bash
rnews review                     # stored articles the classifier is least sure of
rnews feedback URL --article --rating 4 \
    -c 'title=The Right Title' -c 'authors=Jane Doe, John Roe'
rnews feedback URL --kind listing                 # not an article
rnews feedback URL --strip 'title= \| Example News$' --remove 'div.newsletter-signup'
rnews feedback URL -s 'title=h1.headline'         # selector for the site
rnews stats example.com                           # what was learned about a site
rnews forget example.com
```

A review is stored, applied to the stored article (each changed field is a
revision with who made it), and trains the engine. What is learned is kept
in the profiles file; `--no-learn` neither uses nor changes it.

### AI agents (MCP)

`rnews mcp` serves the Model Context Protocol on standard input and
output. Tools: `extract_article`, `fulltext`, `build_source`,
`search_articles`, `get_article`, `review_queue`, `submit_review`,
`site_profile` and `db_stats`. For Claude Code:

```bash
claude mcp add rnews -- rnews mcp
```

or in any MCP client's configuration:

```json
{ "mcpServers": { "newspaper": { "command": "newspaper", "args": ["mcp"] } } }
```

An agent can work through `review_queue`, decide whether each page is an
article, and send corrections and cleaning rules with `submit_review`.

### The crawling service

```bash
sudo systemctl enable --now newspaperd
rnews server                       # or run it in the foreground, as yourself
rnews daemon add https://www.example.com
rnews daemon add https://news.example.org --only-homepage -n 20
rnews daemon status
rnews daemon crawl                 # all sites now
rnews daemon pause example.com
rnews daemon resume
rnews daemon metrics --prometheus
rnews daemon feeds                 # feeds found while crawling
rnews servers
```

The service reads `/etc/newspaper/newspaperd.toml`, keeps its database,
profiles and sources in `/var/lib/newspaper` and its caches in
`/var/cache/newspaper`, runs as a dynamic user with a read-only system, and
logs to the journal (`journalctl -u newspaperd`). Each site is crawled
again after an interval that shrinks when the last crawls found many new
articles and grows after empty ones (`interval`, `min_interval`,
`max_interval` in the `[daemon]` section, in minutes), and halves when they
found articles matching `[watch]`. Only articles not already in the
database are downloaded. The interface
([proto/newspaperd.proto](proto/newspaperd.proto)) is served by gRPC on
127.0.0.1:7171 for clients on the machine, and as HTTP/JSON on the
`public` address, if set, for remote ones. Neither has authentication.

### As a library

```rust
let mut a = newspaper::Article::new("https://www.example.com/story.html")?;
a.download().parse()?;
a.nlp()?;
println!("{} by {:?}\n{}", a.title, a.authors, a.text);

let text = newspaper::fulltext(&html, "en")?;

let site = newspaper::build("https://www.example.com", newspaper::Config::default(), false, false, false)?;
for url in site.article_urls() { /* ... */ }
```

Extraction steps implement `newspaper::Extractor` and are arranged in a
`newspaper::Pipeline` (`insert_before`, `insert_after`, `replace`,
`remove`). Downloads go through a `newspaper::Fetcher`, which you can
replace to add a cache or a headless browser. The `db` feature (on by
default) adds `newspaper::db` with the `Store` trait, and the `daemon`
feature adds `newspaper::daemon`; turn both off with
`default-features = false` for the extraction library alone.

## Configuration and files

Settings come from, in order, later ones winning:

1. built-in defaults
2. `/etc/newspaper/config.toml`
3. `~/.config/newspaper/config.toml` (`$XDG_CONFIG_HOME`)
4. environment variables (`NEWSPAPER_DB`, `NEWSPAPER_PROFILES`,
   `NEWSPAPER_SERVER`, ...)
5. command line flags

`--config FILE` (or `NEWSPAPER_CONFIG`) reads only that file. Unknown keys
are errors, so typos are caught.

```bash
rnews config init      # write a commented ~/.config/newspaper/config.toml
rnews config path      # files read, data and cache directories
rnews config show      # the settings the files give
```

```toml
[http]
request_timeout = 15
user_agent = "mybot/1.0 (+https://example.com/bot)"

[extract]
language = "en"
nlp = false

[storage]
database = "~/news/articles.db"
```

Files follow the [XDG Base Directory](https://specifications.freedesktop.org/basedir-spec/latest/)
layout for users and the FHS for the service:

| | user | service |
|---|---|---|
| configuration | `~/.config/newspaper/config.toml` | `/etc/newspaper/newspaperd.toml` |
| database, article texts, profiles | `~/.local/share/newspaper/` | `/var/lib/newspaper/` |
| the service's sources, traces | `~/.local/state/newspaper/` | `/var/lib/newspaper/`, `/var/log/newspaper/` |
| caches (downloaded pages, seen URLs) | `~/.cache/newspaper/` | `/var/cache/newspaper/` |
| logs | standard error | the journal |

Caches can be deleted at any time.

## How it works

An article goes through these steps, each timed and counted:

1. **fetch**: HTTP with per-site timeouts learned from response times, a
   browser User-Agent for sites that refuse the default, robots.txt
2. **site_rules**: elements removed by the site's cleaning rules
3. **title, authors, metadata, publish_date**: newspaper4k's extractors,
   or selectors learned from corrections
4. **body**: newspaper4k's gravity scoring, helped by where the body was
   found on earlier pages of the site
5. **images, videos**: skipping image downloads on sites where the meta
   image always wins
6. **body_model**: a small neural network scores every text block of the
   page, then a second network rescores each block from the scores around
   it. Its text replaces the heuristic's when the heuristic found much
   less
7. **field_rules**: patterns the site's cleaning rules strip from the title,
   description, text and authors
8. **classify**: a logistic regression on the page's features says how
   likely it is an article; reviews train it

Crawling a site keeps how many articles each section and feed yields, and
which URL shapes turn out not to be articles, to choose where to look and
what not to download next time. Everything learned is per site, in the
profiles file.

## Benchmark

Text extraction scored like newspaper4k's evaluation: shingle precision,
recall and F1 per page, and corpus BLEU, on the
[ScrapingHub benchmark](https://github.com/scrapinghub/article-extraction-benchmark)
(181 pages) and newspaper4k's
[article extraction dataset](https://github.com/AndyTheFactory/article-extraction-dataset)
(424 pages).

| | ScrapingHub F1 | BLEU | NAEB F1 | BLEU |
|---|---|---|---|---|
| newspaper4k (Python) | 0.936 | 0.951 | 0.903 | 0.869 |
| newspaper, heuristic only | 0.946 | 0.953 | 0.900 | 0.867 |
| newspaper, with the block model | **0.948** | 0.942 | **0.918** | 0.860 |

The block model rows are held out: 5-fold cross-validation over both data
sets grouped by site, so no page of a site is scored by a model that saw
the site. The shipped model is trained on all pages. One thread, the same
machine: 9.7 s for ScrapingHub and 32.4 s for NAEB, against 23.5 s and
91.4 s for newspaper4k.

```bash
make bench     # downloads the data sets into target/datasets
make train     # retrains resources/model/blocks.json
```

## License

Copyright (C) 2026 Rangertaha

This program is free software: you can redistribute it and/or modify it
under the terms of the GNU General Public License as published by the Free
Software Foundation, either version 3 of the License, or (at your option)
any later version. This program is distributed in the hope that it will be
useful, but WITHOUT ANY WARRANTY; without even the implied warranty of
MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General
Public License in [LICENSE](LICENSE) for more details.

newspaper is a port of newspaper4k (MIT,
Lucas Ou-Yang and Andrei Paraschiv); its body scoring descends from Goose
(Apache 2.0). See [NOTICE](NOTICE) and [GOOSE-LICENSE.txt](GOOSE-LICENSE.txt).
