# Changelog

All notable changes to this project are kept here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and this project uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- README rewritten for what rnews is now: an under-construction notice,
  the server, entities, agents (MCP), install with packages or the
  tarball's installer, a command table, the file locations, the competition.

### Fixed
- Reads beside the writer: the reads every crawl makes (known links, an
  article by URL, a site's feeds) go to four read-only connections, so
  they no longer wait behind the writer's batches. While entities were
  written on a copy: 89 ms a read at the median before, 14 ms after
  (slowest 1,166 ms before, 51 ms after).
- The service log no longer repeats sqlx's note on each wait for the
  connection (20,561 in round 38) or html5ever's notes on odd markup.
- Review of the entity fixes: a surname two people share is decided by
  the article, never linked to a place or organisation of the same name;
  a name joined to another type's entity no longer gives it the forms
  derived for its own type; names are compared by their match keys, so
  accented ones join too; one-word people are judged by their cleaned
  name; a mononym no list knows ("Lula") is kept; a lone given name or
  common word ("Taylor", "King") is not joined to the one full name it
  ends; entities an agent checked are never joined or retyped; two
  unsettled names are no longer joined at random; the link cache drops
  the forms of entities it no longer names, and starts without forms so
  an entity's first article stores them.
- Entity writing, the database's busiest work: the link cache starts with
  the entities seen in 2 or more articles, each the meaning of its name
  in any scope, and a name used twice for one entity counts so too.
  Replaying 300 articles of round 37 on a copy: 168 ms an article before,
  67 ms after. Forgetting entities from the cache is one pass for a
  whole repair; it was a pass over the cache for each entity, under its
  lock, and a scan of the cache for each name it knew in any scope.
- Duplicate entities: a name tagged with another type now joins a stored
  entity found in 3 or more articles ("USA Today" the organisation, not a
  new person from a byline). The pass that joins names stored under two
  types runs every 3 minutes on its own node, no longer behind rule
  learning that could wait on the connection for minutes, and joins
  copies seen in fewer than 3 articles. On the round 35 data, duplicates
  fall from 0.7% to 0.06%.
- Split people: a one-word person ("Garcia", "Contributor") is stored only
  when the lists give it as a person, or when it is a given name or
  surname that at most one stored person has. A surname that several
  people share still links to one of them when the article's context
  decides. Stored one-word people join the one person with that surname,
  or are typed MISC when the word is no name. On the round 35 data, split
  people fall from 1,289 to 953.

- Entity typing: the learned last-word prior no longer learns `MISC`. It
  had learned 92 words ("hall", "park", "mary"), and those blocked people
  such as "Lisa Park" from being typed as people, round after round. A
  known first name with a known surname now makes a person whatever the
  prior says. People stored as `MISC` by earlier builds are typed again
  by the learn step, 2,000 at a time (2,233 on round 31's data).
- Publish dates: a date later than the latest time anywhere (UTC+14) is
  dropped; a slug's leading number after `/YYYY/MM/` is not a day
  (`/2026/12/29-avocats-…` was dated the 29th). The Go
  agent found 44 future-dated Rust articles in iteration 20.

- Authors: web addresses and social sites ("www.crosswalk.com",
  "www.facebook.com") are not kept as names; a page whose author
  elements hold more than four names (a sidebar of the site's writers)
  keeps its structured-data authors, or its first byline; "Contributor",
  "Correspondent", "Columnist" and "Staff Writer" after a name are
  dropped. Found in a sample of iteration 19's articles: 4 of 15 had a
  wrong author.

- Entity resolution applies its rules (same Wikidata ID, same name and
  type, a lone surname's one person) before reading any candidate's
  topics or co-occurrence, which only scoring uses (the Go port's
  finding). Counted as `resolve_by_rules` and `resolve_scored`.
- The network share no longer shrinks by compounding while memory is
  held but above the floor: memory a burst left does not come back when
  fewer downloads run, and iteration 19 ran 2 of 128 downloads for its
  last 40 minutes. Short of the floor it is the part of the floor still
  free; otherwise the configured count, or more with room.

- The co-occurrence count starts from the candidate entity's latest 200
  articles, through a new `idx_mentions_recent (entity, article)` index
  (the Go port's), and reads each article's mentions; SQLite had started
  from the other names' mentions and scanned all of them (found by the Go
  port). 1.8 ms a candidate on a live copy, from 4-8 ms.

- The server hands malloc's free memory back to the system when it holds
  more than 128 MB of it, and reports `memory_malloc_used_bytes` and
  `memory_malloc_free_bytes`. In iteration 19 it held 2.8 GB in two
  malloc arenas, and its network share stayed at 6 of 128 downloads.

- Parsing and enriching always get at least half the cores between them,
  past one replica each. On a busy machine the CPU share fell to its
  floor and the crawl graph ran one parser with 256 pages waiting.

- The frontier holds at most 8 downloaded pages for each crawl that is
  not taking them yet; its fetchers wait instead of downloading more. In
  iteration 18 parsing fell behind and the server grew to 3.4 GB of its
  4 GB cgroup in 15 minutes with pages nobody had read.

- Resolving an entity counts its co-occurrence in one SQL query over its
  latest 200 articles, instead of reading back every article link of
  every candidate. In iteration 17 writing one article's entities took
  500 ms and grew as the hour went on.
- When the enrichment queue is full the server leaves the article
  unenriched for `rnews db enrich` (counted as
  `daemon_enrich_deferred_total`) instead of writing it inline, which
  held up storing: 1,385 inline writes had left 256 articles waiting.

- When the CPU share leaves fewer replicas than the nodes want, they go
  to the node with the most work per replica, not to every node in
  proportion: on a busy machine the store node had one replica and 170
  articles waiting while parsing kept two.
- Prometheus output puts labels after a metric's full name for counters
  and timings too (`flow_wait_seconds_count{node="keep"}`, not
  `flow_wait_node__keep___seconds_count`).

- A crawl stores each article's row and moves on: the article's topics,
  publisher and entities are written by one background writer (at most
  4,096 waiting, inline past that). In the live run a save took 1.5 s at
  the median and 12 s at p90, and the crawl queued no new downloads
  meanwhile. Entity counts are summed by SQLite instead of reading every
  link back.
- The server keeps glibc to two malloc arenas (unless `MALLOC_ARENA_MAX`
  is set): with about 180 threads it had grown to 3.5 GB.
- The URL frontier scanned every queued download on each pick, parsing its URL and taking two locks per job, under the queue's lock. It now keeps one heap per site and a heap of sites by their best job, so a pick looks only at the best sites.
- All network work went through one blocking HTTP client, which does every handshake, read and decryption on one thread of its own; hosts are now spread over four clients. Connections time out after 3 s of connecting instead of the whole request timeout, idle ones close after 20 s (at most 2 per host), and a DNS cache miss no longer runs on a client's network thread.
- Checking whether a crawl's links were already stored scanned the whole articles table, full rows and stored HTML included, once per link (`canonical` had no index): 155 GB of reads in half an hour on 14k sites, and every save waited behind them. `canonical` is indexed, and a crawl's or feed's links are checked in one query that reads only the URL columns (`Store::known_urls`). SQLite runs with `synchronous=NORMAL` (safe with WAL) and a 64 MB page cache, so a save no longer fsyncs every statement.
- `rnews server` crawled two sites per share unit when its config set no `workers`, not the daemon's default of eight: after probes, Rust crawled 8 sites at once against gnews's 59.
- Entity extraction, from an audit of 1,500 crawled articles and cases shared with the Go port:
  - names no longer pick up leading sentence words ("However Trump"), determiners and calls to action ("Get ST"), titles inside a phrase ("G20 Mr Trump"), possessives ("Donald Trump's G20"), a lone letter ("H Res"), trailing "LIVE", or a place after "of" ("Kevin Kiley of California");
  - boilerplate ("Getty Images", "Independent Membership"), lone cue words ("Department"), headlines in capitals or title case, and Greek articles inside a phrase are no longer names;
  - mastheads and editorial desks in several languages ("The Straits Times", "DER SPIEGEL", "Redação", "Redazione Adnkronos") are organizations, and a byline organization wins over the type the text gave the same name;
  - places are typed by their words ("Red Sea", "Middle East", "Los Angeles");
  - a surname alone ("Trump") links to the one person with it, even where the text gave it no type.
- Fewer missed articles:
  - pages that declare themselves articles (og:type, JSON-LD) count from 80 words, not 300;
  - feed items left for a later read are no longer hidden by a 304 reply;
  - /sitemap-google-news.xml and /sitemap_news.xml are tried when robots.txt names no sitemap.
  - comment feeds (`/comments/feed/`) are no longer read as news feeds; those kept before are dropped.
  - links to icons, images, styles, scripts, fonts, documents and archives are no longer fetched as articles.
- Extraction cleanup (a `cleanup` pipeline step), from an audit of top sites with the Go port:
  - authors that are the site, the publisher, the domain or a section of the URL ("Nekrolog", "24sata", "البيان") are dropped; "&amp;amp;" is unescaped and "A & B" split;
  - a title cut short at a parenthesis takes og:title without the site's brand;
  - a publication time without a zone takes the zone of the modification time when they are the same moment;
  - section labels, a kicker repeating the title, datelines and bylines ("بقلم: …") at the head of the body, and "read also" links, paywall notes ("Les hele saken med abonnement"), trailing tags and promotions ("Suivez-nous…") at its end are removed.
- Two-word phrases that the text also writes in lower case ("Roll Call", "House Clerk") are no longer people; "U.S. House" and the like are organizations; capitalized datelines ("LONDON") are written as names.

### Changed

- Files in the standard Linux places. Extracted article texts are data,
  not cache: they moved from `~/.cache/newspaper/articles` to
  `~/.local/share/newspaper/articles` (`/var/lib/newspaper/articles` for
  the service), since the database keeps no full text. The service's
  sources and schedule moved to `$XDG_STATE_HOME/newspaper`
  (`~/.local/state/newspaper`), its traces to the logs folder
  (`/var/log/newspaper` under systemd, `LogsDirectory=` in the unit).
  Files where an earlier version kept them are moved on first use.
- Release tarball: `install.sh` installs the binaries, man pages,
  completions, configuration and the systemd service (system-wide or
  `--user`, `--enable` to start it); `make install-service` installs the
  user service from source. The tarball step called the old binary name.
- Documentation: entities, architecture and the competition with the Go
  port, with charts; the MCP page lists every tool and the agent prompts.

- Entities: built-in word lists (`src/gazetteer.rs`, about 1.2 MB
  compressed). 18,000 well-known people, 3,000 organizations and 5,200
  recurring events and holidays (Wikidata) are typed at once and get
  their Wikidata id. Cities of 15,000+ people and first-level regions
  (GeoNames) and US counties (Census) are places, with country,
  population and GeoNames id in the meta; a single-word city counts only
  when big and no one's name or an everyday word. US-listed companies
  (Nasdaq) and company suffixes in many countries (Inc, GmbH, S.A., plc)
  mark organizations, with the ticker in the meta. Demonyms ("German",
  "francés") are not entities. Headlines made of the 5,000 most common
  English words, leading question words ("How", "Why") and trailing
  function words ("Challenge In") are no longer names. A dateline's AP
  state abbreviation ("Ga.") names the state. More Italian and Portuguese
  titles.

- Entities: country names in 27 languages (CLDR) name one place in
  English ("Alemania", "Allemagne" are Germany), with ISO 3166 codes in
  the entity's meta. The US Census first names (5,000+, with sex: the
  entity's meta gets "sex" when four in five with that name are one sex)
  and 15,000 most common surnames cue people; first names that are
  everyday words ("Will", "Hope") do not. "Jane Smith of Acme Widgets" is
  Jane Smith; a dateline ("MACON, Ga. —") is a place; generic bodies
  ("City Council") are not entities; guillemets and brackets end names.
  A name stored under two types joins the one its articles mostly gave
  it, on the learn tick.

- Entities: two or three capitalized words are taken for a person only
  when the first is a given name. The names come from a starter list,
  plus the first words of authors seen on two or more sites with two or
  more surnames, learned while the server runs. A name with no cue takes
  the type that names ending in the same word have mostly had (never
  "person"); that type is learned from the stored entities. More titles
  (sergeant, attorney, councilmember, sheriff; Spanish, French and German
  titles) and leading words (months, "Hey"). Surnames are counted in
  memory instead of with a `LIKE` scan of every entity.

- Entity metrics on `/metrics`, named as the Go port names them:
  `newspaper_entities_found_total{type}`,
  `newspaper_entity_articles_total{has}` (entities, none, authors,
  publisher), `newspaper_entity_merges_total`, and once a minute the
  gauges `newspaper_entities{type}`, `newspaper_entities_linked`,
  `newspaper_entities_cross_type`, `newspaper_entities_split_names` and
  `newspaper_entity_mentions`.
- Texts of a database other than the usual one are kept beside it
  (`news.db` keeps `news-articles`), so two databases never delete each
  other's texts. Search also matches summaries and keywords; the quality
  report counts words from the stored count and reads texts for its
  duplicate, boilerplate and grounding checks.

### Fixed

- A feed could be read by two workers at once (it was listed due again
  while queued); a crawl or probe that panicked left its site never
  crawled again; queued crawls and feeds ran on after the server stopped.
- Entities created in a batch that rolled back stayed in the link cache.
- Saving an article dropped its stored page; a re-saved reviewed article
  counted 0 words.
- An edge could fuse into the store node and run it outside its single
  replica; a worker thread that failed to start was still counted; every
  replica drew the same random numbers; two threads saving one text
  shared a temp file; an article's text was removed before its row.

- Network workers (crawls, feeds, probes) are sized by the load
  governor's share, not by their service time; a site is probed once,
  not once per idle fetcher.

- Articles' texts are kept in the cache, not the database: one gzipped
  JSON file per article (`articles/<2 hex>/<62 hex>.json.gz` under the
  cache directory, named by the SHA-256 of its URL, with its URL, title,
  text, authors, date, description, language, image and keywords), the
  layout the Go port uses too. Rows keep the metadata and the text's
  word count; the page's HTML is no longer stored (the download cache
  has it). Search matches titles, descriptions and keywords.
- More of each node on `/metrics`: its replica cap, queue capacity and
  fill, smoothed arrival rate, recent and mean service time, mean wait,
  utilization, batch size and items passed on per item; for each edge,
  its mean weight, the outcomes of what it carried and the cost of where
  it leads.

- The server's loops and thread pools are nodes of a second graph on the
  same kernel, in groups: `discover/schedule`, `discover/probe` and
  `discover/feeds` are sources on timers; `collect/crawl`,
  `collect/probe` and `collect/feed` are their workers, their replicas
  capped by the load governor and scaled by the supervisor;
  `learn/tick` → `learn/rules` (which saves the edges);
  `enrich/due` → `enrich/profile`; `maintain/tick` → `maintain/expire`,
  and `maintain/stories`. The kernel gained sources (`Graph::source`,
  `Graph::wake`), caps on replicas (`Graph::limit`) and a supervisor
  any graph can start (`Graph::supervisor`).

- The crawl graph is groups of small nodes, one function each:
  `collect/parse`; `extract/…`, one node per pipeline step with
  `extract/listing` before the body and `extract/finish`;
  `keep/validate`; `understand/enrich`; `keep/store`. Metrics are per
  node and per group (`flow_group_replicas`, `flow_group_queued`,
  `flow_group_service_ms`, `flow_group_compressed`).
- The graph compresses as it learns, and expands for what it has not
  seen. An edge that lets on nearly every item into a quick node fed by
  it alone, with low loss after its warm-up, is fused: confident items
  run that node inline, with no queue between them, and a group whose
  edges are all fused runs as one node. Unfamiliar items still take the
  queues, edges marked `novel` carry only them (a branch to learn from),
  and an edge whose outcomes surprise it comes apart.
- The graph grows by trial: edges from one node with the same `alt`
  group are alternatives, and each item takes one, picked by Thompson
  sampling on its outcomes per unit of the work it leads to.

- Every edge between the server's crawl nodes has a weight and a bias.
  An item's weight on an edge is `sigmoid(w·x + b)` over a few of its
  features (the page address's depth, date, slug and id; then its title,
  writers, date and length as nodes find them) and its weight on the edge
  before. It orders the next node's queue, heaviest first, and once an
  edge has learned from 500 outcomes it may hold back items below its
  threshold (none by default; a share are explored anyway). When an item
  leaves the graph its outcome (stored with entities 1, stored 0.7, a
  duplicate 0.2, rejected 0) is sent back along the edges it crossed:
  backpropagation through the chain, each edge's learning rate settable
  and 0 to freeze it. Weights are kept in `edges.json` beside the
  profiles and shown as `flow_edge_bias`, `flow_edge_loss`,
  `flow_edge_learned` and `flow_edge_weight_norm`.

- The server writes articles' topics, publisher and entities in batches
  of up to 64, one transaction each (`daemon_enrich_batch`), where it
  wrote one article at a time in three transactions, each queued behind
  the crawl's own writes: 21 s an article on a busy server, against
  0.16 s alone, so the queue filled and in one run 99% of articles were
  left without entities. An article queued twice keeps its last
  enrichment; articles of one batch naming one new entity share it.
- Rules are learned and promoted only for elements a selector names (a
  class, an id or an attribute): a bare `div` held the text of a quarter
  of the sites' articles in one run.

- Entity linking keeps a cache of the names it resolved
  (`linkcache`): an author's byline per site, other names per top-level
  IPTC subject of the article, and a name one entity holds nearly all
  uses of in any scope. A name seen before is linked with no database
  reads, and with no write to the entity when nothing about it is new.
  Only decisions that do not depend on the article are cached (the same
  name and type, the same Wikidata id, a first sighting), and one hit in
  100 is resolved again and compared (`linkcache_recheck_agree`,
  `linkcache_recheck_disagree`), so the cache measures its own errors.

- A crawl's pages go through more graph nodes: `dom` (the page parsed
  once), `meta` (the pipeline's steps before `body`), `gate` (section and
  listing pages are dropped before the body work: `gate_rejected`,
  `gate_passed`), `body` (the rest of the pipeline; the parsed tree is let
  go after it, which held most of the memory of waiting articles) and
  `check` (validation, duplicates), each with its own queue, replicas,
  metrics and spans. `Article::begin_parse`, `run_steps` and
  `finish_parse` run `parse` in parts; `Pipeline::split_at` names them.
- The supervisor counts time a node spends handing items on to a full
  queue as blocked (`flow_blocked`), not as work: a node held up by a
  full `store` looked slow and took replicas from the real bottleneck.

- The server runs 128 fetchers and 64 crawl workers by default (was 16
  and 8). With 8 crawls at two requests per site, at most 16 pages were
  downloading for 14,344 sites, and each crawl held its worker while its
  site's politeness delays passed. The load governor still runs fewer
  while memory is short.
- A site that answers 401, 403 or 429 is up but refusing: kept as
  `blocked`, apart from `last_error`, which now means it is down.

- A crawl's graph is parse → enrich → store. Enriching (entities, topics,
  watch rules) is CPU work with its own replicas; one store node writes
  what is waiting in batches of up to 32 rows, one transaction each
  (`Store::save_rows`), instead of one connection hold and commit per
  article. In iteration 16 a lone row took 190 ms at the median, nearly
  all of it waiting for the connection. `flow` gained batch nodes for
  this (`Graph::batch_node`, `Batched`).

- A crawl's articles stream through a graph of nodes ([`flow`]): each
  page is parsed (extract, validate, drop duplicates) and stored as soon
  as it arrives, not after the whole crawl has downloaded, and each node's
  replicas follow what it measures. Feed reads take the same path. A
  crawl no longer builds a thread pool of its own, and a node that panics
  loses its item, not its worker.
- The load governor keeps two shares: downloads, probes, crawls in flight and per-host limits follow memory headroom only (another program's CPU load does not slow a download), and parsing threads follow the CPU share.
- One resolver for every fetch (`dns` module): answers and missing names are kept five minutes, lookups in flight follow the resolver's health like a TCP window (halved on a timeout, grown by 1/limit per answer, 4 to 256), and a failing resolver is asked again after two seconds. The private-host guard and reqwest share it, so a host is looked up once instead of twice, and a name that does not resolve is reported as a DNS error instead of a non-public host. Probes try plain http when the https handshake fails. Metrics `dns.*` and the gauge `dns.window`.
- The body model retrains when its labelled set has grown by a quarter (at least 12 pages), not every 12 pages, and trains on one thread: on 14k sites it retrained every minute or two, re-reading every page, and its CPU shrank the crawl.
- The load governor leaves itself half a core on a busy machine (was a quarter), as gnews does.
- `rnews tui` is rebuilt on ctm: tabs of NEWS, ENTITIES, TOPICS, KEYWORDS, SOURCES and STATS, each a ctm table with row actions (read, archive, delete; edit and delete watches; pause, resume, crawl now, reject and approve sites) and a menu to hide, move and sort columns. NEWS loads more as it is scrolled, and Enter slides in a pane from the right with an article's text, topics and entities, or an entity's or topic's articles. Read and archived marks are kept on the reader's machine. Reviews are no longer sent from the TUI: use `rnews review` and `rnews feedback`.
- Relicensed under the GNU GPL, version 3 or later (was MIT), to build the terminal interface on ctm (GPL-3.0-or-later). The code from newspaper4k keeps its MIT notice in NOTICE.
- Minimum Rust is 1.95 (ctm's).
- The load governor no longer halves or pauses under load: each reading moves the share part of the way to what the free memory and load allow, so work shrinks with a busy machine and grows into a quiet one, never below one of each. Inside a memory-limited cgroup (systemd MemoryMax), the cgroup's limit is the memory it counts. New gauge `load.average`.
- The governor reads the run queue now (smoothed over about 10 s) instead of the one-minute load, and moves a fifth of the way each reading, so it follows pressure without overshooting and recovers as soon as it ends (as the Go port does). `load.average` reports that smoothed run queue.
- The governor sizes the share by this process's own CPU and memory against what the others leave, instead of scaling it by the machine's total: load from other programs no longer drives it to its floor (it kept 0.01 for most of an hour in the live run); a busy machine leaves at least a quarter of a core. Default crawl workers: 8 (was 2).
- Fixed a leak: a download client (with its own thread and sockets) was kept for every distinct per-site timeout; there is now one client per proxy and TLS setting, and the timeout is set per request. In the live run the service had 563 such threads and 2,100 open descriptors after 17 minutes.
- HTTP errors carry their causes ("error sending request: …: dns error: …").
- `load.max_scale` defaults to 16 (was 4): on a quiet machine the share, not a fixed cap, decides how far work grows. In a memory-limited cgroup the default memory floor is a tenth of the limit.
- Requests per site follow the site and the machine: `max_per_site` times the site's health (halved on a refusal, server error or timeout, back by a tenth a clean answer, down to a quarter) and the load share, never more than `max_per_site`, at least one. Gauge `newspaper_concurrency_limit{kind="requests|sites|feeds|per_host"}`, the same as the Go port's; gauges take Prometheus labels.
- With thousands of sites, memory stays bounded: a site's follow-up pass keeps its 60 best links, expired ones are dropped, and the sources file is written compactly.
- Help and error messages of `rnews` and `newspaperd` fit 80 columns.
- Notifications are off unless `[notifications] enabled = true`, as the configuration template already said.
- The repository is now github.com/rangertaha/rnews, and the named user agent and robots.txt name are `rnews`.
- The database schema is shared with the Go port: one-word table and column names (`crawls`, `watches`, `members`, `snapshots`, `mentions`; `published`, `canonical`, `image`...), article, story and entity topics in one `topics` table, and all vectors in one `vectors` table. Older databases are upgraded in place when opened (`PRAGMA user_version` 2).

### Removed
- Search providers: `rnews discover`, `rnews providers`, the MCP `discover` tool, `Client::add_leads` and `[[providers]]` (still read in older files, and ignored). Servers still take articles a client sends (`AddArticles`) and crawl their sites.

### Added

- MCP tools under the Go port's names, on a local database or a server's
  (through a new `CallTool` RPC, so results are the same either way):
  `find_entities` (with `review: true` for those worth checking),
  `get_entity`, `update_entity`, `delete_entity`, `merge_entities`,
  `search_stories`, `update_story`, `delete_story`, `delete_article`,
  `list_sites`, `list_runs`, `list_feeds`, `add_feed`, `remove_feed`; and
  `search_saved_articles`, `get_saved_article`, `list_watches`,
  `get_config`, `update_config`, `collect_articles` for tools named
  otherwise here. Each entity carries `review`: why it is worth a look
  (`two_types`, `misc`, `short_person`, `one_article`).
- Connected agents are invited to help, never required: the server's
  instructions ask them to fix entities and stories they notice are wrong,
  prompts `review_entities` and `review_stories` walk them through a
  batch, and `next_steps` in results says when something is worth a look.
  Corrections are labels: `meta.checked`, `checked_by` and `type_was`.

- Rules shared by scope (`rules` table, the Go port's schema): an
  extraction or URL rule (CSS, XPath, regex, URL pattern) is stored once
  for `global`, a publishing platform (`cms:wordpress`, `cms:blox`,
  `cms:arc`, ...) or one site (`site:<domain>`). A page uses its site's
  rule, else its platform's, else the global one. The same rule winning on
  three sites of a platform becomes the platform's, and on three
  platforms global, and the copies go. Platforms are told from the
  generator tag and asset paths.
- Rules are learned as the server runs (`rules` thread, every 10
  minutes): a site whose valid articles' text was in one element at least
  80% of the time after 10 of them gets that element as its body rule;
  rules shared by a platform's sites are promoted, and extraction uses
  them. A rule scoring 0.9 or more over 10 pages or more goes straight to
  its element, skipping the general extractor, so a new site of a known
  platform is read that way from its first page (`rules_used`,
  `rules_stored`, `rules_promoted`).
- Related entities: the entities named with one more often than chance
  in its latest 500 articles, scored by articles together times their
  pointwise mutual information (a publisher every article names is not
  related to everything), or with a role the writers covering it. MCP
  `related_entities`, `rnews db related <id> [--role author]`.
- Entity profiles from Wikidata (`profiles` thread): entities named by 3
  articles or more are looked up, the most named first, and get their
  Wikidata item (`meta.wikidata`, which linking trusts), description,
  aliases and an image URL (a photo, or an organization's logo; never
  downloaded) in `meta.profile = {source, asof, image}`. Only an
  unambiguous match is kept: the name is the item's label or an alias,
  its kind agrees (a human for a person, coordinates for a place, neither
  for an organization) and exactly one result passes; an item another
  entity has is not given twice. `daemon.profile_lookups_per_hour`
  (default 120, live; 0: none). Requests name a generic client.
- Site rosters (`rosters` table): each author saved with an article is
  added to its site's roster, with their article count and first and
  last seen.

- `flow`: a small streaming engine for the pipeline. Nodes are joined by
  bounded queues into chains or graphs (fan-out to branches, fan-in to one
  node, `Join` by key). A supervisor sets each node's worker replicas from
  its arrival rate and service time, drains backlogs within 2 s and stays
  inside a replica budget. Every node reports replicas, target, queue,
  arrived, done, emitted and service and wait times (Prometheus, labelled
  `node`), and items with a URL get a span per node in `spans.jsonl`.
- `make promote LEARNED=dir` folds a running service's learning into the models compiled into the binary: the learned body model replaces `resources/model/blocks.json` when its mean F1 on the ScrapingHub and NAEB sets is no worse than the shipped one's (within 0.005), and the article classifier goes into `resources/model/profiles.json.gz`, which a first run starts from. Per-site profiles are merged only with `--with-sites`, for builds never scored on those sites.
- Probes: before its first crawl, every site gets one homepage fetch that decides whether it is up (a failed probe counts as a failed crawl and is tried again in six hours) and scores what it promises (the link model's value of its best twenty links, plus two for each anchor naming a watched term); first crawls go to the highest. `probed`, `probe_error` and `probe_score` are kept in the source state; counters `daemon.probes_up` / `daemon.probes_down`.
- New RPCs for clients: ListEntities, ListTopics, ArticleInsight (an article's publisher, topics and entities), DeleteArticle and Stats (the store's counts and quality report); ListArticles takes a `topic`; a source's status has its failures, stored articles and score.
- EVENT is an entity type of its own (summits, games, cups, elections, holidays), as in the Go port.
- `rnews sources` (list, add, import, reject, approve, remove, pause, resume, crawl), as in the Go port. `sources import FILE|-` adds thousands of sites in a few calls, from a CSV (`domain`/`url`, `title`, `country`, `enabled`) or a plain list, paused unless `--approve`. `sources reject URL --reason TEXT [--purge]` marks a site invalid: never crawled, and never added again by imports or articles sent, until `sources approve`. New RPCs: ImportSources, RejectSource, ApproveSource.
- A per-site yield budget: each crawl fetches 0.25x to 3x the usual number of links, by the site's score against the mean, so productive sites get more and quiet ones fewer.
- Each newspaperd serves Prometheus metrics: `[metrics] listen` puts `/metrics`, `/healthz` and `/readyz` on a port of their own; empty (the default) serves them on the HTTP API when it is on, else on 127.0.0.1:7393; `off` turns them off. `/readyz` is on the HTTP API too.
- `interests` is also `watches`, as in the Go port.
- Entity resolution, shared with the Go port: names of an article are grouped (a surname or acronym joins its one full name), matched against every form an entity is known by (the new `names` table: written forms and derived surnames, initials and acronyms), and linked when the fit, the article's other entities and topics, and the entity's prominence clearly favour one; a different Wikidata ID never links. Accents and titles ("President", "Dr") are ignored when matching.
- Every stored article gets its named entities and IPTC topics as it is saved: authors (bylines naming an agency or desk become organizations) and the publisher (JSON-LD, then `og:site_name`, then the domain) are entities with a role; names in the text are typed as people, organizations, places or events offline.
- `rnews topics -u TARGET` and `rnews entities|entity|e -u TARGET`: the topics or entities of an article, a site or an address (IP, URL or domain), with crawl options for sites, `--type`, `--llm` and `--of json`.
- `rnews db enrich` gives articles stored before this their entities and topics.
- `quality` reports the share of articles with a publisher and with an author entity.
- `rnews server` runs the news server (the same as `newspaperd`), with `--grpc ADDR` and `--http ADDR` for its APIs (`--listen` and `--public` still work).
- The server takes on more or less work from the machine's free memory and load (`[load]`: `min_free_memory_mb`, `max_load_per_core`, `max_scale`, also live settings): under pressure its crawl workers, fetchers and feed readers halve at each reading, down to one each; under half the memory floor new work pauses; with room to spare and work waiting they grow up to `max_scale` times. Metrics `load.share`, `load.pauses`, `memory.available_bytes`.
- docs/commands.md: the command line shared with the Go port.
- Per-article traces (`[tracing]` in newspaperd.toml: `sample`, default 0.01; `file`, default `spans.jsonl` next to the state file; `endpoint` for an OpenTelemetry collector over OTLP/HTTP): each article's discover, queue wait, throttle wait, fetch, extract, enrich, match and save stages as JSON lines, errors always kept.
- Download metrics by page kind (robots, sitemap, feed, homepage, section, article, other): `fetch.pages.<kind>`, `fetch.bytes.<kind>`, and `fetch.head_bytes.<kind>` (bytes up to `</head>`) for HTML pages, to measure what stopping after the meta tags would save.
- Smaller API payloads: the client and server now exchange protobuf over HTTP (`application/x-protobuf`, a few times smaller than JSON), replies over 1 KiB are gzipped when the client accepts it, and JSON replies leave out empty fields. Metrics `api.requests`, `api.bytes_in`, `api.bytes_out`, `api.bytes_saved` and `api.protobuf_replies` track this.
- Settings that can change while newspaperd runs, from a client: `rnews settings [set KEY VALUE | reset KEY]`, the ListSettings/SetSetting API and the MCP tools `list_settings`/`set_setting`. The configuration file gives the defaults; changes are kept in the database until reset.
- One URL frontier for the whole service (`[daemon] fetchers`, default 16): each fetcher downloads the best link of any site with a free slot. Links whose titles name a watched term go first, then the pages that find links, then newer links (by feed, news sitemap or URL date), then the links of better-ranked sites.
- A `sites` table ranks the crawled sites by new articles, watched matches and uptime; crawls of better sites come first.
- Interests sent from clients and kept by the server: keywords, regexes, IPTC Media Topics (with narrower topics) and named entities (with aliases): `rnews interests`, the gRPC and HTTP API, and the MCP tools `list_interests`, `add_interest`, `remove_interest`.
- `rnews quality` and the MCP tool `quality_report`: how well stored data is extracted (fields filled and sane, link precision, entity grounding, topic agreement with the URL section).
- `[daemon] article_ttl_days` (default 90): older articles are deleted, except reviewed ones.
- `[http] host_delay_jitter` (default 0.5): waits between requests to one site vary at random.
- Sites and feeds that are down (no answer, timeouts, 5xx) are paused and retried less and less often, up to `[daemon] down_retry_max_hours` (default 24), for as long as an outage lasts; feeds are no longer dropped during one.
- `[http] max_per_site` (default 2): most requests open at once to one site, `www.`, `feeds.` and its other subdomains together, however many sites are crawled at once. The daemon reads feeds of different sites in parallel (as many as `[daemon] workers`), and crawls sites whose last crawl found watched articles first.

- A catalogue of 14,000+ known news sites (domain, country, home page)
  from the GNS spider catalogue: `newspaper::sites`, `rnews sites`
  (`--country`, a name or a URL to look up, `--add` to crawl them on a
  server) and the MCP tool `news_sites`.

- Stories: articles about the same thing, from at least two sites, are
  grouped by their vectors (a local Ollama's `nomic-embed-text`) and
  written up by a local chat model (`qwen3:4b`) as one cited, AI-marked
  story. Stories, their sources, IPTC topics and metrics (articles, sites,
  velocity, cohesion) have their own tables (`stories`, `story_articles`,
  `story_topics`, `story_metrics`, `article_vectors`); metrics follow the
  group as articles join, with their history. `newspaper db make-stories`,
  `stories` and `story`; newspaperd writes them when `[stories] enabled`
  (off by default). Watch rules match stories, and users are notified of
  matching stories rather than articles.
- IPTC Media Topics (CC BY 4.0, (c) IPTC): articles and stories are tagged
  with topics of the vocabulary (`topics`, `article_topics`);
  `newspaper db topics`.
- Named entities: `entities` and `article_entities` tables, the schema
  shared with the Go port (type PERSON, ORG, LOCATION or MISC; name, title,
  description, aliases, meta; counts and first and last seen). Articles can
  be searched by the entities they name (`db list --entity`, the API's
  `entity`, MCP `search_articles`); `newspaper db entities`.
- Backfill: `newspaper db backfill SITE --from DAY` downloads and stores a
  site's articles of past dates, found in its archive sitemaps (and the
  Wayback Machine's index with `[backfill] wayback`); jobs resume.
- An HTTP cache (`[http] cache`, `cache_ttl`, `cache_max_mb`): pages are
  kept in the cache directory and asked for again with conditional
  requests, so unchanged pages are not downloaded twice.
- MCP: every tool has an output schema and returns structured content;
  resources (a guide, the topic vocabulary, stats, stories, articles,
  stories and site profiles by URI) and prompts (review an article, work
  the review queue, news briefing, research a topic, add a news site, fix
  a site's extraction).

- Feeds: newspaperd keeps every feed it finds while crawling (RSS, Atom,
  JSON Feed and news sitemaps, linked from the home, section and article
  pages or listed by robots.txt) in a `feeds` table, and reads each on its
  own adaptive schedule with conditional requests. `newspaper daemon
  feeds`, `add-feed` and `remove-feed`; `ListFeeds`, `AddFeed` and
  `RemoveFeed` in the API; `[daemon] feed_interval`, `feed_min_interval`
  and `feed_max_interval`.
- The feed parser (`newspaper::feeds`) reads RSS, Atom, JSON Feed and
  sitemaps into items with their titles and dates; feeds found by a crawl
  give their articles' titles too.

- `[http] ca_certificate` (or `SSL_CERT_FILE`): certificate authorities to
  trust besides the usual ones, such as a recording or replaying proxy's.

- newspaperd learns the body model from the pages it crawls: pages whose
  structured data carries the article text, and reviews that correct it,
  are kept as labels; the model is fine-tuned on them in the background and
  used only if it extracts better on sites it was not trained on
  (`learn` module, `newspaper model status|train|reset`).

- Configuration files, created from a commented template on first run. The
  client reads `/etc/newspaper/config.toml` and
  `~/.config/newspaper/config.toml` (`[[servers]]`, `[[providers]]`,
  `[http]`, `[extract]`, `[learning]`, `[storage]`); newspaperd has its own
  `newspaperd.toml` (`[daemon]`, `[notifications]`, `[watch]` and the
  rest), in `/etc/newspaper` under systemd or `~/.config/newspaper` for a
  user. `--config FILE` reads one file instead; flags and environment
  variables override them; unknown keys, and sections of the other
  program, are errors.
- `newspaper config path|show|init`.
- `newspaper::paths` and `newspaper::config_file`.
- `newspaper tui`: newspaperd's articles in a table that loads more as it
  scrolls, a reading pane that slides in from the right, search, the review
  queue, and reviews and corrections (feature `tui`, on by default), with
  Neovim-style keys: `hjkl`, counts, `gg`/`G`, `^d`/`^u`, `gt`, `]s`, `m`
  and `c` prefixes, `:` commands. With several servers it lists them all
  as one, each article once; reviews go to every server that has it.
- `newspaper add SITE [--every 2h] [--fixed]` (also `daemon add`, the
  `add_source` MCP tool and `:add SITE 2h` in the TUI): sites by domain
  (`example.com`; https is assumed), each with its own crawl interval,
  which adapts to the site unless `--fixed`, and is never below
  `min_interval`. Shown by `daemon status`, kept across restarts.
- Several servers: `[[servers]]` in the client's configuration,
  `--server NAME|URL`, `newspaper servers`.
- newspaperd serves gRPC on a loopback address for clients on the same
  machine, and HTTP/JSON (`POST /v1/<Method>`, `GET /metrics`,
  `GET /healthz`) on a public address if given (`public`, `--public`).
- Calls for stored articles: `ListArticles`, `ReviewQueue`, `GetArticle`,
  `SubmitReview`, and `AddArticles`: the server downloads and stores
  articles a client sends and crawls their sites from then on.
- `newspaper::client`: a blocking client of newspaperd over either
  transport, a `Pool` of servers with articles merged and deduplicated
  (`dedupe_keys`), and `daemon::serve_background` to embed a daemon.
- Search providers on the client (`newspaper::providers`): Google News
  (`gnews`) built in, with its links resolved to the articles', and plugins
  that are commands printing JSON. `newspaper discover QUERY [--sites]
  [--add]`, `newspaper providers`, and a `discover` MCP tool.
- `newspaper mcp` works through the servers: `list_servers`,
  `search_articles`, `get_article`, `review_queue`, `submit_review` (to
  every server that has the article), `add_source`, `crawl_now`.
- Watch rules (`[watch]`: keywords and regular expressions). Matching
  articles are notified, and each article checked trains a per-site model of
  which links lead to matches: likely matches are downloaded first within a
  crawl's limit, sections that gave matches are visited first and a level
  deeper, and sites with recent matches are crawled twice as often.
- Desktop notifications from newspaperd (`[notifications]`), only for new
  articles matching the watch rules, through `notify-send` or a command.
- A systemd user unit, for a newspaperd that can send desktop
  notifications.
- A documentation site (Sphinx), published to GitHub Pages with each
  release: installation, command line, configuration, the service, MCP,
  how it learns, the library and the benchmark.

### Changed

- The command-line tool is now `rnews` (it was `newspaper`). The crate,
  the `newspaperd` service, and the configuration and data directories
  keep their names.

- The body extractor considers divs of text written as lines between `<br>`s
  (Blogger posts, older sites), never takes the body from reader comments
  unless nothing else is left, and the text formatter no longer deletes the
  node that holds most of the text.
- The daemon's crawls download at most 10 section pages, the most productive
  first, and check at most 6 feeds; the other feeds found are kept and
  checked by the feed reader on its own schedule. `Config::max_categories`
  and `Config::max_feeds` set these for a `Source`.

- Sections of a site are taken only from its own registrable domain
  (`bbc.co.uk` is not `bbc.com`), and not from service subdomains (shops,
  subscriptions, accounts, lotteries, jobs, help...) or other languages'
  editions (`fr.`, `arabic.`...).

- Images are no longer downloaded by default, only kept as URLs; the top
  image comes from the page's metadata (`og:image` and similar).
  `fetch_images = true` or `--fetch-images` downloads them to choose the
  top image by size, as newspaper4k does.
- Feeds are guessed (`/feed`, `/feeds`, `/rss`) only at the site's root,
  not under every category; feeds that pages link to are still used.

- newspaperd tries a crawl that failed or found nothing again after a
  minute, then 2, 4, 8... up to the source's usual interval, instead of
  waiting the whole interval.

- Downloads are paced per site (`[http] host_delay_ms`, 500 by default,
  raised by robots.txt's Crawl-delay up to 10 s). A site that answers 429
  or 503 is left alone for its Retry-After (up to 2 minutes), one that
  shows a bot check for 10 minutes, and one that refuses 4 times in a row
  for 30 minutes. With a browser User-Agent, the browser's Accept and
  Accept-Language headers are sent too.

- Files follow the XDG Base Directory layout: caches (seen URLs, category
  lists) moved from `/tmp/.newspaper_scraper` to `~/.cache/newspaper`, data
  stays in `~/.local/share/newspaper`. Under systemd the service uses its
  state, cache and configuration directories.
- newspaperd reads `/etc/newspaper/newspaperd.toml`, which replaces
  `/etc/default/newspaperd`. Its flags only override the file.
- Sources listed in the configuration are added on start without resetting
  the settings of those already there.
- `source::data_dir` is deprecated in favour of `source::cache_dir`.
- The default User-Agent is a browser's from the 9,371 of uagent's BROWSERS
  list (github.com/rangertaha/uagent), picked once per site per process
  (`user_agent = "random"`). `user_agent = "named"` sends
  `newspaper-rs/VERSION (+https://github.com/rangertaha/newspaper-rs)`.
  robots.txt rules are looked up under `newspaper-rs` either way. A 403 to
  the browser is asked once more per site under that name, and the site
  keeps the name if it lets it in; nothing else is retried under another
  User-Agent, and a 429 is waited out.
- Links of a site are downloaded best first within a crawl's limit: likely
  articles (from the URL shapes learned per site), likely matches of the
  watch rules, and fresh ones (a date in the URL); video, live, gallery
  and puzzle pages last.
- At most 4 requests at a time to one site; those refused as too many
  (429) are tried once more, slowly.
- Notifications are sent only for articles matching the watch rules;
  errors go to the log and the metrics.

### Fixed
- Links into another language's edition of a site (a French site's `/en/` pages) go after the site's own language.
- When watching, a site whose leftover links have titles naming a watched term is crawled again soon, even when its last pass found no match.
- One bot check on one URL (a guarded sitemap, say) no longer stops a whole site for ten minutes; a second one does.
- Links of section pages to other hosts (app stores, other companies, sister subdomains) are no longer downloaded as articles.
- Elements a page hides (`display: none`, `visibility: hidden`, `hidden`) are left out of the article text.
- A follow-up crawl takes the ranked links the last pass left (kept 10 minutes) instead of reading the home page and sections again, and sections named for a past year (`/paris-olympics-2024/`) are skipped.
- The daemon no longer looks for a site's feeds and sitemaps again on every crawl once it has them (they are read on their own schedule), and sitemap index children named for an old month or listing pages that are not articles are skipped.
- `/feed`, `/feeds` and `/rss` are guessed only when the home page links no feed, and sections on service subdomains (help., licensing., manage.) are no longer crawled.
- When a page marks exactly one element as its article text (`itemprop="articleBody"`, a `post-body`, `entry-content`, `article-body` or `article-text` class) with 15 words or more, a longer block outside it (a sidebar, say) no longer wins.
- A site that sent 60 requests in the last 5 minutes is not followed up soon, so one busy site no longer takes the others' turn; each site's first pass takes at least 15 links; feeds linked from articles are checked after the first wait.
- A page whose text is written directly in a div, outside paragraphs (40 words of prose or more, not counting links), is no longer extracted as empty.
- Tables of figures (at least 3 rows of short cells) in their own block are kept in the article text.
- A crawl or feed read that stored new articles (when watching, articles matching the watch rules) and left more new links than its share is followed by another pass after 15 seconds, not after the whole interval, so short runs no longer stop with links unread.
- Video, image, podcast, tag and author sitemaps, and index children unchanged for 45 days, are no longer read; news sitemaps from robots.txt are read first.

- `--html-from-file` read only UTF-8 files; pages are now decoded by their
  charset as downloads are.
- A page whose meta refresh held non-ASCII text could crash extraction.

- A site given by a page other than its root (`https://www.dw.com/en`)
  lost that page when its root (`/`) was another one, such as a language
  picker.
- Tracking parameters (`utm_*`, `traffic_source`, ...) are dropped from
  article links before robots.txt is checked and they are downloaded.
- Bylines whose surname is a job title ("Jane Reporter"); the full-width
  `｜` as a title separator; paragraphs that are only a time ("02:40");
  headings and `<br>` lines of list items left out of the text.

- Category links written as relative paths without a leading slash
  (`features/`) were joined to the host without one
  (`https://example.comfeatures/`).
- Stopping newspaperd waits at most 3 seconds for idle connections.

### Security

- Neither interface of newspaperd has authentication. gRPC listens on
  loopback addresses only. The HTTP/JSON API warns when it listens on an
  address other machines can reach, takes only JSON bodies (no
  cross-site form posts), and on loopback answers only loopback host names
  (DNS rebinding). Articles sent with `AddArticles` are downloaded under
  the same rules as crawls: no private addresses unless allowed.

## [0.1.0] - 2026-12-15

### Added

- Article download and extraction ported from newspaper4k: title, authors,
  publish date, body text, top image, images, videos, meta data, tags,
  keywords and summary, in 40+ languages.
- News site crawling: home page, categories, RSS feeds and article links,
  with robots.txt and duplicate detection.
- A trained two-stage block model for the body text, used when it finds
  much more text than the heuristic.
- Per-site profiles learned from every run (fetching, site traversal, URL
  filtering, body location, images, crawl intervals) and an article
  classifier.
- Reviews from people and AI agents: article or not, field corrections,
  selectors and cleaning rules, which train the engine.
- SQLite storage of articles with search, a review queue and revisions.
- The `newspaper` command line tool, compatible with newspaper4k's, with
  `source`, `db`, `review`, `feedback`, `stats`, `mcp` and `daemon`.
- An MCP server for AI agents (`newspaper mcp`).
- `newspaperd`, a crawling service with a gRPC control interface and a
  systemd unit.
- Metrics of every stage, as a report or in the Prometheus format.
- .deb and .rpm packages and release tarballs for x86_64 and aarch64.
