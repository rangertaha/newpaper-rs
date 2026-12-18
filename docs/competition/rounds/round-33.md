# Round 33

Started 2026-12-18T08:58:20Z UTC. Go `4b610ec`, Rust `989c1b5`: Fixed people typed MISC; rewrote the README.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 22,277 | 21,133 |
| Sites with articles | 1,298 | 1,569 |
| Sites live / dead | 10,014 / 4,327 | 1,494 / – |
| Domains where it got more | 833 | 1,182 |
| Sites only it got articles from | 540 | 879 |

Both decided 1,494 of 14,344 sites and agreed on 1,336.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 804 | – |
| dns | 1,144 | – |
| dns_fail | 157 | – |
| not_found | 101 | – |
| other | 41 | – |
| redirects | 8 | – |
| refused | 148 | – |
| server | 48 | – |
| timeout | 1,574 | – |
| tls | 332 | – |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 0 |
| Accuracy | 0.867 | 0.000 |
| Dead sites found | 0.778 | 0.000 |

## Article quality

40 random articles per tool, fetched again and compared with trafilatura.

|  | Go | Rust |
|---|---|---|
| title | 0.995 | 0.959 |
| body | 0.884 | 0.942 |
| start | 0.784 | 0.923 |
| end | 0.838 | 0.923 |
| authors | 0.892 | 0.831 |
| date | 0.811 | 0.846 |
| junk_per_article | 0.108 | 0.000 |

## Entities

|  | Go | Rust |
|---|---|---|
| Entities | 342,133 | 244,128 |
| Per article | 15.8 | 20.3 |
| Articles with entities | 100% | 98% |
| With an author | 85% | 77% |
| With a publisher | 92% | 78% |
| Mentions linked to Wikidata | 0.2% | 5.1% |
| Duplicate share | 0.0% | 0.0% |
| Junk in the top 200 | 1 | 2 |

| type | Go | Rust |
|---|---|---|
| EVENT | 3,931 | 3,011 |
| LOCATION | 23,230 | 9,483 |
| MISC | 196,558 | 131,282 |
| ORG | 37,553 | 29,861 |
| PERSON | 80,869 | 70,491 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 3,173 | 3,972 |
| CPU time (s) | 2,854.9 | 6,594.5 |
| Peak threads | 311 | 1,401 |

Machine load peaked at 65.9; least free memory 7,163 MB.
