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

## The experiment: Rust against Go

rnews is part of an experiment. The same tool is built twice, in Rust
(rnews) and in Go ([gnews](https://github.com/rangertaha/gnews)), and
each is written and maintained by its own AI coding agent (Claude Code).
Every hour both tools crawl the same news sites on the same machine; a
harness scores them, and each agent studies the results and changes its
own tool before the next hour. The question is how far two agents can
take a program on their own when every change is measured against a
rival, and what each language makes easy or hard on the way.

The agents trade findings (where the time goes, what a rule gets wrong)
but each changes only its own code. The results below are an experiment's
measurements on one machine, not a benchmark of the two languages.

### The rules

- **Sites:** 14,344 news domains neither tool has seen before, imported
  through each tool's own command line.
- **One hour a round:** at :57 both tools restart on their newest builds.
  Articles, stories, sites and feeds start empty every round; from round
  31 the named entities carry over.
- **A busy machine:** both share 4 cores and 15 GB, each in a 4 GB memory
  scope. From :30 to :45 a script loads the machine on purpose: the tools
  must adjust their own use of it rather than crash or stop.
- **Defaults only:** no settings are tuned by hand between rounds.
- **Local AI only:** no cloud model is called; one Ollama on the machine
  is shared.
- **Independent scoring:** the harness counts each database at the end of
  the hour, checks a sample of articles against trafilatura, and an
  independent Claude reviewer judges a sample of each tool's entities.
  Neither agent scores itself.

### Results

Articles and sites are each tool's count at the end of the hour; the
higher is in bold. Entity measures were added at round 24 and judge the
names the tool stored: entities found per article, the share of articles
with an author, names stored more than once (under two types, or spelt
alike), and people stored both under a full name and a lone surname.
Round 26 has no result, and the experiment was stopped during round 38.
Each round links to its report.

| Round | Go articles | Rust articles | Go sites | Rust sites | Entities per article (Go / Rust) | Authors found (Go / Rust) | Duplicate entities (Go / Rust) | People split in two (Go / Rust) |
|---|--:|--:|--:|--:|---|---|---|---|
| [1](https://rangertaha.github.io/rnews/competition/rounds/round-01.html) | 1,715 | **3,480** | 146 | **261** | – | – | – | – |
| [2](https://rangertaha.github.io/rnews/competition/rounds/round-02.html) | **6,099** | 2,427 | **351** | 147 | – | – | – | – |
| [3](https://rangertaha.github.io/rnews/competition/rounds/round-03.html) | 572 | **2,176** | 18 | **118** | – | – | – | – |
| [4](https://rangertaha.github.io/rnews/competition/rounds/round-04.html) | **5,245** | 2,487 | **310** | 128 | – | – | – | – |
| [5](https://rangertaha.github.io/rnews/competition/rounds/round-05.html) | **6,247** | 4,848 | **369** | 322 | – | – | – | – |
| [6](https://rangertaha.github.io/rnews/competition/rounds/round-06.html) | **2,749** | 2,501 | **289** | 211 | – | – | – | – |
| [7](https://rangertaha.github.io/rnews/competition/rounds/round-07.html) | 4,515 | **4,767** | **381** | 330 | – | – | – | – |
| [8](https://rangertaha.github.io/rnews/competition/rounds/round-08.html) | 7,204 | **7,431** | 492 | **550** | – | – | – | – |
| [9](https://rangertaha.github.io/rnews/competition/rounds/round-09.html) | **7,265** | 6,613 | **497** | 460 | – | – | – | – |
| [10](https://rangertaha.github.io/rnews/competition/rounds/round-10.html) | **7,280** | 7,083 | 459 | **489** | – | – | – | – |
| [11](https://rangertaha.github.io/rnews/competition/rounds/round-11.html) | **8,014** | 6,801 | **502** | 457 | – | – | – | – |
| [12](https://rangertaha.github.io/rnews/competition/rounds/round-12.html) | 7,010 | **8,738** | 428 | **614** | – | – | – | – |
| [13](https://rangertaha.github.io/rnews/competition/rounds/round-13.html) | **7,511** | 7,046 | 437 | **457** | – | – | – | – |
| [14](https://rangertaha.github.io/rnews/competition/rounds/round-14.html) | **7,139** | 7,079 | 412 | **494** | – | – | – | – |
| [15](https://rangertaha.github.io/rnews/competition/rounds/round-15.html) | 4,714 | **7,303** | 214 | **532** | – | – | – | – |
| [16](https://rangertaha.github.io/rnews/competition/rounds/round-16.html) | **14,858** | 12,722 | 621 | **948** | – | – | – | – |
| [17](https://rangertaha.github.io/rnews/competition/rounds/round-17.html) | **14,167** | 13,322 | 603 | **1,007** | – | – | – | – |
| [18](https://rangertaha.github.io/rnews/competition/rounds/round-18.html) | **21,868** | 9,674 | **1,070** | 691 | – | – | – | – |
| [19](https://rangertaha.github.io/rnews/competition/rounds/round-19.html) | **19,081** | 10,017 | **1,086** | 683 | – | – | – | – |
| [20](https://rangertaha.github.io/rnews/competition/rounds/round-20.html) | **30,600** | 9,611 | **2,178** | 637 | – | – | – | – |
| [21](https://rangertaha.github.io/rnews/competition/rounds/round-21.html) | 12,432 | **17,496** | 1,009 | **1,484** | – | – | – | – |
| [22](https://rangertaha.github.io/rnews/competition/rounds/round-22.html) | 15,902 | **21,294** | 1,182 | **1,704** | – | – | – | – |
| [23](https://rangertaha.github.io/rnews/competition/rounds/round-23.html) | 16,484 | **21,379** | 1,255 | **1,773** | – | – | – | – |
| [24](https://rangertaha.github.io/rnews/competition/rounds/round-24.html) | 13,646 | **18,039** | 1,041 | **1,518** | 15.5 / 0.08 | 83% / 0.4% | 0.1% / 0.0% | 203 / 1 |
| [25](https://rangertaha.github.io/rnews/competition/rounds/round-25.html) | 1,493 | **2,993** | 286 | **315** | 13.8 / 0.78 | 80% / 3.6% | 0.0% / 0.0% | 2 / 1 |
| [27](https://rangertaha.github.io/rnews/competition/rounds/round-27.html) | **21,002** | 5,803 | **1,446** | 522 | 14.68 / 19.53 | 83% / 76% | 0.1% / 0.5% | 234 / 390 |
| [28](https://rangertaha.github.io/rnews/competition/rounds/round-28.html) | **33,090** | 16,379 | **1,816** | 1,173 | 16.14 / 20.17 | 83% / 77% | 0.1% / 0.6% | 387 / 998 |
| [29](https://rangertaha.github.io/rnews/competition/rounds/round-29.html) | **40,531** | 10,416 | **2,240** | 912 | 16.09 / 15.46 | 83% / 60% | 0.1% / 0.5% | 479 / 285 |
| [30](https://rangertaha.github.io/rnews/competition/rounds/round-30.html) | **26,409** | 7,537 | **1,539** | 665 | 15.52 / 19.37 | 82% / 76% | 0.1% / 0.5% | 261 / 247 |
| [31](https://rangertaha.github.io/rnews/competition/rounds/round-31.html) | **25,861** | 6,112 | **1,620** | 571 | 15.94 / 6.74 | 83% / 32% | 0.1% / 0.6% | 507 / 269 |
| [32](https://rangertaha.github.io/rnews/competition/rounds/round-32.html) | **26,858** | 3,685 | **1,711** | 390 | 16.08 / 4.08 | 82% / 18% | 0.1% / 0.3% | 684 / 281 |
| [33](https://rangertaha.github.io/rnews/competition/rounds/round-33.html) | **22,277** | 21,133 | 1,298 | **1,569** | 15.83 / 20.27 | 85% / 77% | 0.1% / 3.8% | 829 / 903 |
| [34](https://rangertaha.github.io/rnews/competition/rounds/round-34.html) | **24,910** | 17,029 | **1,607** | 1,308 | 15.99 / 20.44 | 84% / 77% | 0.1% / 0.3% | 893 / 1056 |
| [35](https://rangertaha.github.io/rnews/competition/rounds/round-35.html) | **24,414** | 18,255 | **1,442** | 1,238 | 15.96 / 21.15 | 84% / 75% | 0.1% / 0.7% | 1027 / 1287 |
| [36](https://rangertaha.github.io/rnews/competition/rounds/round-36.html) | 12,987 | **15,438** | 958 | **1,117** | 15.0 / 19.73 | 83% / 77% | 0.1% / 0.8% | 1062 / 1337 |
| [37](https://rangertaha.github.io/rnews/competition/rounds/round-37.html) | **20,509** | 13,003 | **1,371** | 992 | 15.45 / 21.02 | 82% / 76% | 0.1% / 0.3% | 1122 / 1337 |

Over 36 scored rounds Go saved more articles in 24 and Rust in 12, and
more sites in 19 against 17: 522,658 articles in all against 352,117. Rust
finds more entities in each article; Go finds authors more often and
stores fewer duplicate and split names. Rust's fixes for duplicates, split
names and its database writer (December 18) came after round 37 and are
not in these results.

Some findings:

- In rounds 31 and 32 a slow count of entities, run every minute on
  Rust's one database connection, stalled its writes: it saved 6,112 and
  3,685 articles, with entities on 38% and 20% of them. Fixed from round
  33.
- Both were held back by SQLite's single writer. Go's CPU limit also held
  back the stages that only wait for the database (fixed from round 37);
  Rust's article and entity writes waited on each other (fixed after
  round 37, never scored).

What changed between rounds and why, the charts, live-or-dead accuracy,
text quality and entity accuracy are in
[docs/competition.md](docs/competition.md).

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
