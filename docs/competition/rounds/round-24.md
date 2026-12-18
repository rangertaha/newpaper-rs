# Round 24

Started 2026-12-17T23:58:14Z UTC. Go `2467b59`, Rust `a7cc1d6`: Dropped future publish dates; stopped reading slug numbers as days.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 13,646 | 18,039 |
| Sites with articles | 1,041 | 1,518 |
| Sites live / dead | – / – | – / – |
| Domains where it got more | – | – |
| Sites only it got articles from | – | – |

## Article quality

40 random articles per tool, fetched again and compared with trafilatura.

|  | Go | Rust |
|---|---|---|
| title | 0.963 | 0.916 |
| body | 0.898 | 0.952 |
| start | 0.763 | 0.868 |
| end | 0.684 | 0.895 |
| authors | 0.857 | 0.912 |
| date | 0.973 | 0.842 |
| junk_per_article | 0.158 | 0.079 |

## Entities

|  | Go | Rust |
|---|---|---|
| Entities | 112,469 | 1,080 |
| Per article | 16.1 | 0.070 |
| Articles with entities | 100% | 0.4% |
| With an author | 83% | 0.3% |
| With a publisher | 90% | 0.2% |
| Mentions linked to Wikidata | 0.2% | 0.2% |
| Duplicate share | 0.0% | 0.0% |
| Junk in the top 200 | 0 | 5 |

| type | Go | Rust |
|---|---|---|
| EVENT | 1,261 | 27 |
| LOCATION | 6,658 | 107 |
| MISC | 17,060 | 188 |
| ORG | 11,250 | 155 |
| PERSON | 76,240 | 603 |

Judged by an independent Claude reviewer (100 entities per tool):

|  | Go | Rust |
|---|---|---|
| Name cut right | 77% | 75% |
| Type right | 55% | 60% |
| Type right, top entities | 86% | 72% |
| Type right, random entities | 24% | 48% |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 3,166 | 3,200 |
| CPU time (s) | 1,431.2 | 4,677.2 |
| Peak threads | 741 | 1,527 |

Machine load peaked at 78.5; least free memory 4,464 MB.
