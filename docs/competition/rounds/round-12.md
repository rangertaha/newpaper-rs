# Round 12

Started 2026-12-17T09:57:51Z UTC. Go `6ed4964`, Rust `3ecf1b4`: Crawl throughput: indexed link checks, sharded clients, per-site frontier heaps.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 7,010 | 8,738 |
| Sites with articles | 428 | 614 |
| Sites live / dead | 11,029 / 3,315 | 10,514 / 3,830 |
| Domains where it got more | 317 | 509 |
| Sites only it got articles from | 250 | 433 |

Both decided 14,344 of 14,344 sites and agreed on 13,569.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 909 | 1,194 |
| dns | 1,182 | 1,320 |
| dns_fail | 155 | 153 |
| non_public | – | 3 |
| not_found | 107 | 124 |
| other | 42 | 52 |
| redirects | 11 | – |
| refused | 158 | 211 |
| server | 55 | 98 |
| timeout | 384 | 473 |
| tls | 312 | 202 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 300 |
| Accuracy | 0.930 | 0.907 |
| Dead sites found | 0.790 | 0.815 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 1,331 | 3,699 |
| CPU time (s) | 2,927.3 | 2,155.9 |
| Peak threads | 116 | 229 |

Machine load peaked at 18.2; least free memory 8,709 MB.
