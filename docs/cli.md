# Command line

`newspaper --help` and `man newspaper` list every option. Options of
newspaper4k's command line work the same.

## Articles

```console
$ newspaper -u URL                                  # one article, as JSON
$ newspaper -u URL1 -u URL2 --of csv -o out.csv     # several, as CSV
$ newspaper --urls-from-file urls.txt --of text
$ cat urls.txt | newspaper --urls-from-stdin
$ newspaper --html-from-file page.html -u URL       # a page you already have
```

| option | |
|---|---|
| `-l`, `--language CODE` | language; detected from the page when not given |
| `--browser-user-agent UA` | User-Agent header |
| `--proxy URL` | HTTP and HTTPS proxy |
| `--request-timeout SECONDS` | default 7 |
| `--cookies 'a=1; b=2'` | cookies to send |
| `--skip-ssl-verify` | do not verify TLS certificates |
| `--max-nr-keywords N` | default 10 |
| `--skip-fetch-images` | do not download images to choose the top image |
| `--follow-meta-refresh` | follow `<meta http-equiv="refresh">` |
| `--skip-nlp` | no keywords or summary |
| `--ignore-robots` | do not check robots.txt |
| `--of`, `--output-format` | `json` (default), `csv` or `text` |
| `-o FILE` | write to a file |
| `--save` | store the articles in the database |

Each of these can also be set in the [configuration](configuration.md).

## News sites

```console
$ newspaper source https://www.example.com --dry-run        # article URLs only
$ newspaper source https://www.example.com -n 20 --save
$ newspaper source https://www.example.com --only-homepage
```

`source` reads the home page, finds the category pages and RSS feeds, and
collects article links, skipping those seen in earlier runs (`--no-memo`
to keep them). `-n` limits how many are downloaded and parsed.

## The database

```console
$ newspaper db list [--site S] [--kind K] [--status pending|reviewed|rejected]
$ newspaper db search WORDS... [--site S]
$ newspaper db get ID|URL [--format json|csv|text]
$ newspaper db revisions ID|URL
$ newspaper db delete ID|URL
$ newspaper db crawls [--site S]
$ newspaper db stats
```

## Reading in the terminal

```console
$ newspaper tui
$ newspaper tui --addr 127.0.0.1:7171     # default: listen in [daemon]
$ newspaper tui --source human:alice      # who the reviews are from
```

The TUI is a client of [the service](daemon.md): it reads and reviews the
articles newspaperd stored, over gRPC, so the service must be running.
Articles fill a table (date, site, title, authors, words, article
score, review status) that loads more rows as you scroll, with the keys or
the mouse wheel. Enter or a click slides in a pane on the right to read the
selected article; in it, `j`/`k` scroll, `n`/`p` go to the next or previous
article and Esc closes it. Tab switches between all articles and the review
queue, `/` searches, `?` lists every key.

Single keys review the selected article, in the table or the reader: `a`
article, `x` not an article, `L` listing, `v` video, `g` gallery, `P`
paywall, `E` error page, `A` advertisement. Before that, `e` corrects a field
in place, `T` edits the text in `$EDITOR` and `1`-`5` rate the extraction;
corrections show in yellow until sent. A review is saved and trains the
engine like `newspaper feedback`, and the review queue moves on to the next
article.

## Reviews

```console
$ newspaper review                                   # what to review first
$ newspaper feedback URL --article --rating 4
$ newspaper feedback URL --kind listing              # not an article
$ newspaper feedback URL -c 'title=The Right Title' -c 'authors=Jane Doe, John Roe'
$ newspaper feedback URL -c text=@body.txt           # a value from a file
$ newspaper feedback URL -s 'title=h1.headline'      # a selector for the site
$ newspaper feedback URL --remove 'div.newsletter'   # drop elements on the site
$ newspaper feedback URL --strip 'title= \| Example News$'
$ newspaper feedback --json review.json              # the whole review as JSON
```

Kinds are `article`, `listing`, `video`, `gallery`, `paywall`, `error`,
`advertisement` and `other`. `--source` says who reviews (default
`human:cli`). See [how it learns](learning.md) for what a review changes.

## What was learned

```console
$ newspaper stats                    # every site, and the classifier
$ newspaper stats example.com
$ newspaper stats --prometheus       # this process's metrics
$ newspaper forget example.com
$ newspaper forget                   # everything
```

`--no-learn` runs without using or changing what was learned.

## Other commands

```console
$ newspaper languages
$ newspaper popular              # home pages of popular news sites
$ newspaper hot                  # trending search terms
$ newspaper mcp                  # see MCP
$ newspaper daemon ...           # see the service
$ newspaper config path|show|init
```

## Global options

| option | environment | |
|---|---|---|
| `--config FILE` | `NEWSPAPER_CONFIG` | read only this configuration file |
| `--db FILE` | `NEWSPAPER_DB` | article database |
| `--profiles FILE` | `NEWSPAPER_PROFILES` | learned profiles |
| `--no-learn` | | do not use or change the profiles |
| `-v`, `-vv` | `RUST_LOG` | more logging |
