# Round 36

Started 2026-12-18T11:58:41Z UTC. Go `4b610ec`, Rust `989c1b5`: Fixed people typed MISC; rewrote the README.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 12,987 | 15,438 |
| Sites with articles | 958 | 1,117 |
| Sites live / dead | 9,755 / 4,583 | 1,043 / – |
| Domains where it got more | 562 | 871 |
| Sites only it got articles from | 407 | 568 |

Both decided 1,041 of 14,344 sites and agreed on 946.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 901 | – |
| dns | 1,122 | – |
| dns_fail | 146 | – |
| not_found | 95 | – |
| other | 34 | – |
| redirects | 6 | – |
| refused | 137 | – |
| server | 52 | – |
| timeout | 1,780 | – |
| tls | 323 | – |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 0 |
| Accuracy | 0.837 | 0.000 |
| Dead sites found | 0.778 | 0.000 |

## Article quality

40 random articles per tool, fetched again and compared with trafilatura.

|  | Go | Rust |
|---|---|---|
| title | 0.994 | 0.922 |
| body | 0.903 | 0.900 |
| start | 0.865 | 0.897 |
| end | 0.757 | 0.846 |
| authors | 0.748 | 0.803 |
| date | 0.919 | 0.872 |
| junk_per_article | 0.054 | 0.026 |

## Entities

|  | Go | Rust |
|---|---|---|
| Entities | 427,416 | 348,427 |
| Per article | 15.0 | 19.7 |
| Articles with entities | 100% | 98% |
| With an author | 83% | 77% |
| With a publisher | 91% | 78% |
| Mentions linked to Wikidata | 0.2% | 6.1% |
| Duplicate share | 0.0% | 0.0% |
| Junk in the top 200 | 1 | 4 |

| type | Go | Rust |
|---|---|---|
| EVENT | 4,861 | 4,404 |
| LOCATION | 28,545 | 12,660 |
| MISC | 248,016 | 186,684 |
| ORG | 45,631 | 41,200 |
| PERSON | 100,372 | 103,479 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 2,942 | 3,761 |
| CPU time (s) | 2,152.7 | 4,849.1 |
| Peak threads | 436 | 1,341 |

Machine load peaked at 59.4; least free memory 5,214 MB.
