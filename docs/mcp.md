# AI agents (MCP)

`rnews mcp` is a [Model Context Protocol](https://modelcontextprotocol.io)
server on standard input and output. Agents can extract articles, look up
stored articles, entities and stories, correct them, and manage sites and
feeds. Reviews and corrections train the engine like `rnews feedback`.

Tools take structured input (a JSON Schema each) and give structured
output (`structuredContent`, with an output schema). Each tool is marked
read-only or destructive. The tool names match the Go port (gnews), so an
agent works the same way with either program.

## Connecting

Claude Code:

```console
$ claude mcp add rnews -- rnews mcp
```

Any MCP client:

```json
{
  "mcpServers": {
    "rnews": { "command": "rnews", "args": ["mcp"] }
  }
}
```

Add `"--db", "FILE"` or `"--config", "FILE"` to `args` to use another
database or configuration.

## Tools

`rnews mcp` works through the servers of the client's configuration
(all of them, or the one `--server` names): stored articles come from
them, each article once, and reviews go to every server that stores the
article.

| tool | arguments | |
|---|---|---|
| `extract_article` | `url`, `html`?, `language`?, `nlp`? | extract an article |
| `fulltext` | `html`, `language`? | the article text of HTML |
| `build_source` | `url`, `only_homepage`?, `limit`? | a site's article URLs, categories and feeds |
| `list_servers` | | the servers, whether they answer, their sites |
| `search_articles` | `text`?, `site`?, `kind`?, `review_status`?, `limit`?, `offset`?, `server`? | stored articles |
| `get_article` | `url`, or `id` and `server` | a stored article with its text |
| `review_queue` | `limit`?, `server`? | stored articles to review, least certain first |
| `submit_review` | `url`, `server`?, and any of the fields below | review an article |
| `add_source` | `url`, `only_homepage`?, `limit`?, `server`? | have a server crawl a site |
| `crawl_now` | `url`?, `server`? | crawl now |
| `site_profile` | `site` | what was learned about a site |
| `news_sites` | `url`?, `country`?, `text`?, `limit`? | the built-in list of 14,000+ news sites |
| `list_sites` | `limit`? | stored sites with article counts and the last fetch |
| `list_runs` | `limit`? | recent crawls: found, saved, errors |
| `list_feeds` / `add_feed` / `remove_feed` | | feeds and their schedules |
| `find_entities` | `search`?, `type`?, `review`?, `limit`? | entities by name or alias; with `review: true`, those most worth checking |
| `entities_to_review` | `type`?, `limit`? | the same as `find_entities` with `review: true` |
| `get_entity` | `id` | an entity's profile |
| `update_entity` | `id`, any of `name`, `type`, `title`, `description`, `add_aliases`, `remove_aliases`, `meta`, `by` | correct an entity |
| `merge_entities` | `keep`, `drop` | join two entities into one |
| `delete_entity` | `id` | remove a wrong entity |
| `related_entities` | `id`, `role`?, `limit`? | entities named with it more often than chance, or its authors |
| `list_entities` | `type`?, `limit`? | the entities named by the most articles |
| `search_stories` / `list_stories` / `get_story` | | AI-written stories of groups of articles |
| `update_story` / `delete_story` | `id`, `title`?, `body`? | correct or remove a story |
| `delete_article` | `url` or `id` | remove a stored article |
| `quality_report` | | how well the stored data is extracted |
| `db_stats` | | counts of stored articles, reviews and crawls |
| `list_interests` / `add_interest` / `remove_interest` | | keywords, regexes, topics and entities to watch |
| `list_settings` / `set_setting` | | the server's live settings |

The Go port's names work too: `search_saved_articles`,
`get_saved_article`, `list_watches`, `get_config`, `update_config` and
`collect_articles` go to the tools above. Against a server, the tools
that work on stored data run on the server's database (the `CallTool`
call), so they give the same results either way.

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

## Agents helping

Agents are asked to help, never required to. When an agent connects, the
server's instructions ask it to fix wrong entities and stories it comes
across, and to change only what it is sure of. Prompts give it the steps:

| Prompt | Arguments | |
|---|---|---|
| `review_entities` | `limit`?, `type`? | check the entities most worth checking; fix type, name and aliases; merge duplicates; delete non-entities; confirm the right ones |
| `review_stories` | `limit`? | check stories against their sources; fix or delete them |
| `review_article` | `url` | review one article's extraction |
| `work_review_queue` | `limit`? | review the pages the classifier is least sure about |
| `fix_site_extraction` | `site` | find and fix a site's extraction pattern |
| `add_news_site` | `site` | check and add a news site |
| `research_topic` | `topic`, `days`? | research recent coverage of a topic |
| `news_briefing` | | a short briefing from the stories |

Results also carry `next_steps`: when there are entities worth checking,
the result says so. Each entity carries `review`, its reasons to check it:

| Reason | |
|---|---|
| `two_types` | its name is stored under another type too |
| `misc` | typed `MISC` |
| `short_person` | a person with a one-word name |
| `one_article` | named by one article only |

An entity confirmed or corrected gets `checked` (the time), `checked_by`
and, after a type change, `type_was` in its meta. It is not offered for
review again, and the correction counts at once in the learned type
rules ([entities](entities.md)).

## A review loop

An agent can work through the queue:

1. `review_queue` for the pages the classifier is least sure about.
2. For each, read the page and the extracted fields with `get_article`.
3. `submit_review` with `kind`, corrections of wrong fields, and cleaning
   rules when the same junk shows up on every page of a site.
4. `site_profile` shows what the site's profile has learned.

Agents run with your permissions: they can download pages and change the
database and the profiles. Connect agents you trust.
