# Round 23

Started 2026-12-17T22:57:52Z UTC. Go `2467b59`, Rust `a7cc1d6`: Dropped future publish dates; stopped reading slug numbers as days.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 16,484 | 21,379 |
| Sites with articles | 1,255 | 1,773 |
| Sites live / dead | 2,071 / 703 | 11,627 / 2,717 |
| Domains where it got more | 675 | 1,168 |
| Sites only it got articles from | 213 | 774 |

Both decided 2,774 of 14,344 sites and agreed on 2,524.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 164 | 19 |
| dns | 226 | 1,335 |
| dns_fail | 48 | 156 |
| non_public | – | 3 |
| not_found | 19 | 122 |
| other | 7 | 57 |
| redirects | 4 | – |
| refused | 30 | 213 |
| server | 16 | 98 |
| timeout | 78 | 504 |
| tls | 113 | 212 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 40 | 300 |
| Accuracy | 0.925 | 0.873 |
| Dead sites found | 0.123 | 0.654 |

## Article quality

40 random articles per tool, fetched again and compared with trafilatura.

|  | Go | Rust |
|---|---|---|
| title | 1.0 | 0.918 |
| body | 0.878 | 0.948 |
| start | 0.811 | 0.949 |
| end | 0.757 | 0.846 |
| authors | 0.857 | 0.829 |
| date | 0.838 | 0.821 |
| junk_per_article | 0.054 | 0.051 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 2,598 | 3,332 |
| CPU time (s) | 1,381.0 | 5,982.9 |
| Peak threads | 310 | 1,420 |

Machine load peaked at 124.7; least free memory 7,391 MB.
