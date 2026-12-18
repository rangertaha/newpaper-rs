# Round 30

Started 2026-12-18T05:57:35Z UTC. Go `5bfa9f9`, Rust `2e3c0d7`: Learned who is a person and what a name's last word means.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 26,409 | 7,537 |
| Sites with articles | 1,539 | 665 |
| Sites live / dead | 10,050 / 4,259 | 11,283 / 3,061 |
| Domains where it got more | 1,148 | 368 |
| Sites only it got articles from | 895 | 172 |

Both decided 14,309 of 14,344 sites and agreed on 12,104.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 907 | 7 |
| dns | 1,141 | 1,326 |
| dns_fail | 143 | 151 |
| non_public | – | 3 |
| not_found | 95 | 121 |
| other | 39 | 38 |
| redirects | 6 | – |
| refused | 152 | 208 |
| server | 52 | 99 |
| timeout | 1,376 | 917 |
| tls | 354 | 191 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 298 | 300 |
| Accuracy | 0.862 | 0.847 |
| Dead sites found | 0.790 | 0.642 |

## Article quality

40 random articles per tool, fetched again and compared with trafilatura.

|  | Go | Rust |
|---|---|---|
| title | 0.958 | 0.964 |
| body | 0.834 | 0.945 |
| start | 0.684 | 0.895 |
| end | 0.684 | 0.947 |
| authors | 0.867 | 0.717 |
| date | 0.892 | 0.895 |
| junk_per_article | 0.053 | 0.079 |

## Entities

|  | Go | Rust |
|---|---|---|
| Entities | 161,252 | 89,516 |
| Per article | 15.5 | 19.4 |
| Articles with entities | 100% | 95% |
| With an author | 82% | 76% |
| With a publisher | 92% | 74% |
| Mentions linked to Wikidata | 0.2% | 2.2% |
| Duplicate share | 0.0% | 0.0% |
| Junk in the top 200 | 1 | 4 |

| type | Go | Rust |
|---|---|---|
| EVENT | 1,894 | 1,054 |
| LOCATION | 11,873 | 3,151 |
| MISC | 89,827 | 55,483 |
| ORG | 18,765 | 12,219 |
| PERSON | 38,942 | 17,609 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 2,863 | 3,573 |
| CPU time (s) | 2,761.3 | 4,268.2 |
| Peak threads | 472 | 1,341 |

Machine load peaked at 186.2; least free memory 3,067 MB.
