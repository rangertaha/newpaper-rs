# Round 14

Started 2026-12-17T11:57:34Z UTC. Go `6ed4964`, Rust `3ecf1b4`: Crawl throughput: indexed link checks, sharded clients, per-site frontier heaps.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 7,139 | 7,079 |
| Sites with articles | 412 | 494 |
| Sites live / dead | 11,007 / 3,337 | 10,478 / 3,866 |
| Domains where it got more | 300 | 379 |
| Sites only it got articles from | 213 | 300 |

Both decided 14,344 of 14,344 sites and agreed on 13,543.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 920 | 1,131 |
| dns | 1,183 | 1,317 |
| dns_fail | 154 | 153 |
| non_public | – | 3 |
| not_found | 103 | 121 |
| other | 41 | 39 |
| redirects | 10 | – |
| refused | 162 | 210 |
| server | 60 | 98 |
| timeout | 399 | 606 |
| tls | 305 | 188 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 300 |
| Accuracy | 0.940 | 0.900 |
| Dead sites found | 0.802 | 0.815 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 1,245 | 3,423 |
| CPU time (s) | 2,845.1 | 1,701.8 |
| Peak threads | 110 | 229 |

Machine load peaked at 15.0; least free memory 7,244 MB.
