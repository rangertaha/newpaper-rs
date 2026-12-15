# The crawling service

`newspaperd` crawls news sites on a schedule and stores new articles in the
database. `newspaper daemon` controls it over gRPC.

## Running it

From the packages, with systemd:

```console
$ sudo systemctl enable --now newspaperd
$ journalctl -u newspaperd -f
```

The unit runs newspaperd as a dynamic user with a read-only system, no
access to home directories and a private `/tmp`. It reads
`/etc/newspaper/newspaperd.toml` and keeps its files in
`/var/lib/newspaper` and `/var/cache/newspaper`. Restart it after changing
the configuration. To change the unit itself, use a drop-in
(`systemctl edit newspaperd`) rather than editing the installed file.

By hand, as your user:

```console
$ newspaperd                         # ~/.config/newspaper/config.toml, ~/.local/share/newspaper
$ newspaperd --source https://www.example.com --interval 30
```

## Controlling it

```console
$ newspaper daemon add https://www.example.com
$ newspaper daemon add https://news.example.org --only-homepage -n 20
$ newspaper daemon status [--json]
$ newspaper daemon crawl [SITE]          # now
$ newspaper daemon pause [SITE]          # all sites without SITE
$ newspaper daemon resume [SITE]
$ newspaper daemon remove URL
$ newspaper daemon metrics [--prometheus]
```

Sites added this way are kept across restarts. Sites in the `sources` list
of the `[daemon]` section are added on start; that does not change the
settings of sites already there.

The service's database belongs to its dynamic user; read it with
`sudo newspaper db list --db /var/lib/newspaper/articles.db`.

## Schedule

Each site is crawled again after an interval that depends on the new
articles its last five crawls found. With one to ten per crawl on average
it stays at `interval`; more shortens it in proportion, down to a quarter.
With fewer than one, each empty crawl in a row doubles it, up to sixteen
times. It always stays between `min_interval` and `max_interval`. Only articles not already in the database are downloaded.
Each crawl is recorded with its counts and metrics (`newspaper db crawls`).

## Settings

In the `[daemon]` section of the configuration, or as flags of
`newspaperd`:

| key | flag | default | |
|---|---|---|---|
| `listen` | `--listen` | `127.0.0.1:7171` | gRPC address |
| `interval` | `--interval` | 60 | minutes between crawls of a new site |
| `min_interval` | `--min-interval` | 10 | shortest wait, minutes |
| `max_interval` | `--max-interval` | 1440 | longest wait, minutes |
| `workers` | `--workers` | 2 | crawls at once |
| `limit` | `--limit` | 50 | most articles downloaded per crawl |
| `state` | `--state` | `DATA_DIR/sources.json` | sources and schedule |
| `sources` | `--source` | | sites added on start |

The `[http]`, `[extract]`, `[learning]` and `[storage]` sections apply too.
newspaperd honors robots.txt unless `honor_robots_txt = false`.

## The gRPC interface

newspaperd serves gRPC for clients on the same machine: control (status,
sources, crawls, metrics) and the articles it stored (lists with paging,
one article with its text, the review queue, reviews). `newspaper daemon`,
`newspaper tui` and the [client library](library.md#the-service-client)
use it.

It has no authentication, so newspaperd listens on loopback addresses only
(`127.0.0.1`, `::1`) and refuses to start on any other. Every user of the
machine can connect.

```{literalinclude} ../proto/newspaperd.proto
:language: protobuf
```
