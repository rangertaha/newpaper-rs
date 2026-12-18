# Round 7

Started 2026-12-17T04:57:50Z UTC. Go `abe3b8c`, Rust `33dd7fa`: Share one caching, self-pacing resolver among all fetches.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 4,515 | 4,767 |
| Sites with articles | 381 | 330 |
| Sites live / dead | 11,116 / 3,228 | 10,659 / 3,685 |
| Domains where it got more | 313 | 280 |
| Sites only it got articles from | 291 | 246 |

Both decided 14,344 of 14,344 sites and agreed on 13,669.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 851 | 1,040 |
| dns | 1,182 | 1,313 |
| dns_fail | 151 | 151 |
| non_public | – | 3 |
| not_found | 105 | 128 |
| other | 44 | 42 |
| redirects | 10 | – |
| refused | 156 | 201 |
| server | 55 | 108 |
| timeout | 375 | 481 |
| tls | 299 | 219 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 300 |
| Accuracy | 0.947 | 0.930 |
| Dead sites found | 0.840 | 0.827 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 1,582 | 2,549 |
| CPU time (s) | 1,821.8 | 1,882.4 |
| Peak threads | 98 | 421 |

Machine load peaked at 38.4; least free memory 7,305 MB.
