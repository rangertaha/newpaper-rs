# Round 29

Started 2026-12-18T04:57:48Z UTC. Go `5bfa9f9`, Rust `2e3c0d7`: Learned who is a person and what a name's last word means.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 40,531 | 10,416 |
| Sites with articles | 2,240 | 912 |
| Sites live / dead | 9,281 / 5,063 | 11,635 / 2,709 |
| Domains where it got more | 1,742 | 507 |
| Sites only it got articles from | 1,386 | 320 |

Both decided 14,344 of 14,344 sites and agreed on 11,602.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 834 | 10 |
| dns | 1,073 | 1,328 |
| dns_fail | 123 | 153 |
| non_public | – | 3 |
| not_found | 89 | 123 |
| other | 33 | 44 |
| redirects | 7 | – |
| refused | 143 | 204 |
| server | 45 | 99 |
| timeout | 2,407 | 539 |
| tls | 334 | 206 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 300 |
| Accuracy | 0.843 | 0.867 |
| Dead sites found | 0.840 | 0.617 |

## Article quality

40 random articles per tool, fetched again and compared with trafilatura.

|  | Go | Rust |
|---|---|---|
| title | 0.963 | 0.909 |
| body | 0.867 | 0.955 |
| start | 0.842 | 0.923 |
| end | 0.684 | 0.897 |
| authors | 0.941 | 0.755 |
| date | 0.868 | 0.923 |
| junk_per_article | 0.026 | 0.026 |

## Entities

|  | Go | Rust |
|---|---|---|
| Entities | 238,821 | 99,316 |
| Per article | 16.1 | 15.5 |
| Articles with entities | 100% | 77% |
| With an author | 83% | 60% |
| With a publisher | 92% | 60% |
| Mentions linked to Wikidata | 0.2% | 2.4% |
| Duplicate share | 0.0% | 0.0% |
| Junk in the top 200 | 1 | 3 |

| type | Go | Rust |
|---|---|---|
| EVENT | 2,817 | 1,204 |
| LOCATION | 17,433 | 3,629 |
| MISC | 132,715 | 61,425 |
| ORG | 28,911 | 13,366 |
| PERSON | 56,952 | 19,692 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 2,999 | 3,635 |
| CPU time (s) | 4,014.5 | – |
| Peak threads | 381 | 1,394 |

Machine load peaked at 70.7; least free memory 7,800 MB.
