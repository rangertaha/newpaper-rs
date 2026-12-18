# Round 22

Started 2026-12-17T21:57:55Z UTC. Go `8554be6`, Rust `a7cc1d6`: Dropped future publish dates; stopped reading slug numbers as days.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 15,902 | 21,294 |
| Sites with articles | 1,182 | 1,704 |
| Sites live / dead | 10,959 / 3,279 | 11,624 / 2,720 |
| Domains where it got more | 715 | 1,313 |
| Sites only it got articles from | 446 | 990 |

Both decided 14,238 of 14,344 sites and agreed on 13,166.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 836 | 15 |
| dns | 1,183 | 1,333 |
| dns_fail | 155 | 155 |
| non_public | – | 3 |
| not_found | 113 | 122 |
| other | 40 | 48 |
| redirects | 12 | – |
| refused | 155 | 213 |
| server | 54 | 95 |
| timeout | 389 | 522 |
| tls | 346 | 214 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 294 | 300 |
| Accuracy | 0.922 | 0.890 |
| Dead sites found | 0.765 | 0.667 |

## Article quality

40 random articles per tool, fetched again and compared with trafilatura.

|  | Go | Rust |
|---|---|---|
| title | 0.998 | 0.974 |
| body | 0.820 | 0.927 |
| start | 0.750 | 0.946 |
| end | 0.667 | 0.784 |
| authors | 0.887 | 0.885 |
| date | 0.889 | 0.865 |
| junk_per_article | 0.028 | 0.189 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 3,202 | 3,254 |
| CPU time (s) | 1,631.6 | 5,880.5 |
| Peak threads | 361 | 1,507 |

Machine load peaked at 78.4; least free memory 6,766 MB.
