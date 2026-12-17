# Command line

`rnews --help` and `man newspaper` list every option. Options of
newspaper4k's command line work the same.

## Articles

```console
$ rnews -u URL                                  # one article, as JSON
$ rnews -u URL1 -u URL2 --of csv -o out.csv     # several, as CSV
$ rnews --urls-from-file urls.txt --of text
$ cat urls.txt | rnews --urls-from-stdin
$ rnews --html-from-file page.html -u URL       # a page you already have
```

| option | |
|---|---|
| `-l`, `--language CODE` | language; detected from the page when not given |
| `--browser-user-agent UA` | User-Agent: `random` (default, a browser's per site), `named`, or the string to send |
| `--proxy URL` | HTTP and HTTPS proxy |
| `--request-timeout SECONDS` | default 7 |
| `--cookies 'a=1; b=2'` | cookies to send |
| `--skip-ssl-verify` | do not verify TLS certificates |
| `--max-nr-keywords N` | default 10 |
| `--fetch-images` | download images to choose the top image by size (off by default: images are kept as URLs) |
| `--skip-fetch-images` | do not download images (the default) |
| `--follow-meta-refresh` | follow `<meta http-equiv="refresh">` |
| `--skip-nlp` | no keywords or summary |
| `--ignore-robots` | do not check robots.txt |
| `--of`, `--output-format` | `json` (default), `csv` or `text` |
| `-o FILE` | write to a file |
| `--save` | store the articles in the database |

Each of these can also be set in the [configuration](configuration.md).

## News sites

```console
$ rnews source https://www.example.com --dry-run        # article URLs only
$ rnews source https://www.example.com -n 20 --save
$ rnews source https://www.example.com --only-homepage
```

`source` reads the home page, finds the category pages and RSS feeds, and
collects article links, skipping those seen in earlier runs (`--no-memo`
to keep them). `-n` limits how many are downloaded and parsed.

## The database

```console
$ rnews db list [--site S] [--kind K] [--status pending|reviewed|rejected]
$ rnews db search WORDS... [--site S]
$ rnews db get ID|URL [--format json|csv|text]
$ rnews db revisions ID|URL
$ rnews db delete ID|URL
$ rnews db crawls [--site S]
$ rnews db stats
```

## Servers

The client's configuration lists the newspaperd servers it uses, the
default first (see [configuration](configuration.md)). `--server NAME`, or
a URL, picks another for one command.

```console
$ rnews servers [--json]                 # which answer, their articles and sites
$ rnews --server newsbox daemon status
```

## Sites to crawl

```console
$ rnews add example.com --every 2h          # the default server crawls it
$ rnews --server newsbox add example.org --every 1d --fixed
$ rnews sources import news-sources.csv --approve
$ rnews sources reject spam.example --reason "not news" --purge
$ rnews sources approve spam.example
$ rnews sources list
```

A domain is enough; https is assumed. `--every` takes `30m`, `2h`, `1d` or
`1h30m`. See [the service](daemon.md#schedule).

`sources import` reads a CSV whose header names a `domain` or `url` column
(and optionally `title`, `country` and `enabled`), or a plain list of
domains or URLs, one a line, `#` starting a comment; `-` reads standard
input. Rows with `enabled=false` are skipped unless `--all`, and
`--country GB` keeps one country's. Without `--approve` the sites come in
paused, to start later with `sources approve` or `sources resume`.

`sources reject` marks a site invalid: it is kept, with the reason, but no
longer crawled, its feeds are no longer read, and imports and articles sent
by clients never add it again until `sources approve`. `--purge` deletes its
stored articles too. `sources remove` forgets a site, which can then be
added again.

## Reading in the terminal

```console
$ rnews tui                           # all servers as one list
$ rnews --server newsbox tui          # one server
```

The TUI is a client of [the service](daemon.md), built on ctm: six tabs
along the top, ctm's command line (`:`) and status bar at the bottom.

| tab | |
|---|---|
| NEWS | the articles (title, author, published, modified, read, site), loading more as the cursor nears the end; with several servers, all of them as one list, each article once |
| ENTITIES | people, organizations, places and events, searched by name or alias (`/`) |
| TOPICS | the IPTC media topics articles are tagged with, and how many each |
| KEYWORDS | what the servers watch for: keywords, regular expressions, topics, entities |
| SOURCES | the sites crawled: status, crawls, failures, articles, score, last crawl, last error |
| STATS | the server, the store's counts, the quality report and the metrics |

Enter on a row slides a pane in from the right: an article's title,
authors and publisher, description and text, with its topics and entities
on the right; an entity's or a topic's articles, topics and entities. Tab
moves between the text and the lists, Enter on an entry shows it, Esc goes
back to what was shown before, `h` closes the pane and `o` opens the link
in the browser. An article opened is marked read.

Each table has row actions (`a`) and a menu (`m`) to hide, move and sort
columns (or `k` up to the headings and `s` there):

| tab | actions |
|---|---|
| NEWS | read, archive, delete |
| KEYWORDS | edit, delete (`n` or `:add keyword\|regex\|topic\|entity VALUE` adds one) |
| SOURCES | pause, resume, crawl now, reject (with a reason), approve |

Read and archived marks are the reader's own, kept in
`~/.local/share/newspaper/tui.json`; delete removes the article from the
server.

| keys | |
|---|---|
| `j` `k`, `h` `l` | rows, columns |
| `gg` `G`, `^d` `^u` | first, last row, half a page |
| Enter, Esc or `h` | open the pane, close it |
| Tab, Shift+Tab, `gt` `gT`, `1`–`6` | next, previous tab, a tab |
| `a`, `m` | the row's actions, the table's menu |
| `/` | find articles (NEWS), search entities (ENTITIES) |
| `R` | load again |
| `q`, `:q` | quit |
| `:find WORDS` `:topic CODE` `:entity NAME` `:archived` `:all` | NEWS filters |
| `:server NAME`, `:server all` | another server, or all |

Reviews are sent with `rnews review` and `rnews feedback`.

## Reviews

```console
$ rnews review                                   # what to review first
$ rnews feedback URL --article --rating 4
$ rnews feedback URL --kind listing              # not an article
$ rnews feedback URL -c 'title=The Right Title' -c 'authors=Jane Doe, John Roe'
$ rnews feedback URL -c text=@body.txt           # a value from a file
$ rnews feedback URL -s 'title=h1.headline'      # a selector for the site
$ rnews feedback URL --remove 'div.newsletter'   # drop elements on the site
$ rnews feedback URL --strip 'title= \| Example News$'
$ rnews feedback --json review.json              # the whole review as JSON
```

Kinds are `article`, `listing`, `video`, `gallery`, `paywall`, `error`,
`advertisement` and `other`. `--source` says who reviews (default
`human:cli`). See [how it learns](learning.md) for what a review changes.

## What was learned

```console
$ rnews stats                    # every site, and the classifier
$ rnews stats example.com
$ rnews stats --prometheus       # this process's metrics
$ newspaper forget example.com
$ newspaper forget                   # everything
```

`--no-learn` runs without using or changing what was learned.

## Other commands

```console
$ rnews languages
$ rnews popular              # home pages of popular news sites
$ rnews sites --country gb   # known news sites (14,000+), by country or name
$ rnews sites https://www.bbc.co.uk/news   # is this a known news site?
$ rnews sites --country de --limit 20 --add   # crawl them on the server
$ rnews hot                  # trending search terms
$ rnews mcp                  # see MCP
$ rnews servers              # the servers of the configuration
$ rnews daemon ...           # see the service
$ rnews config path|show|init
```

## Global options

| option | environment | |
|---|---|---|
| `--config FILE` | `NEWSPAPER_CONFIG` | read only this configuration file |
| `--server NAME\|URL` | `NEWSPAPER_SERVER` | the newspaperd to use |
| `--db FILE` | `NEWSPAPER_DB` | article database |
| `--profiles FILE` | `NEWSPAPER_PROFILES` | learned profiles |
| `--no-learn` | | do not use or change the profiles |
| `-v`, `-vv` | `RUST_LOG` | more logging |
