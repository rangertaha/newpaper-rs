# Round 27

Started 2026-12-18T03:19:23Z UTC. Go `02820d3`, Rust `de5c3ed`: Sized network workers by the load share; probed each site once.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 21,002 | 5,803 |
| Sites with articles | 1,446 | 522 |
| Sites live / dead | 10,314 / 4,029 | 11,706 / 2,638 |
| Domains where it got more | 1,180 | 329 |
| Sites only it got articles from | 1,016 | 223 |

Both decided 14,343 of 14,344 sites and agreed on 12,632.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 896 | 2 |
| dns | 1,155 | 1,323 |
| dns_fail | 151 | 152 |
| non_public | – | 3 |
| not_found | 102 | 126 |
| other | 38 | 52 |
| redirects | 6 | – |
| refused | 152 | 210 |
| server | 53 | 100 |
| timeout | 1,154 | 479 |
| tls | 336 | 191 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 300 |
| Accuracy | 0.890 | 0.877 |
| Dead sites found | 0.802 | 0.617 |

## Article quality

40 random articles per tool, fetched again and compared with trafilatura.

|  | Go | Rust |
|---|---|---|
| title | 0.994 | 0.981 |
| body | 0.946 | 0.953 |
| start | 0.784 | 0.842 |
| end | 0.730 | 0.842 |
| authors | 0.868 | 0.914 |
| date | 0.784 | 0.974 |
| junk_per_article | 0.054 | 0.132 |

## Entities

|  | Go | Rust |
|---|---|---|
| Entities | 127,530 | 71,201 |
| Per article | 14.7 | 19.5 |
| Articles with entities | 100% | 98% |
| With an author | 83% | 76% |
| With a publisher | 90% | 72% |
| Mentions linked to Wikidata | 0.2% | 2.2% |
| Duplicate share | 0.0% | 0.0% |
| Junk in the top 200 | 1 | 2 |

| type | Go | Rust |
|---|---|---|
| EVENT | 1,512 | 861 |
| LOCATION | 9,854 | 2,589 |
| MISC | 71,073 | 14,505 |
| ORG | 14,798 | 9,833 |
| PERSON | 30,295 | 43,413 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 3,157 | 3,855 |
| CPU time (s) | 1,962.7 | – |
| Peak threads | 312 | 1,337 |

Machine load peaked at 104.7; least free memory 5,852 MB.
