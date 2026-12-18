# Round 28

Started 2026-12-18T03:57:51Z UTC. Go `5bfa9f9`, Rust `de5c3ed`: Sized network workers by the load share; probed each site once.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 33,090 | 16,379 |
| Sites with articles | 1,816 | 1,173 |
| Sites live / dead | 9,674 / 4,670 | 11,705 / 2,639 |
| Domains where it got more | 1,457 | 797 |
| Sites only it got articles from | 1,124 | 642 |

Both decided 14,344 of 14,344 sites and agreed on 12,019.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 935 | 8 |
| dns | 1,118 | 1,325 |
| dns_fail | 155 | 153 |
| non_public | – | 3 |
| not_found | 94 | 124 |
| other | 40 | 36 |
| redirects | 6 | – |
| refused | 147 | 213 |
| server | 51 | 96 |
| timeout | 1,827 | 484 |
| tls | 323 | 198 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 300 |
| Accuracy | 0.880 | 0.870 |
| Dead sites found | 0.827 | 0.617 |

## Article quality

40 random articles per tool, fetched again and compared with trafilatura.

|  | Go | Rust |
|---|---|---|
| title | 0.961 | 0.984 |
| body | 0.896 | 0.944 |
| start | 0.846 | 0.972 |
| end | 0.744 | 0.861 |
| authors | 0.824 | 0.857 |
| date | 0.872 | 0.861 |
| junk_per_article | 0.026 | 0.111 |

## Entities

|  | Go | Rust |
|---|---|---|
| Entities | 206,417 | 169,354 |
| Per article | 16.1 | 20.2 |
| Articles with entities | 100% | 99% |
| With an author | 83% | 77% |
| With a publisher | 92% | 78% |
| Mentions linked to Wikidata | 0.2% | 3.2% |
| Duplicate share | 0.0% | 0.0% |
| Junk in the top 200 | 1 | 2 |

| type | Go | Rust |
|---|---|---|
| EVENT | 2,423 | 2,093 |
| LOCATION | 15,465 | 5,333 |
| MISC | 114,252 | 33,803 |
| ORG | 24,350 | 21,113 |
| PERSON | 49,932 | 107,012 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 3,203 | 3,757 |
| CPU time (s) | 3,316.2 | 5,968.0 |
| Peak threads | 171 | 1,576 |

Machine load peaked at 64.3; least free memory 5,405 MB.
