# Round 32

Started 2026-12-18T07:59:10Z UTC. Go `409683b`, Rust `b6d40b3`: Entities: built-in word lists.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 26,858 | 3,685 |
| Sites with articles | 1,711 | 390 |
| Sites live / dead | 10,577 / 3,738 | 11,618 / 2,726 |
| Domains where it got more | 1,406 | 197 |
| Sites only it got articles from | 1,234 | 89 |

Both decided 14,315 of 14,344 sites and agreed on 12,815.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 862 | 3 |
| dns | 1,166 | 1,320 |
| dns_fail | 145 | 152 |
| non_public | – | 3 |
| not_found | 104 | 124 |
| other | 43 | 45 |
| redirects | 7 | – |
| refused | 153 | 211 |
| server | 52 | 98 |
| timeout | 869 | 580 |
| tls | 346 | 190 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 299 | 300 |
| Accuracy | 0.883 | 0.873 |
| Dead sites found | 0.802 | 0.642 |

## Article quality

40 random articles per tool, fetched again and compared with trafilatura.

|  | Go | Rust |
|---|---|---|
| title | 0.970 | 0.945 |
| body | 0.951 | 0.927 |
| start | 0.921 | 0.921 |
| end | 0.763 | 0.895 |
| authors | 0.814 | 0.841 |
| date | 0.816 | 0.947 |
| junk_per_article | 0.026 | 0.282 |

## Entities

|  | Go | Rust |
|---|---|---|
| Entities | 296,066 | 93,620 |
| Per article | 16.1 | 4.1 |
| Articles with entities | 100% | 20% |
| With an author | 82% | 18% |
| With a publisher | 91% | 16% |
| Mentions linked to Wikidata | 0.2% | 3.8% |
| Duplicate share | 0.0% | 0.0% |
| Junk in the top 200 | 1 | 1 |

| type | Go | Rust |
|---|---|---|
| EVENT | 3,386 | 1,130 |
| LOCATION | 20,306 | 3,439 |
| MISC | 169,944 | 56,981 |
| ORG | 32,836 | 12,815 |
| PERSON | 69,616 | 19,255 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 2,722 | 3,535 |
| CPU time (s) | 3,038.7 | – |
| Peak threads | 379 | 1,340 |

Machine load peaked at 109.9; least free memory 5,097 MB.
