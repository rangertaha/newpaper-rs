# The crawling service

`newspaperd` crawls news sites on a schedule, stores new articles in its
database, watches them for words and patterns, and notifies users of
the articles that match.
Clients on the same machine talk to it by gRPC; remote ones by HTTP/JSON.
Clients find new sites with their [search providers](cli.md#finding-news)
and send it what they find: it stores those articles and crawls their sites
from then on.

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

As your user, for desktop notifications (the system service has no
desktop session), with the user unit or by hand:

```console
$ systemctl --user enable --now newspaperd
$ newspaperd                         # ~/.config/newspaper/newspaperd.toml, ~/.local/share/newspaper
$ newspaperd --source https://www.example.com --interval 30
```

Both write their configuration file from a commented template on the first
run. The user unit uses the same port as the system one: run one of them.

## Controlling it

```console
$ newspaper add example.com                      # same as daemon add
$ newspaper add example.com --every 2h           # about every 2 hours, adapting
$ newspaper add news.example.org --every 30m --fixed   # exactly every 30 minutes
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

Every user of the machine can use the service through its gRPC address:
`newspaper tui`, `newspaper mcp` and `newspaper daemon` are its clients.
The database itself belongs to the service's dynamic user.

## Articles sent by clients

`AddArticles` takes up to 200 articles a call, such as the results of
`newspaper discover QUERY --add`. newspaperd downloads and stores those it
does not have, under the same rules as crawls (no private addresses unless
`allow_private_hosts`), and adds the site of each as a source, crawled on
the schedule from then on.

## Watching and notifications

`[watch]` lists what to watch new articles for: `keywords` (words or
phrases, whole words, any case) and `patterns` (regular expressions, any
case; `(?-i)` to match case):

```toml
[watch]
keywords = ["climate", "rate cut"]
patterns = ['\bCVE-\d{4}-\d+\b']
```

Matches are notified, and teach each site's profile what leads to them: a
logistic model over the words of a link's URL, its shape and the section
it was found in, trained by a gradient step on every article checked. Within
a crawl's `limit`, the links likeliest to match are downloaded first;
sections that gave matches are visited first and a level deeper; sites with
matches in their last five crawls are crawled twice as often.

Users are notified only of matches: after a crawl that stored articles
matching `[watch]`, `[notifications]` sends a desktop notification through
`notify-send`, or runs its `command` instead, with `NEWSPAPER_TITLE`,
`NEWSPAPER_BODY`, `NEWSPAPER_SOURCE`, `NEWSPAPER_MATCHES` (the rules
matched) and `NEWSPAPER_URLS` (one per line). New articles that match
nothing are not notified, and neither are errors: those go to the log
(the journal under systemd) and to the metrics (`newspaper daemon metrics`,
`GET /metrics`): `daemon.crawl_errors`, `daemon.store_errors` and
`daemon.notification_errors`. A failed crawl is also kept with the crawl's
record (`newspaper db crawls`) and shown by `newspaper daemon status`.

## Schedule

A site added with `--every` starts from its own interval instead of
`interval`; with `--fixed` it is crawled exactly that often. Neither goes
below `min_interval`, and adding a site again changes its settings.

Each site is crawled again after an interval that depends on the new
articles its last five crawls found. With one to ten per crawl on average
it stays at `interval`; more shortens it in proportion, down to a quarter.
With fewer than one, each empty crawl in a row doubles it, up to sixteen
times. Matches of the watch rules in the last five crawls halve it. It
always stays between `min_interval` and `max_interval`. Only articles not
already in the database are downloaded.
Each crawl is recorded with its counts and metrics (`newspaper db crawls`).

## Settings

In the `[daemon]` section of `newspaperd.toml`, or as flags of
`newspaperd`:

| key | flag | default | |
|---|---|---|---|
| `listen` | `--listen` | `127.0.0.1:7171` | gRPC address, loopback only |
| `public` | `--public` | | HTTP/JSON address for remote clients |
| `interval` | `--interval` | 60 | minutes between crawls of a new site |
| `min_interval` | `--min-interval` | 10 | shortest wait, minutes |
| `max_interval` | `--max-interval` | 1440 | longest wait, minutes |
| `workers` | `--workers` | 2 | crawls at once |
| `limit` | `--limit` | 50 | most articles downloaded per crawl |
| `state` | `--state` | `DATA_DIR/sources.json` | sources and schedule |
| `sources` | `--source` | | sites added on start |

The `[http]`, `[extract]`, `[learning]` and `[storage]` sections apply too.
newspaperd honors robots.txt unless `honor_robots_txt = false`.

## Its interfaces

newspaperd serves the same calls two ways:

- **gRPC** on `listen`, a loopback address (`127.0.0.1`, `::1`): for
  clients on this machine. It refuses to start with another.
- **HTTP/JSON** on `public`, off unless set, e.g. `0.0.0.0:8080`: for
  clients on other machines. Each call is `POST /v1/<Method>` with the
  request as JSON (the field names below) and the reply as JSON; errors are
  `{"error": "..."}` with an HTTP status. `GET /metrics` gives the metrics
  in the Prometheus format, `GET /healthz` says `ok`.

```console
$ curl -s -X POST -H 'content-type: application/json' \
    -d '{"text": "storm", "limit": 5}' http://newsbox.lan:8080/v1/ListArticles
```

Neither has authentication: anyone who reaches them can read the articles,
add sites and send reviews. newspaperd warns when the HTTP/JSON API listens
on an address other machines can reach; put it behind a firewall or a
reverse proxy with authentication if the network is not yours. It takes
only JSON bodies, which a web page of another site cannot send without the
browser asking first, and it never allows that. On a loopback address it
also answers only requests for a loopback host name, against DNS rebinding.

```{literalinclude} ../proto/newspaperd.proto
:language: protobuf
```
