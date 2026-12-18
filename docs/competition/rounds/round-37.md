# Round 37

Started 2026-12-18T12:59:09Z UTC. Go `e189ead`, Rust `989c1b5`: Fixed people typed MISC; rewrote the README.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 20,509 | 13,003 |
| Sites with articles | 1,371 | 992 |
| Sites live / dead | 9,769 / 4,567 | 950 / – |
| Domains where it got more | 958 | 639 |
| Sites only it got articles from | 667 | 378 |

Both decided 947 of 14,344 sites and agreed on 867.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 838 | – |
| dns | 1,121 | – |
| dns_fail | 135 | – |
| not_found | 91 | – |
| other | 40 | – |
| redirects | 7 | – |
| refused | 155 | – |
| server | 55 | – |
| timeout | 1,806 | – |
| tls | 329 | – |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 0 |
| Accuracy | 0.860 | 0.000 |
| Dead sites found | 0.852 | 0.000 |

## Article quality

40 random articles per tool, fetched again and compared with trafilatura.

|  | Go | Rust |
|---|---|---|
| title | 0.990 | 0.956 |
| body | 0.931 | 0.955 |
| start | 0.842 | 0.923 |
| end | 0.868 | 0.846 |
| authors | 0.830 | 0.821 |
| date | 0.921 | 0.923 |
| junk_per_article | 0.105 | 0.154 |

## Entities

|  | Go | Rust |
|---|---|---|
| Entities | 454,717 | 363,827 |
| Per article | 15.4 | 21.0 |
| Articles with entities | 100% | 98% |
| With an author | 82% | 76% |
| With a publisher | 91% | 77% |
| Mentions linked to Wikidata | 0.2% | 6.3% |
| Duplicate share | 0.0% | 0.0% |
| Junk in the top 200 | 1 | 2 |

| type | Go | Rust |
|---|---|---|
| EVENT | 5,193 | 4,620 |
| LOCATION | 30,196 | 12,948 |
| MISC | 263,931 | 193,589 |
| ORG | 48,491 | 42,813 |
| PERSON | 106,906 | 109,857 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 2,973 | 3,660 |
| CPU time (s) | 2,653.0 | – |
| Peak threads | 307 | 1,403 |

Machine load peaked at 54.4; least free memory 5,190 MB.
