# newspaper

News article discovery and extraction in Rust. newspaper downloads a news
article and extracts its title, authors, publish date, body text, top
image, images, videos, meta data, keywords and a summary; it finds the
article links of a news site's home page, sections and RSS feeds. It is a
port of the Python [newspaper4k](https://github.com/AndyTheFactory/newspaper4k)
with the same command line and JSON output, plus:

- a trained block model that extracts more of the article text on sites it
  has not seen ([benchmark](benchmark.md))
- learning from every run and from reviews by people and AI agents
  ([how it learns](learning.md))
- storage in SQLite with search, a review queue and revision history
- an MCP server for AI agents ([MCP](mcp.md))
- `newspaperd`, a crawling service with an adaptive schedule
  ([the service](daemon.md))

```console
$ newspaper -u https://www.example.com/2024/05/01/some-story.html
$ newspaper source https://www.example.com -n 20 --save
$ newspaper db search climate summit
```

```{toctree}
:maxdepth: 2

install
cli
configuration
daemon
mcp
learning
library
benchmark
changelog
```
