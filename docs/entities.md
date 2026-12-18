# Named entities

Every stored article is scanned for named entities: people, organisations,
places, events and other names (`MISC`). Each entity is stored once, as a
profile in the `entities` table, and linked to the articles that name it.
Its author and its publisher are linked too, as entities with the roles
`author` and `publisher`.

```console
$ rnews entities -u https://www.example.com/2026/12/17/story.html
$ rnews db search --entity "PERSON:Jane Doe"
```

## Tables

| Table | What it holds |
|---|---|
| `entities` | one row per entity: type, name, key, title, description, aliases, meta (JSON), article and mention counts. A name under one type is unique (`UNIQUE(type, key)`). |
| `names` | every written form of a name that resolved to an entity, for fast linking |
| `mentions` | article, entity, role (`mention`, `author`, `publisher`) and how often the article names it |
| `rosters` | the authors seen on each site, so a byline links to the site's known writer |
| `topics` | IPTC topics of articles, stories and entities |

The key is the name folded for comparison: lower case, accents and
punctuation removed. "Jane Doe", "JANE DOE" and "Jane Doé" share a key.

The meta holds what is known about an entity:

| Key | |
|---|---|
| `wikidata` | its Wikidata id, from the built-in lists or a lookup |
| `iso`, `iso3` | a country's ISO 3166 codes |
| `country`, `population`, `geonames` | a city's or region's country, population and GeoNames id |
| `ticker` | a listed company's ticker |
| `sex` | `M` or `F` for a person whose first name the Census shows mostly one way |
| `image` | an image URL (Wikidata P18) |
| `checked`, `checked_by`, `type_was` | when a person or agent last confirmed it, who did, and its type before a correction |

## Finding names

Extraction (`src/insight.rs`) works from evidence. Each clue is a vote for
a type, and the type with the most votes wins:

- **Spans:** runs of capitalised words. A span ends at quotes, brackets and
  sentence starts. Leading question words ("How", "Why") and trailing
  function words ("in", "of") are cut off.
- **Cue words:** titles before a name ("President", "Dr.", "ministro"),
  speech verbs after one ("said", "dijo"), and last words that name a kind
  ("University", "Ministry", "Street", "Inc", "GmbH").
- **Bylines and datelines:** the author's name, and the place at the start
  of a story ("MACON, Ga. —" names Macon and Georgia).
- **Learned rules:** which first names and last words mean which type,
  learned from what was stored before (see below).
- **Built-in word lists:** described in the next section.

Names that are only common English words ("Big Challenge Ahead"),
demonyms ("German") and generic bodies ("the government") are dropped.

## Built-in word lists

The binary carries gzipped word lists (`resources/lists/`, read by
`src/gazetteer.rs`), each loaded the first time it is needed:

| List | Size | Source and licence | Used for |
|---|---|---|---|
| Wikidata names | 18,212 people, 3,019 organisations, 5,205 recurring events and holidays | Wikidata, CC0 | type at once, with the Wikidata id |
| Places | 44,818 cities of 15,000+ people, first-level regions, US counties | GeoNames (CC BY 4.0), US Census (public domain) | places, with country, population and GeoNames id |
| Companies | 6,087 US-listed companies | Nasdaq Trader symbol directory | organisations, with the ticker |
| Demonyms | 1,916, in 6 languages | Wikidata, CC0 | not entities ("German" → Germany) |
| Common words | 20,000 most frequent English words | FrequencyWords, MIT | dropping headline fragments |
| Country names | in 27 languages, folded to English | Unicode CLDR | one entity per country in any language |
| Country codes | ISO 3166-1 alpha-2 and alpha-3 | Unicode CLDR | `iso`, `iso3` |
| First names and surnames | Census 1990 lists, with how often each is male or female; the top 15,000 surnames | US Census, public domain | people, `sex` |
| Company suffixes, AP state abbreviations | written by hand | | organisations; datelines |

A one-word city counts as a place only when it is big (100,000+ people)
and is not a first name, a surname or an everyday word ("Jackson",
"Mobile" and "Reading" don't count).

## Linking names to one entity

A new name is matched to an existing entity before a new one is created
(`src/resolve.rs`):

1. The exact key, or a written form seen before (`names`).
2. A site's known author (`rosters`) for a byline.
3. A surname alone ("Macron") goes to the one person with that surname
   named in recent articles.
4. Aliases: an entity's other names ("Ville-Lumière" for Paris).
5. Context: the entities named together with it, and the article's
   topics, weigh the candidates.

A name stored under two types is joined into the type with the most
articles, when that type has at least twice as many (`MISC` counts half).
This runs with the learning nodes, so mistakes made early are repaired as
evidence grows.

## Learning

The type rules are learned from the stored entities, and so are the given
names and last words that mark each type. Corrections made by people or
agents ([MCP](mcp.md)) are kept as labels (`checked`, `type_was`). A
corrected type counts at once in the rules that typed it.

## Quality metrics

`rnews quality` and the MCP tool `quality_report` measure entities without
gold labels:

- the share of names found in the text of the articles they were taken
  from;
- the share of junk names (digits, glued words, over 5 words,
  boilerplate);
- the share of articles with entities, an author, a publisher;
- entities per article, and the share linked to Wikidata.

The server also exports these figures as Prometheus metrics. The
[competition](competition.md) also scores types and names with an
independent reviewer.
