# Round 34

Started 2026-12-18T09:58:26Z UTC. Go `4b610ec`, Rust `989c1b5`: Fixed people typed MISC; rewrote the README.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 24,910 | 17,029 |
| Sites with articles | 1,607 | 1,308 |
| Sites live / dead | 10,179 / 4,159 | 1,266 / – |
| Domains where it got more | 1,031 | 934 |
| Sites only it got articles from | 726 | 579 |

Both decided 1,263 of 14,344 sites and agreed on 1,217.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 930 | – |
| dns | 1,141 | – |
| dns_fail | 131 | – |
| not_found | 98 | – |
| other | 38 | – |
| redirects | 7 | – |
| refused | 154 | – |
| server | 50 | – |
| timeout | 1,270 | – |
| tls | 343 | – |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 0 |
| Accuracy | 0.863 | 0.000 |
| Dead sites found | 0.802 | 0.000 |

## Article quality

40 random articles per tool, fetched again and compared with trafilatura.

|  | Go | Rust |
|---|---|---|
| title | 0.974 | 0.911 |
| body | 0.917 | 0.938 |
| start | 0.789 | 0.923 |
| end | 0.789 | 0.897 |
| authors | 0.922 | 0.811 |
| date | 0.865 | 0.872 |
| junk_per_article | 0.000 | 0.000 |

## Entities

|  | Go | Rust |
|---|---|---|
| Entities | 365,494 | 293,213 |
| Per article | 16.0 | 20.4 |
| Articles with entities | 100% | 98% |
| With an author | 84% | 77% |
| With a publisher | 93% | 77% |
| Mentions linked to Wikidata | 0.2% | 5.9% |
| Duplicate share | 0.0% | 0.0% |
| Junk in the top 200 | 1 | 3 |

| type | Go | Rust |
|---|---|---|
| EVENT | 4,209 | 3,690 |
| LOCATION | 24,510 | 11,089 |
| MISC | 210,939 | 154,929 |
| ORG | 39,726 | 36,151 |
| PERSON | 86,110 | 87,354 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 3,038 | 3,947 |
| CPU time (s) | 3,172.4 | – |
| Peak threads | 328 | 1,341 |

Machine load peaked at 117.2; least free memory 7,332 MB.
