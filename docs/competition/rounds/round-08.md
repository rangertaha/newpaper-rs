# Round 8

Started 2026-12-17T05:57:38Z UTC. Go `6ed4964`, Rust `3ecf1b4`: Crawl throughput: indexed link checks, sharded clients, per-site frontier heaps.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 7,204 | 7,431 |
| Sites with articles | 492 | 550 |
| Sites live / dead | 11,143 / 3,201 | 9,747 / 4,597 |
| Domains where it got more | 363 | 435 |
| Sites only it got articles from | 279 | 355 |

Both decided 14,344 of 14,344 sites and agreed on 12,656.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 743 | 1,123 |
| dns | 1,182 | 1,323 |
| dns_fail | 152 | 154 |
| non_public | – | 3 |
| not_found | 104 | 114 |
| other | 49 | 53 |
| redirects | 11 | – |
| refused | 161 | 236 |
| server | 58 | 97 |
| timeout | 437 | 1,312 |
| tls | 304 | 182 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 300 |
| Accuracy | 0.920 | 0.863 |
| Dead sites found | 0.778 | 0.852 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 1,994 | 3,673 |
| CPU time (s) | 3,012.2 | 1,821.1 |
| Peak threads | 66 | 229 |

Machine load peaked at 25.4; least free memory 8,272 MB.
