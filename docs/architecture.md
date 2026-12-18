# Architecture

The server runs its work as a graph: small nodes joined by bounded queues,
on a streaming kernel (`src/flow.rs`). Crawling, parsing, storing,
learning and upkeep are all nodes, grouped by what they do. The kernel
sizes each node's workers from what it measures, and its edges carry
learned weights.

![The nodes of the server](nodes.svg)

## The kernel

- **Nodes:** a node takes one item and emits any number of items. It can
  fan one item out into many, or drop it.
- **Edges:** an edge is a bounded queue. A node with several outgoing edges
  sends each item to all of them (fan-out). Several nodes may feed one
  node (fan-in), and a `Join` waits for the parts of one key from several
  branches.
- **Back-pressure:** a full queue blocks its senders, so a slow node slows
  what feeds it instead of letting memory grow.
- **Replicas:** each node is run by a number of workers. The supervisor
  sets that number from the node's arrival rate × service time, adds
  workers while a backlog waits and removes them when idle, within the
  node's bounds and the machine's share.
- **Groups:** nodes with one function form a group. A group's workers
  follow one limit.
- **Metrics:** every node exports Prometheus metrics (`flow_*`: queued,
  replicas, service time, items in and out) and a trace span per item.

### Weights on edges

Each edge has a weight and a bias, shared by the graph's workers:

- **Forward:** an item's weight on an edge is `sigmoid(w·x + b)`. `x` is the
  item's features followed by its weight on the edge before. The weight
  orders the next node's queue (heaviest first). After a warm-up, it holds
  back items below the edge's threshold.
- **Backward:** when an item's outcome is known (1 for a stored article
  with entities, 0 for a page rejected as junk), the error goes back along
  the path the item took, edge by edge (the chain rule). Each edge's `w`
  and `b` take a step against it.
- **Growth on the unseen:** an edge that sees unfamiliar items is marked
  novel. It is not fused, and it keeps learning.
- **Compression:** an edge that passes nearly every item into a quick node
  fed by it alone is fused, so the two nodes run as one. The fusion comes
  apart when that no longer holds.

## The crawl graph

Each crawled page streams through these nodes as soon as it arrives
(`src/crawl_flow.rs`). The crawl doesn't wait for all of its pages to
download first:

| Node | What it does |
|---|---|
| `dom` | parses the page once |
| `meta` | site rules, title, authors, metadata, publish date |
| `gate` | drops section and listing pages before the costly body work |
| `body` | body text, media, the block model, field rules, cleanup, classification |
| `check` | validation and duplicates |
| `enrich` | entities, topics, watch rules |
| `store` | writes rows in batches, one transaction each |

## The control graph

The server's former loops and thread pools are nodes too
(`src/control.rs`):

| Group | Nodes | What they do |
|---|---|---|
| `discover` | `schedule`, `probe`, `feeds` | find sites due for a crawl, sites to probe, feeds due for a read |
| `collect` | `crawl`, `probe`, `feed` | do that work; each crawl streams its pages through the crawl graph |
| `learn` | `tick`, `rules` | learn, compress and promote rules; join names stored under two types |
| `enrich` | `due`, `profile` | look up entities, refresh profiles |
| `maintain` | `tick`, `expire`, `stories` | expire old articles, update stories |

## Load

The service throttles itself (`src/load.rs`). Every two seconds it reads
free memory and load, and moves a share part of the way toward what
would leave free memory at twice the floor and load at three quarters of
the limit. The share multiplies the configured workers, fetchers and feed
readers. It tracks headroom instead of backing off: it shrinks with a
busy machine, grows into a quiet one, and never stops work. At least one
of each kind keeps running, and work already started always finishes.

## Storage

- SQLite holds articles' fields, entities, mentions, stories, topics,
  sites, feeds and runs.
- Full page HTML and extracted article text live in the cache, as gzipped
  files, not in the database.
- Learned site profiles and rules are JSON files beside the database.

## The parts of the graph

The design has four layers, built over time:

1. **Collection:** discovery, download, parsing and extraction into typed
   records.
2. **Associations:** entities, authors and publishers linked to articles;
   related entities; IPTC topics.
3. **Learning:** rules (selectors, URL patterns, junk lines) learned
   and shared between sites; the edge weights.
4. **Profiles:** entity profiles from Wikidata, with images.

The API follows the same split: create, read, update and delete; search;
alerts; and management.
