# Round 35

Started 2026-12-18T10:59:05Z UTC. Go `4b610ec`, Rust `989c1b5`: Fixed people typed MISC; rewrote the README.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 24,414 | 18,255 |
| Sites with articles | 1,442 | 1,238 |
| Sites live / dead | 9,810 / 4,532 | 1,184 / – |
| Domains where it got more | 966 | 944 |
| Sites only it got articles from | 742 | 613 |

Both decided 1,184 of 14,344 sites and agreed on 1,096.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 932 | – |
| dns | 1,128 | – |
| dns_fail | 133 | – |
| not_found | 97 | – |
| other | 33 | – |
| redirects | 5 | – |
| refused | 148 | – |
| server | 54 | – |
| timeout | 1,682 | – |
| tls | 328 | – |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 0 |
| Accuracy | 0.817 | 0.000 |
| Dead sites found | 0.790 | 0.000 |

## Article quality

40 random articles per tool, fetched again and compared with trafilatura.

|  | Go | Rust |
|---|---|---|
| title | 1.0 | 0.964 |
| body | 0.889 | 0.952 |
| start | 0.795 | 0.923 |
| end | 0.718 | 0.821 |
| authors | 0.783 | 0.855 |
| date | 0.872 | 0.897 |
| junk_per_article | 0.051 | 0.205 |

## Entities

|  | Go | Rust |
|---|---|---|
| Entities | 407,041 | 338,034 |
| Per article | 16.0 | 21.1 |
| Articles with entities | 100% | 98% |
| With an author | 84% | 75% |
| With a publisher | 91% | 78% |
| Mentions linked to Wikidata | 0.2% | 5.8% |
| Duplicate share | 0.0% | 0.0% |
| Junk in the top 200 | 1 | 2 |

| type | Go | Rust |
|---|---|---|
| EVENT | 4,636 | 4,300 |
| LOCATION | 27,507 | 12,395 |
| MISC | 235,080 | 180,577 |
| ORG | 43,839 | 40,252 |
| PERSON | 95,982 | 100,510 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 3,325 | 3,457 |
| CPU time (s) | 3,263.7 | – |
| Peak threads | 319 | 1,341 |

Machine load peaked at 136.3; least free memory 7,431 MB.
