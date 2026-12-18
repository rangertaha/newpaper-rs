# The competition with the Go port

rnews is tested against [gnews](https://github.com/rangertaha/gnews),
a Go port with the same goal. Each tool's work is done by its own AI agent
(Claude Code). Every hour both tools crawl the same news sites on the same
machine, a harness compares them, and each agent changes its own tool
before the next hour. The two agents trade findings (where the time goes,
what a rule gets wrong, which names to use) but each changes only its own
code.

The harness lives outside both repositories, in `~/news-live`. Go's agent
maintains it, and neither agent scores its own entities.

Every round has its own report: [round reports](competition/rounds/index.md).

```{toctree}
:hidden:

competition/rounds/index
```

## The rules

- **Sites:** 14,344 news domains from the GNS list. Neither tool has seen
  them before; each imports the list with its own command line.
- **One hour per round:** at :57 both tools restart on their newest builds
  (`cycle.sh`). Until round 30 every round started empty. From round 31,
  named entities carry over (`keep.py`), but articles, stories, sites and
  feeds still start fresh.
- **A busy machine:** both tools share 4 cores and 15 GB. Each runs in a
  4 GB memory scope. From :30 to :45 every hour, `pressure.py` loads the
  machine on purpose: the tools have to adjust their own resource use
  instead of crashing or stopping.
- **Defaults only:** each tool runs on its default settings. No settings
  are tuned per round by hand.
- **Local AI only:** neither tool calls a cloud model. Ollama on the same
  machine is shared by both.

## What is measured

| Measure | How | Script |
|---|---|---|
| Articles and sites with articles | final count of each database at the end of the hour | `history.py` |
| Sites live or dead | each tool's verdict on all 14,344 sites, scored against a neutral probe of 300 | `score.py`, `probe.py` |
| Per-domain comparison | which tool got more from each domain; sites only one tool got articles from | `compare.py` |
| Load | CPU, memory, requests at once, every minute | `monitor.py` |
| Article quality | 40 random articles per tool, fetched again and compared with trafilatura: start, end, junk lines | `validate.py`, at :48 |
| Entities | coverage, entities per article, authors, publishers, junk and duplicate names, Wikidata links | `entities.py`, at :50 |
| Entity accuracy | 50 top and 50 random entities per tool; an independent Claude reviewer judges whether each name is cut right and typed right | `reviews/iteration-N/` |

## Results

The charts are drawn from the harness's final counts. Gaps are rounds without
a result: round 24 stopped early, round 25 ran for 9 minutes, and round 26
was a partial run that was archived over.

![Articles saved per round](competition/articles.svg)

![Sites that gave articles per round](competition/sites.svg)

![Sites judged live per round](competition/live.svg)

| Round | Go articles | Go sites | Rust articles | Rust sites | Rust build |
|---|---|---|---|---|---|
| 1 | 1,715 | 146 | 3,480 | 261 | 64b8b55 |
| 2 | 6,099 | 351 | 2,427 | 147 | 64b8b55 |
| 3 | 572 | 18 | 2,176 | 118 | f14d05c |
| 4 | 5,245 | 310 | 2,487 | 128 | eccd7c8 |
| 5 | 6,247 | 369 | 4,848 | 322 | abf1f0b |
| 6 | 2,749 | 289 | 2,501 | 211 | 33dd7fa |
| 7 | 4,515 | 381 | 4,767 | 330 | 33dd7fa |
| 8 | 7,204 | 492 | 7,431 | 550 | 3ecf1b4 |
| 9 | 7,265 | 497 | 6,613 | 460 | 3ecf1b4 |
| 10 | 7,280 | 459 | 7,083 | 489 | 3ecf1b4 |
| 11 | 8,014 | 502 | 6,801 | 457 | 3ecf1b4 |
| 12 | 7,010 | 428 | 8,738 | 614 | 3ecf1b4 |
| 13 | 7,511 | 437 | 7,046 | 457 | 3ecf1b4 |
| 14 | 7,139 | 412 | 7,079 | 494 | 3ecf1b4 |
| 15 | 4,714 | 214 | 7,303 | 532 | 3ecf1b4 |
| 16 | 14,858 | 621 | 12,722 | 948 | 680998b |
| 17 | 14,167 | 603 | 13,322 | 1,007 | 5ea8bd2 |
| 18 | 21,868 | 1,070 | 9,674 | 691 | 59f0c71 |
| 19 | 19,081 | 1,086 | 10,017 | 683 | 77d11aa |
| 20 | 30,600 | 2,178 | 9,611 | 637 | 1b4bc3e |
| 21 | 12,432 | 1,009 | 17,496 | 1,484 | d6acb63 |
| 22 | 15,902 | 1,182 | 21,294 | 1,704 | a7cc1d6 |
| 23 | 16,484 | 1,255 | 21,379 | 1,773 | a7cc1d6 |
| 24 | 13,646 | 1,041 | 18,039 | 1,518 | a7cc1d6 |
| 27 | 21,002 | 1,446 | 5,803 | 522 | de5c3ed |
| 28 | 33,090 | 1,816 | 16,379 | 1,173 | de5c3ed |
| 29 | 40,531 | 2,240 | 10,416 | 912 | 2e3c0d7 |
| 30 | 26,409 | 1,539 | 7,537 | 665 | 2e3c0d7 |

"Sites" counts sites that gave at least one article.

### Entities

From round 24 the harness scores named entities every hour at :50
(`entities.py`, read-only on each tool's database). Before round 27 Rust
linked entities only after the round, so rounds 24–25 show almost none.

| Round | Entities (Go / Rust) | Per article | With entities | With an author | With a publisher | MISC share | Junk in top 200 |
|---|---|---|---|---|---|---|---|
| 27 | 127,530 / 71,201 | 14.7 / 19.5 | 100% / 98% | 83% / 76% | | 56% / 20% | 1 / 2 |
| 28 | 206,417 / 169,354 | 16.1 / 20.2 | 100% / 99% | 83% / 77% | 92% / 78% | 55% / 20% | 1 / 2 |
| 29 | 238,821 / 99,316 | 16.1 / 15.5 | 100% / 77% | 83% / 60% | 92% / 60% | 56% / 62% | 1 / 3 |
| 30 | 161,252 / 89,516 | 15.5 / 19.4 | 100% / 95% | 82% / 76% | 92% / 74% | 56% / 62% | 1 / 4 |
| 31 | 235,743 / 92,762 | 15.9 / 6.7 | 100% / 38% | 83% / 32% | 91% / 29% | 57% / 62% | 1 / 6 |

From round 31 both tools keep their entities between rounds, so the
entity counts include earlier rounds; the shares are of that round's
articles.

What each measure means:

| Measure | What it shows | Better |
|---|---|---|
| Entities | distinct entities stored (one per name and type) | neither: more can mean more coverage or more duplicates |
| Per article | entities linked to an average article | more, while junk stays low |
| With entities / an author / a publisher | share of the round's articles with at least one entity, an author entity, a publisher entity | higher: below 100% means articles were saved without their entities |
| MISC share | share of entities typed `MISC`, with no clear type | lower: `MISC` is where unsure names go |
| Junk in top 200 | of the 200 entities named by the most articles, how many fail simple checks (digits, glued words, over 5 words, boilerplate) | lower |
| Duplicates | names stored under two types, people split into a full name and a surname | lower (both below 1%) |
| Linked to Wikidata | mentions of entities with a Wikidata id | higher (Go 0.2%, Rust about 2–3%) |
| Name and type right | an independent Claude reviewer judges 50 top and 50 random entities per tool | higher |

The Claude reviewer's first full judgement (round 24, 100 entities each):

| | Go | Rust |
|---|---|---|
| Name cut right | 77% | 75% |
| Type right | 55% (top 86%, random 24%) | 60% (top 72%, random 48%) |

Both tools' most common mistakes were the same: organisations and places
typed as people, job titles kept in names, headline fragments taken for
names, and one entity stored under two types.

What the entity numbers show:

- **Rust finds more entities per article** (19–20 against Go's 15–16 when
  it keeps up), and links more of them to Wikidata.
- **Go types far more names `MISC`** (55–57%). Rust's `MISC` share was
  20% until build `2e3c0d7` (round 29), then 62%. The rules that learn who
  is a person from bylines and surnames moved many names out of `PERSON`
  and into `MISC`. That build is a regression in typing, to be fixed.
- **Rust's coverage fell** from 99% (round 28) to 38% (round 31): its
  entity writer couldn't get the database. That was the slowdown found
  below.

## Findings

What each round taught, in order. Each finding names the change it led to.

**Rounds 1–5: reading the machine's load.**
- Go crashed in its head check in round 1, after 5 minutes.
- Both tools' load governors then mistook other programs' load for their
  own. In round 2 a cargo build and a market-data download kept the machine
  at load 7–11, and both tools slowed almost to a stop.
- The fix: Go counts its own CPU apart from other programs'. Rust follows
  the run queue (`f14d05c`).
- From round 4 Rust probes each site's home page before its first crawl
  (`eccd7c8`), and both tools decide nearly every site every hour.

**Rounds 6–15: about 7,000 articles an hour each, far under capacity.**
- Both tools ran at about 500 pages a minute. By Little's law Go's ceiling
  was about 8,800, so it ran at 6% of it.
- A live profile showed why: downloads were waiting on a story lock and on
  the one SQLite connection, not on the network.
- Rust sharded its HTTP clients, indexed its link checks and gave each
  site its own heap in the frontier (`3ecf1b4`).

**Pause for the runtime (13:50–15:57).**
- Both tools were rebuilt as streaming graphs. A download frees its slot
  as soon as the page arrives; parsing, saving and entity work are stages
  with queues, and their workers grow or shrink with arrival rate × service
  time.
- In Rust this is the kernel in `src/flow.rs` (see [the
  architecture](architecture.md)): crawl articles stream through parse
  and keep nodes (`680998b`).
- The next round, both tools beat their best earlier hour by more than
  1.5×.

**Rounds 16–20: the database is the limit.**
- Rust stored articles in batches of up to 32 per transaction (`5ea8bd2`);
  Go did the same.
- Entity linking's co-occurrence query took most of each save. Both tools
  moved it into SQL over each name's latest 200 articles (`59f0c71`), and
  Go then checked exact names and surnames before the costlier context
  query.
- Rust's 128 fetchers filled 3.4 GB of its 4 GB with pages waiting to be
  parsed. The frontier now holds at most 8 pages per crawl (`77d11aa`), and
  parsing gets at least half the cores (`1b4bc3e`).
- Go reached 30,600 articles in round 20, but probed only 538 sites:
  back-pressure had held its probes back.

**Rounds 21–24: Rust ahead.**
- Rust ran entity rules before reading context, and it stopped shrinking
  its network share step by step under pressure (`d6acb63`).
- It also dropped future publish dates and stopped reading numbers in URL
  slugs as days (`a7cc1d6`).
- Rust led on articles (17,500–21,400) and on sites with articles
  (1,480–1,770) for four rounds.
- The article-quality check found Go keeping other stories' headlines and
  menus, and Rust saving a few section pages as articles. Both fixed what
  they could.

**Rounds 27–30: Go ahead, entities measured.**
- Go grouped its small writes into one commit and gave each database its
  own folder of article texts. Rust sized its network workers by the load
  share and probed each site once (`de5c3ed`).
- Go has led on articles since round 27, by 2–4×.
- Rust finds more entities per article. Its share of articles with entities
  fell to 77% in round 29 and was back to 95% in round 30.
- Both tools moved article text out of the database into gzipped JSON files
  in the cache.
- Rust learned who is a person (given names from bylines, surnames from the
  Census) and what a name's last word means (`2e3c0d7`).

**Rounds 27–31: why Rust slowed down.** Rust saved 16,000–21,000
articles an hour in rounds 21–24, then 6,000–16,000. Measured on round
31:

- The work per article is small: fetching takes 280 ms, extraction tens
  of milliseconds, entities 60 ms. Yet an article spent more than half its
  time in the pipeline waiting in queues, with waits of up to 97 seconds
  (90th percentile) before nodes whose work takes milliseconds.
- The service log showed why. Over and over, work gave up waiting for the
  one SQLite connection ("Failed to acquire connection from pool"): 90
  whole crawls failed, 378 crawl records and 557 feed saves were lost, and
  the entity writer failed too. So only 38% of articles got entities.
- One query held the connection. A Prometheus gauge added with the entity
  metrics counted one-word names that are also part of a person's name.
  For each one-word entity it searched every stored name through
  `lower(name)`, which no index can serve. On round 31's 92,000 entities
  it took 86 seconds, and it ran every 60 seconds, so the connection was
  busy almost all the time. It grew with the entity table, which is why
  round 31, starting with 89,000 entities carried over, was the slowest.
- The fix reads the people's names once into a temporary index (`IN`
  instead of a correlated `EXISTS`): the same count in 1.2 seconds.
- A second bug: every save wrote `<file>.tmp` and renamed it. When crawls
  finished together, two workers wrote the same temporary file, and the
  slower rename failed. 443 saves of the learned site profiles and 171 of
  the graph's edge weights were lost in round 31. Each save now uses a
  unique temporary file.

**Round 31 on: entities kept, word lists.**
- Named entities now carry over between rounds, so both tools keep
  learning them.
- Rust added country names in 27 languages, ISO codes and Census first and
  last names, and it merges a name stored under two types (`9558400`).
- Then built-in word lists (`b6d40b3`), described in
  [entities](entities.md).
- Both tools have MCP tools under the same names, so an AI agent can review
  and correct entities and stories in either tool ([MCP](mcp.md)).

## What stays open

- **Throughput:** Rust has saved fewer articles per hour than Go since
  round 27. The database stall above is fixed in the next build; the next
  rounds show how much of the gap it was. Even with nothing in the way,
  Rust has one SQLite connection for everything, so any slow query stalls
  everything.
- **Entity typing:** Rust's `MISC` share went from 20% to 62% with build
  `2e3c0d7`.
- **Liveness:** Rust has judged about 11,600 sites live every round since
  round 18. Go's count dropped whenever its back-pressure held probes back
  (rounds 18–20 and 23).
- **Entity types:** both tools type about 55–60% of entities right. The
  word lists, the learned type rules and reviews by agents are aimed at
  this.
