# Round 31

Started 2026-12-18T06:59:16Z UTC. Go `fd7b08f`, Rust `2e3c0d7`: Learned who is a person and what a name's last word means.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 25,861 | 6,112 |
| Sites with articles | 1,620 | 571 |
| Sites live / dead | 10,603 / 3,739 | 11,650 / 2,694 |
| Domains where it got more | 1,284 | 340 |
| Sites only it got articles from | 1,083 | 166 |

Both decided 14,342 of 14,344 sites and agreed on 12,865.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 903 | 3 |
| dns | 1,156 | 1,315 |
| dns_fail | 150 | 152 |
| non_public | – | 3 |
| not_found | 103 | 124 |
| other | 41 | 39 |
| redirects | 10 | – |
| refused | 153 | 208 |
| server | 56 | 95 |
| timeout | 829 | 577 |
| tls | 339 | 194 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 300 |
| Accuracy | 0.893 | 0.870 |
| Dead sites found | 0.790 | 0.642 |

## Article quality

40 random articles per tool, fetched again and compared with trafilatura.

|  | Go | Rust |
|---|---|---|
| title | 0.964 | 0.942 |
| body | 0.885 | 0.955 |
| start | 0.811 | 0.949 |
| end | 0.811 | 0.897 |
| authors | 0.845 | 0.875 |
| date | 0.838 | 0.949 |
| junk_per_article | 0.054 | 0.205 |

## Entities

|  | Go | Rust |
|---|---|---|
| Entities | 235,743 | 92,762 |
| Per article | 15.9 | 6.7 |
| Articles with entities | 100% | 38% |
| With an author | 83% | 32% |
| With a publisher | 91% | 29% |
| Mentions linked to Wikidata | 0.2% | 2.3% |
| Duplicate share | 0.0% | 0.0% |
| Junk in the top 200 | 1 | 6 |

| type | Go | Rust |
|---|---|---|
| EVENT | 2,729 | 1,102 |
| LOCATION | 16,346 | 3,221 |
| MISC | 134,762 | 57,606 |
| ORG | 26,420 | 12,610 |
| PERSON | 55,525 | 18,223 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 2,786 | 3,569 |
| CPU time (s) | 2,913.8 | – |
| Peak threads | 299 | 1,340 |

Machine load peaked at 119.8; least free memory 5,965 MB.
