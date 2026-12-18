# Round 11

Started 2026-12-17T08:57:38Z UTC. Go `6ed4964`, Rust `3ecf1b4`: Crawl throughput: indexed link checks, sharded clients, per-site frontier heaps.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 8,014 | 6,801 |
| Sites with articles | 502 | 457 |
| Sites live / dead | 11,120 / 3,224 | 10,563 / 3,781 |
| Domains where it got more | 371 | 354 |
| Sites only it got articles from | 297 | 286 |

Both decided 14,344 of 14,344 sites and agreed on 13,539.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 813 | 1,155 |
| dns | 1,184 | 1,315 |
| dns_fail | 155 | 156 |
| non_public | – | 3 |
| not_found | 104 | 121 |
| other | 44 | 44 |
| redirects | 10 | – |
| refused | 156 | 204 |
| server | 56 | 99 |
| timeout | 391 | 496 |
| tls | 311 | 188 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 300 |
| Accuracy | 0.930 | 0.927 |
| Dead sites found | 0.765 | 0.827 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 2,210 | 3,393 |
| CPU time (s) | 3,034.8 | 1,685.2 |
| Peak threads | 48 | 210 |

Machine load peaked at 9.4; least free memory 8,167 MB.
