# AI agents (MCP)

`newspaper mcp` is a [Model Context Protocol](https://modelcontextprotocol.io)
server on standard input and output. Agents can extract articles, look up
stored ones, and review them; reviews train the engine like
`newspaper feedback`.

## Connecting

Claude Code:

```console
$ claude mcp add newspaper -- newspaper mcp
```

Any MCP client:

```json
{
  "mcpServers": {
    "newspaper": { "command": "newspaper", "args": ["mcp"] }
  }
}
```

Add `"--db", "FILE"` or `"--config", "FILE"` to `args` to use another
database or configuration.

## Tools

`newspaper mcp` works through the servers of the client's configuration
(all of them, or the one `--server` names): stored articles come from
them, each article once, and reviews go to every server that stores the
article.

| tool | arguments | |
|---|---|---|
| `extract_article` | `url`, `html`?, `language`?, `nlp`? | extract an article |
| `fulltext` | `html`, `language`? | the article text of HTML |
| `build_source` | `url`, `only_homepage`?, `limit`? | a site's article URLs, categories and feeds |
| `discover` | `query`?, `providers`?, `language`?, `country`?, `limit`?, `sites`?, `add`?, `server`? | search news with the providers; `add` sends the articles to a server, which stores them and crawls their sites |
| `list_servers` | | the servers, whether they answer, their sites |
| `search_articles` | `text`?, `site`?, `kind`?, `review_status`?, `limit`?, `offset`?, `server`? | stored articles |
| `get_article` | `url`, or `id` and `server` | a stored article with its text |
| `review_queue` | `limit`?, `server`? | stored articles to review, least certain first |
| `submit_review` | `url`, `server`?, and any of the fields below | review an article |
| `add_source` | `url`, `only_homepage`?, `limit`?, `server`? | have a server crawl a site |
| `crawl_now` | `url`?, `server`? | crawl now |
| `site_profile` | `site` | what was learned about a site |

`submit_review` takes:

| field | |
|---|---|
| `is_article` | whether the page is a single news article |
| `kind` | `article`, `listing`, `video`, `gallery`, `paywall`, `error`, `advertisement` or `other` |
| `corrections` | right values: `title`, `description`, `text`, `authors` (comma separated), `publish_date`, `top_image`, `summary`, `language` |
| `selectors` | CSS selectors of fields on this site, e.g. `{"title": "h1.headline"}` |
| `cleaning` | `remove_selectors` (elements to drop on the site) and `strip_patterns` (field to regexes to remove) |
| `rating` | quality of the extraction, 1 to 5 |
| `source` | who reviews, e.g. `agent:claude` (default `agent:mcp`) |
| `note` | free text |

## A review loop

An agent can work through the queue:

1. `review_queue` for the pages the classifier is least sure about.
2. For each, read the page and the extracted fields with `get_article`.
3. `submit_review` with `kind`, corrections of wrong fields, and cleaning
   rules when the same junk shows up on every page of a site.
4. `site_profile` shows what the site's profile has learned.

Agents run with your permissions: they can download pages and change the
database and the profiles. Connect agents you trust.
