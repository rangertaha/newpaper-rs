# Round 6

Started 2026-12-17T03:57:52Z UTC. Go `6c2377c`, Rust `33dd7fa`: Share one caching, self-pacing resolver among all fetches.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 2,749 | 2,501 |
| Sites with articles | 289 | 211 |
| Sites live / dead | 11,049 / 3,295 | 10,599 / 3,745 |
| Domains where it got more | 213 | 166 |
| Sites only it got articles from | 187 | 118 |

Both decided 14,344 of 14,344 sites and agreed on 13,602.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 873 | 1,075 |
| dns | 1,179 | 1,314 |
| dns_fail | 153 | 153 |
| non_public | – | 3 |
| not_found | 106 | 123 |
| other | 45 | 36 |
| redirects | 11 | – |
| refused | 156 | 199 |
| server | 62 | 126 |
| timeout | 415 | 464 |
| tls | 295 | 252 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 300 |
| Accuracy | 0.930 | 0.927 |
| Dead sites found | 0.790 | 0.827 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 1,585 | 2,069 |
| CPU time (s) | 766.0 | 919.7 |
| Peak threads | 62 | 460 |

Machine load peaked at 57.0; least free memory 6,001 MB.
