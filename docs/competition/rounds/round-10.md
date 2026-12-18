# Round 10

Started 2026-12-17T07:57:45Z UTC. Go `6ed4964`, Rust `3ecf1b4`: Crawl throughput: indexed link checks, sharded clients, per-site frontier heaps.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 7,280 | 7,083 |
| Sites with articles | 459 | 489 |
| Sites live / dead | 11,206 / 3,138 | 10,475 / 3,869 |
| Domains where it got more | 344 | 395 |
| Sites only it got articles from | 279 | 326 |

Both decided 14,344 of 14,344 sites and agreed on 13,385.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 742 | 1,255 |
| dns | 1,181 | 1,317 |
| dns_fail | 154 | 156 |
| non_public | – | 3 |
| not_found | 105 | 125 |
| other | 43 | 39 |
| redirects | 10 | – |
| refused | 155 | 203 |
| server | 56 | 100 |
| timeout | 383 | 478 |
| tls | 310 | 193 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 300 |
| Accuracy | 0.933 | 0.903 |
| Dead sites found | 0.778 | 0.827 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 1,190 | 3,571 |
| CPU time (s) | 3,037.1 | 1,701.6 |
| Peak threads | 113 | 207 |

Machine load peaked at 14.9; least free memory 8,338 MB.
