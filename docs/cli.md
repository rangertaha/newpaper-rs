# Command line

`newsr --help` and `man newspaper` list every option. Options of
newspaper4k's command line work the same.

## Articles

```console
$ newsr -u URL                                  # one article, as JSON
$ newsr -u URL1 -u URL2 --of csv -o out.csv     # several, as CSV
$ newsr --urls-from-file urls.txt --of text
$ cat urls.txt | newsr --urls-from-stdin
$ newsr --html-from-file page.html -u URL       # a page you already have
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
$ newsr source https://www.example.com --dry-run        # article URLs only
$ newsr source https://www.example.com -n 20 --save
$ newsr source https://www.example.com --only-homepage
```

`source` reads the home page, finds the category pages and RSS feeds, and
collects article links, skipping those seen in earlier runs (`--no-memo`
to keep them). `-n` limits how many are downloaded and parsed.

## The database

```console
$ newsr db list [--site S] [--kind K] [--status pending|reviewed|rejected]
$ newsr db search WORDS... [--site S]
$ newsr db get ID|URL [--format json|csv|text]
$ newsr db revisions ID|URL
$ newsr db delete ID|URL
$ newsr db crawls [--site S]
$ newsr db stats
```

## Servers

The client's configuration lists the newspaperd servers it uses, the
default first (see [configuration](configuration.md)). `--server NAME`, or
a URL, picks another for one command.

```console
$ newsr servers [--json]                 # which answer, their articles and sites
$ newsr --server newsbox daemon status
```

## Sites to crawl

```console
$ newspaper add example.com --every 2h      # the default server crawls it
$ newsr --server newsbox add example.org --every 1d --fixed
```

A domain is enough; https is assumed. `--every` takes `30m`, `2h`, `1d` or
`1h30m`. See [the service](daemon.md#schedule).

## Finding news

Search providers find articles and the news sites they are on. Google News
(`gnews`) is built in; plugins are commands (see
[configuration](configuration.md#search-providers)). They run in the
client only.

```console
$ newsr discover open source               # articles
$ newsr discover climate --sites           # the sites they are on
$ newsr discover --country GB --limit 20   # top stories
$ newsr discover rate cut --add            # send them to the server
$ newsr providers
```

With `--add` the server (`--server`, or the default) downloads and stores
the articles and crawls their sites from then on. Google News links are
first resolved to the articles' own addresses.

## Reading in the terminal

```console
$ newsr tui                           # all servers as one list
$ newsr --server newsbox tui          # one server
$ newsr tui --source human:alice      # who the reviews are from
```

The TUI is a client of [the service](daemon.md): it reads and reviews the
articles of the servers. Articles fill a table (date, site, title, authors,
words, article score, review status) that loads more rows as you scroll.
With several servers it starts on all of them as one list, newest first,
each article once, with the server that has it (`+1` when another has a
copy); `]s` and `[s` go through the servers one by one and back.

The keys follow Neovim. A count before a motion repeats it (`5j`, `10G`).

| keys | |
|---|---|
| `j` `k` | next, previous article |
| `gg` `G`, `nG` | first, last, row n |
| `^d` `^u`, `^f` `^b`, Space | half a page, a page |
| `H` `M` `L` | top, middle, bottom of the screen |
| `l` Enter, `h` Esc | open the article in the pane, close it |
| in the pane: `j` `k` `^e` `^y` `^d` `^u` `gg` `G` | scroll |
| in the pane: `n` `N`, `]]` `[[` | next, previous article |
| `^w w`, `^w h`, `^w l` | between the table and the pane |
| `gt`, Tab | articles, review queue |
| `/` | search |
| `]s` `[s` | next, previous server (or all) |
| `R` | reload |
| `:q` `ZZ` `:12` `:server NAME` `:server` `:review` `:articles` | commands |
| `?` | every key |

Reviews of the selected article, in the table or the pane: `a` article,
`x` not an article, and the other kinds after `m`: `ml` listing, `mv`
video, `mg` gallery, `mp` paywall, `me` error page, `ma` advertisement,
`mo` other. Before that, `c` changes a field (`ct` title, `cd` description,
`cw` authors, `cp` date, `ci` image, `cl` language, `cb` or `T` the text in
`$EDITOR`), `r1` to `r5` rate the extraction and `u` clears what is
pending; corrections show in yellow until sent, and `s` or `:w` sends them
alone. A review is saved and trains the engine like `newsr feedback`,
on every server that has the article, and the review queue moves on.

## Reviews

```console
$ newsr review                                   # what to review first
$ newsr feedback URL --article --rating 4
$ newsr feedback URL --kind listing              # not an article
$ newsr feedback URL -c 'title=The Right Title' -c 'authors=Jane Doe, John Roe'
$ newsr feedback URL -c text=@body.txt           # a value from a file
$ newsr feedback URL -s 'title=h1.headline'      # a selector for the site
$ newsr feedback URL --remove 'div.newsletter'   # drop elements on the site
$ newsr feedback URL --strip 'title= \| Example News$'
$ newsr feedback --json review.json              # the whole review as JSON
```

Kinds are `article`, `listing`, `video`, `gallery`, `paywall`, `error`,
`advertisement` and `other`. `--source` says who reviews (default
`human:cli`). See [how it learns](learning.md) for what a review changes.

## What was learned

```console
$ newsr stats                    # every site, and the classifier
$ newsr stats example.com
$ newsr stats --prometheus       # this process's metrics
$ newspaper forget example.com
$ newspaper forget                   # everything
```

`--no-learn` runs without using or changing what was learned.

## Other commands

```console
$ newsr languages
$ newsr popular              # home pages of popular news sites
$ newsr sites --country gb   # known news sites (14,000+), by country or name
$ newsr sites https://www.bbc.co.uk/news   # is this a known news site?
$ newsr sites --country de --limit 20 --add   # crawl them on the server
$ newsr hot                  # trending search terms
$ newsr mcp                  # see MCP
$ newsr servers              # the servers of the configuration
$ newsr providers            # the search providers
$ newsr daemon ...           # see the service
$ newsr config path|show|init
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
