# rnews

> [!WARNING]
> 🚧 **Under construction.** rnews is still changing fast on its way to 1.0:
> commands, configuration and the database layout can change between
> commits. Pin a version if you depend on it.

[![Build](https://github.com/rangertaha/rnews/actions/workflows/release.yml/badge.svg)](https://github.com/rangertaha/rnews/actions/workflows/release.yml)
[![Release](https://img.shields.io/github/v/release/rangertaha/rnews)](https://github.com/rangertaha/rnews/releases/latest)
[![crates.io](https://img.shields.io/crates/v/newspaper.svg)](https://crates.io/crates/newspaper)
[![docs.rs](https://img.shields.io/docsrs/newspaper)](https://docs.rs/newspaper)
[![Docs](https://img.shields.io/badge/docs-site-blue.svg)](https://rangertaha.github.io/rnews/)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue.svg)](LICENSE)
[![Rust 1.95+](https://img.shields.io/badge/rust-1.95%2B-orange.svg)](https://www.rust-lang.org)

News collection in Rust: rnews finds the articles of news sites, extracts
them (title, authors, date, text, images, meta data), and keeps them in
SQLite with the people, organisations, places and topics they name. It
started as a port of the Python
[newspaper4k](https://github.com/AndyTheFactory/newspaper4k) and keeps its
command line and JSON output; it is now also a crawling service that runs
for days on thousands of sites.

**Documentation:** <https://rangertaha.github.io/rnews/>

## What it does

* **Extracts articles** with newspaper4k's heuristic plus a trained block
  model, which gets more of the text on sites it has not seen (see
  [Benchmark](#benchmark)).
* **Crawls on a schedule.** `newspaperd` (or `rnews server`) crawls each
  site again sooner when it had new articles and later when it had none,
  finds feeds (RSS, Atom, JSON Feed, news sitemaps) and reads each on its own
  schedule, and spreads its requests over many sites at once with a limit
  per site.
* **Adapts to the machine.** The number of workers and requests follows
  free memory and CPU, so it runs alongside other work. Sites that are down
  for hours or weeks are retried less often, then picked up again.
* **Names entities.** People, organisations, places and events, with each
  article's authors and publisher, kept once per name and type and linked
  to Wikidata where a built-in list knows them. Articles also get IPTC
  Media Topics, and similar articles are grouped into stories.
* **Learns per site.** It keeps which sections and feeds yield articles,
  URL shapes that are not articles, where the body is, and extraction rules,
  and uses them on the next run.
* **Takes corrections** from people or AI agents: whether a page is an
  article, the right title, authors or date, selectors and cleaning rules for
  a site, wrong entities. They fix the stored data and train the engine.
* **Watches for what you care about:** keywords, regular expressions,
  topics and entities. Matching links are fetched first, and matching
  stories can notify you (off by default).
* **Serves clients and agents:** gRPC on the machine, HTTP/JSON for remote
  clients, a terminal interface (`rnews tui`), Prometheus metrics, and
  `rnews mcp`, a Model Context Protocol server for AI agents.

## Install

Packages for x86_64 and aarch64 are on the
[Releases](https://github.com/rangertaha/rnews/releases) page:

```bash
sudo dpkg -i newspaper_0.1.0-1_amd64.deb      # Debian, Ubuntu
sudo rpm -i newspaper-0.1.0-1.x86_64.rpm      # Fedora, RHEL, openSUSE
sudo systemctl enable --now newspaperd        # start the service
```

They install the `rnews` and `newspaperd` binaries, the man pages, shell
completions, `/etc/newspaper/newspaperd.toml`, and systemd units for the
system and for users. The service is not started until you enable it.

The tarball has an installer that needs no package manager:

```bash
tar xf newspaper-0.1.0-x86_64-unknown-linux-musl.tar.gz
cd newspaper-0.1.0-x86_64-unknown-linux-musl
sudo ./install.sh --enable          # into /usr/local, as a system service
./install.sh --user --enable        # into ~/.local, as a user service
```

With Cargo, or from source:

```bash
cargo install newspaper             # installs rnews and newspaperd
git clone https://github.com/rangertaha/rnews && cd rnews
make build install                  # into ~/.local/bin
make install-service                # and a systemd user unit
```

Building needs Rust 1.95 or newer; the repository pins its toolchain in
`rust-toolchain.toml`. It runs on Linux; other Unix systems should work but
are not tested.

## Quick start

One article, as JSON (newspaper4k's options work the same; see
`rnews --help` and `man rnews`):

```bash
rnews -u https://www.example.com/2024/05/01/some-story.html
rnews --urls-from-file urls.txt --output-format csv -o articles.csv
rnews source https://www.example.com --dry-run      # a site's article URLs
```

A server that collects news:

```bash
rnews server &                                  # or: systemctl enable --now newspaperd
rnews add example.com --every 2h                # crawl a site on a schedule
rnews sources import sites.csv                  # or many: CSV or one domain a line
rnews interests add keyword climate             # what to look for first
rnews interests add entity "Volodymyr Zelensky"
rnews tui                                       # read it in the terminal
```

What has been stored:

```bash
rnews db search climate summit
rnews entities -u example.com                   # who and what a site names
rnews topics -u https://www.example.com/story   # IPTC topics of an article
rnews quality                                   # how well the data is extracted
rnews daemon metrics --prometheus
```

## Commands

| Command | What it does |
|---|---|
| `rnews -u URL` | extract one article (newspaper4k's command line) |
| `source` | find a site's articles: home page, sections, feeds |
| `server` | run the news server in the foreground |
| `add`, `sources` | the server's sites: add, import, reject, pause, crawl, remove |
| `daemon` | the server's status, crawls, feeds and metrics |
| `interests` | keywords, regexes, topics and entities to watch for |
| `settings` | change the server's settings while it runs |
| `db`, `entities`, `topics` | look up stored articles, entities and topics |
| `tui` | browse news, entities, topics, watches, sources and stats |
| `review`, `feedback`, `forget` | review articles, correct them, forget what was learned |
| `quality`, `stats`, `model` | extraction quality, what was learned, the body model |
| `sites`, `popular` | the built-in list of 14,000+ news sites |
| `mcp` | the Model Context Protocol server |
| `servers`, `config` | the servers and configuration in use |

Every command has `--help`. The full reference is in
[docs/cli.md](docs/cli.md).

## AI agents (MCP)

```bash
claude mcp add rnews -- rnews mcp
```

or in any MCP client's configuration:

```json
{ "mcpServers": { "rnews": { "command": "rnews", "args": ["mcp"] } } }
```

`rnews mcp` gives agents about 50 tools: extract and search articles,
manage sites, feeds, interests and settings, and read, correct, merge or
delete entities and stories. Its prompts ask an agent to help:
`review_entities` and `review_stories` hand it the entities and stories
most worth checking, with the reason each was picked, and `work_review_queue`
hands it the pages the classifier is least sure of. Every tool and prompt is
listed in [docs/mcp.md](docs/mcp.md).

## As a library

```rust
let mut a = newspaper::Article::new("https://www.example.com/story.html")?;
a.download().parse()?;
a.nlp()?;
println!("{} by {:?}\n{}", a.title, a.authors, a.text);

let text = newspaper::fulltext(&html, "en")?;
```

Extraction steps implement `newspaper::Extractor` and are arranged in a
`newspaper::Pipeline`; downloads go through a `newspaper::Fetcher` you can
replace. The `db` and `daemon` features (on by default) add storage and the
server; `default-features = false` gives the extraction library alone. See
[docs.rs/newspaper](https://docs.rs/newspaper).

## Configuration and files

Settings come from, later ones winning: built-in defaults,
`/etc/newspaper/config.toml`, `~/.config/newspaper/config.toml`,
environment variables (`NEWSPAPER_DB`, `NEWSPAPER_SERVER`, ...), and flags.
The server reads `/etc/newspaper/newspaperd.toml`; many of its settings can
also be changed while it runs (`rnews settings`).

```bash
rnews config init      # write a commented ~/.config/newspaper/config.toml
rnews config path      # the files read and where data is kept
```

Files follow the [XDG Base Directory](https://specifications.freedesktop.org/basedir-spec/latest/)
layout for users and systemd's directories for the service:

| | user | service |
|---|---|---|
| configuration | `~/.config/newspaper/` | `/etc/newspaper/` |
| database, article texts, what was learned | `~/.local/share/newspaper/` | `/var/lib/newspaper/` |
| the server's sites, traces | `~/.local/state/newspaper/` | `/var/lib/newspaper/`, `/var/log/newspaper/` |
| caches (downloaded pages) | `~/.cache/newspaper/` | `/var/cache/newspaper/` |
| logs | standard error | the journal (`journalctl -u newspaperd`) |

Caches can be deleted at any time. Full details:
[docs/configuration.md](docs/configuration.md).

## How it works

The server is a graph of small nodes joined by queues: fetch, parse the
page, find the body, extract fields, check, name entities, store. Each node
runs as many workers as it needs, which the server adds and removes from
how long items wait. Edges carry weights learned from outcomes, so steps
that rarely change the result can be skipped, and nodes can be fused once
their work is predictable. Every node reports to Prometheus and to traces.
See [docs/architecture.md](docs/architecture.md) and
[docs/entities.md](docs/entities.md).

## The competition

rnews competes with [gnews](https://github.com/rangertaha/gnews), a Go
port, in hourly rounds on the same 14,344 sites and the same machine:
articles saved, sites alive, the quality of the text, and entities, judged
in part by an independent reviewer. Results, charts and a report for every
round are in [docs/competition.md](docs/competition.md).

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

rnews is a port of newspaper4k (MIT,
Lucas Ou-Yang and Andrei Paraschiv); its body scoring descends from Goose
(Apache 2.0). See [NOTICE](NOTICE) and [GOOSE-LICENSE.txt](GOOSE-LICENSE.txt).
