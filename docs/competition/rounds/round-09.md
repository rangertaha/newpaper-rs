# Round 9

Started 2026-12-17T06:57:50Z UTC. Go `6ed4964`, Rust `3ecf1b4`: Crawl throughput: indexed link checks, sharded clients, per-site frontier heaps.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 7,265 | 6,613 |
| Sites with articles | 497 | 460 |
| Sites live / dead | 11,193 / 3,151 | 10,602 / 3,742 |
| Domains where it got more | 361 | 375 |
| Sites only it got articles from | 300 | 312 |

Both decided 14,344 of 14,344 sites and agreed on 13,505.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 744 | 1,117 |
| dns | 1,181 | 1,315 |
| dns_fail | 152 | 153 |
| non_public | – | 3 |
| not_found | 108 | 123 |
| other | 42 | 52 |
| redirects | 10 | – |
| refused | 159 | 207 |
| server | 55 | 98 |
| timeout | 390 | 486 |
| tls | 310 | 188 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 300 |
| Accuracy | 0.910 | 0.913 |
| Dead sites found | 0.741 | 0.815 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 2,312 | 3,978 |
| CPU time (s) | 3,058.8 | 1,707.5 |
| Peak threads | 38 | 205 |

Machine load peaked at 9.1; least free memory 7,514 MB.
