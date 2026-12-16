# Command line: the shared specification

`rnews` (this crate) and `gnews` (the Go port) take the same subcommands and
options, so a command written for one runs on the other. Canonical names
come first; the names after them are aliases. Older names are kept as hidden
aliases.

## Targets: `-u`, `--url`

Wherever a command takes `-u`/`--url`, the value may be:

| Given | Read as |
|---|---|
| `https://site.example/2026/12/16/story.html` | one article |
| `https://site.example/` or `https://site.example/world/` (a home or section page) | the site, crawled from that page |
| `site.example` | the site, at `https://site.example/` |
| `192.0.2.7`, `192.0.2.7:8080`, `[2001:db8::7]:8080` | the site, at `http://` that address |
| `192.0.2.7/news/story-1234` | one article, over `http://` |

A URL is read alone when it looks like an article (a date, an id or a long
slug in its path); otherwise it is crawled like a site.

## The default command

Without a subcommand both tools work like newspaper4k's `python -m
newspaper`:

| Option | Meaning |
|---|---|
| `-u`, `--url URL` | article to download and parse |
| `--uf`, `--urls-from-file FILE` | URLs from FILE, one per line |
| `--us`, `--urls-from-stdin` | URLs from standard input |
| `--hf`, `--html-from-file FILE` | parse FILE (`-` for stdin) instead of downloading |
| `-l`, `--language CODE` | ISO-639-1 language (default: detected) |
| `--of`, `--output-format F` | `json`, `jsonl`, `csv`, `text` or `pretty` |
| `-o`, `--output-file FILE` | write to FILE |
| `-t`, `--threads N` | downloads at once |
| `--db PATH` | save to the SQLite database at PATH |

## Client options

| Option | Meaning |
|---|---|
| `-s`, `--server NAME\|URL` | server to use [`$NEWSPAPER_SERVER`; default: the first configured] |
| `--client-config FILE` | client configuration [`$NEWSPAPER_CLIENT_CONFIG`] |
| `--of`, `--output-format F` | on every listing: `json`, `jsonl`, `csv`, `text`, `pretty`, `table` |
| `--json` | the same as `--of json` |

## Commands

| Command | What it does |
|---|---|
| `article`, `a` | extract articles; the options of the default command |
| `source`, `build` | one site's articles: `URL` or `-u`, `--only-homepage`, `--only-in-path`, `--dry-run`, `-n`/`--limit N` (50), `--no-memo`, `--save`/`--db` |
| `search` (`discover`) | find articles through a search provider: `-p`/`--provider`, `-k`/`-q`/`--keyword`, `--topic`, `--location`, `--site`, `--country`, `-l`, `--period`, `--start-date`, `--end-date`, `-n`/`--max-results`, `--exclude`, `--keep-links`, `--publishers`, `--add` (send to the server) |
| `providers` | the search providers |
| `sources` | the server's sites: `list`, `add`, `remove`, `pause`, `resume`, `crawl`, `schedule`, `approve`, `reject` |
| `feeds` | the server's feeds: `list`, `add`, `remove`, `pause`, `resume`, `check`, `schedule` |
| `interests`, `watches` | what the server follows: `list`, `add --keyword\|--regex\|--topic\|--entity VALUE`, `remove` |
| `settings` | the server's live settings: `list`, `set KEY VALUE`, `reset KEY` |
| `topics` | IPTC Media Topics of `-u` (see [Topics and entities](#topics-and-entities)); `--lda` for latent topics over `--uf`/`--us`/arguments |
| `entities`, `entity`, `e` | named entities of `-u` (see below) |
| `fulltext FILE` | the article body of an HTML file, without the network |
| `languages` | supported languages |
| `popular` | well-known news sites |
| `hot` | trending searches |
| `version` | the version |
| `sites` | the catalogue of 14,000+ news sites: by country or name, `--add` |
| `cache` | memoized article URLs: `list`, `clear` |
| `db` | saved articles: `list`, `show`, `export`, `stats`, `sources`, `delete`, `search` |
| `quality` | how well saved articles, topics and entities are extracted |
| `mcp` | Model Context Protocol server for AI agents |
| `server`, `serve` | the news server (see below) |
| `tui` | read and review articles in the terminal |
| `servers` | the configured servers and whether they answer |
| `config` | configuration files and data paths |

`rnews` also has `review`, `feedback`, `stats`, `forget` and `model`, for
what its engine learns; `gnews` may leave them out.

## Topics and entities

```
rnews topics -u theguardian.com -n 30
rnews entities -u https://example.com/2026/12/16/story.html --type person
rnews e -u 192.0.2.7:8080 --of json
```

| Option | Meaning |
|---|---|
| `-u`, `--url TARGET` | an article, a site, or an address ([Targets](#targets--u---url)) |
| `-n`, `--limit N` | most articles read from a site (20) |
| `--max-categories N` | most section pages crawled |
| `--only-homepage` | links of the home page only |
| `--only-in-path` | only articles under the given URL's path |
| `--no-feeds` | leave out the site's feeds |
| `--no-memo` | read articles seen before too |
| `--max-age DURATION` | only articles published within DURATION (`36h`, `7d`) |
| `--since`, `--until DATE` | only articles published in that range |
| `-k`, `--top N` | topics shown (5); entities shown (20) |
| `--type T` | entities: `person`, `org`, `place` (also `location`), `event`, `misc`; any case |
| `--llm` | entities: typed extraction through the local Ollama model |
| `--of F` | `text` (`pretty`) or `json` |

Each entity lists its type, name, mentions and articles. The article's
authors are people with the role `author`, and its publisher an
organization with the role `publisher`.

## The server

`rnews server` and `gnews server` run the news server; `newspaperd` is the
same as `rnews server`.

| Option | Meaning |
|---|---|
| `-c`, `--config FILE` | server configuration, written from a template if missing |
| `--db PATH` | database |
| `--http ADDR` | the HTTP/JSON API |
| `--grpc ADDR` | the gRPC API for this machine (`gnews`: also `unix:PATH`) |
| `--init` | write the configuration if missing, then exit |
| `--check` | check the configuration, then exit |
| `--once` | run every job once, then exit |
| `--log-level L`, `--log-format F` | logging |

`rnews` still takes `--listen` (gRPC) and `--public` (HTTP), and `gnews`
takes `--listen` (HTTP) and `--socket` (gRPC). Both are hidden, and they go
away once nothing uses them.

## Live settings shared by both

`load.min_free_memory_mb`, `load.max_load_per_core`, `load.max_scale`,
`notifications.enabled`. Each tool lists its other keys with `settings list`.
