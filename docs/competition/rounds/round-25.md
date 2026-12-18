# Round 25

Started 2026-12-18T02:47:55Z UTC. Go `b3f2436`, Rust `a7cc1d6`: Dropped future publish dates; stopped reading slug numbers as days.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 1,493 | 2,993 |
| Sites with articles | 286 | 315 |
| Sites live / dead | 4,103 / 1,689 | 7,574 / 1,661 |
| Domains where it got more | 130 | 252 |
| Sites only it got articles from | 100 | 203 |

Both decided 5,792 of 14,344 sites and agreed on 4,998.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 500 | 4 |
| dns | 439 | 809 |
| dns_fail | 82 | 98 |
| non_public | – | 2 |
| not_found | 35 | 75 |
| other | 15 | 29 |
| redirects | 2 | – |
| refused | 59 | 140 |
| server | 34 | 68 |
| timeout | 392 | 319 |
| tls | 134 | 117 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 1 | 14 |
| Accuracy | 1.000 | 0.929 |
| Dead sites found | 0.000 | 0.037 |

## Article quality

40 random articles per tool, fetched again and compared with trafilatura.

|  | Go | Rust |
|---|---|---|
| title | 1.0 | 0.990 |
| body | 0.845 | 0.970 |
| start | 0.833 | 1.0 |
| end | 0.500 | 0.897 |
| authors | 1.0 | 0.844 |
| date | 0.833 | 0.897 |
| junk_per_article | 0.500 | 0.385 |

## Entities

|  | Go | Rust |
|---|---|---|
| Entities | 1,286 | 702 |
| Per article | 13.8 | 0.780 |
| Articles with entities | 99% | 4.1% |
| With an author | 80% | 3.6% |
| With a publisher | 83% | 2.6% |
| Mentions linked to Wikidata | 0.0% | 0.1% |
| Duplicate share | 0.0% | 0.0% |
| Junk in the top 200 | 2 | 1 |

| type | Go | Rust |
|---|---|---|
| EVENT | 24 | 13 |
| LOCATION | 156 | 73 |
| MISC | 566 | 106 |
| ORG | 194 | 131 |
| PERSON | 346 | 379 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 3,347 | 2,408 |
| CPU time (s) | 392.1 | 765.4 |
| Peak threads | 22 | 1,307 |

Machine load peaked at 50.7; least free memory 5,653 MB.
