# Round 13

Started 2026-12-17T10:57:44Z UTC. Go `6ed4964`, Rust `3ecf1b4`: Crawl throughput: indexed link checks, sharded clients, per-site frontier heaps.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 7,511 | 7,046 |
| Sites with articles | 437 | 457 |
| Sites live / dead | 11,005 / 3,339 | 10,580 / 3,764 |
| Domains where it got more | 307 | 366 |
| Sites only it got articles from | 248 | 299 |

Both decided 14,344 of 14,344 sites and agreed on 13,603.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 940 | 1,149 |
| dns | 1,182 | 1,315 |
| dns_fail | 155 | 153 |
| non_public | – | 3 |
| not_found | 104 | 123 |
| other | 41 | 45 |
| redirects | 10 | – |
| refused | 157 | 203 |
| server | 55 | 101 |
| timeout | 389 | 478 |
| tls | 306 | 194 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 300 |
| Accuracy | 0.933 | 0.900 |
| Dead sites found | 0.802 | 0.765 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 2,503 | 3,279 |
| CPU time (s) | 3,091.7 | 1,708.3 |
| Peak threads | 42 | 212 |

Machine load peaked at 11.5; least free memory 5,787 MB.
