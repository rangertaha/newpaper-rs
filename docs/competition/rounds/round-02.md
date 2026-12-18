# Round 2

Started 2026-12-17T00:01:17Z UTC. Go `ff34dd1`, Rust `64b8b55`: Let headroom decide how far work grows.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 6,099 | 2,427 |
| Sites with articles | 351 | 147 |
| Sites live / dead | 492 / 191 | 230 / 86 |
| Domains where it got more | 307 | 114 |
| Sites only it got articles from | 286 | 106 |

Both decided 84 of 14,344 sites and agreed on 83.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 48 | 25 |
| dns | 83 | – |
| non_public | – | 31 |
| not_found | 6 | 2 |
| redirects | 1 | – |
| refused | 6 | 27 |
| server | 2 | 1 |
| timeout | 17 | – |
| tls | 28 | – |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 13 | 7 |
| Accuracy | 1.000 | 0.857 |
| Dead sites found | 0.037 | 0.037 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 1,465 | 2,532 |
| CPU time (s) | 1,643.7 | 981.8 |
| Peak threads | 17 | 1,955 |

Machine load peaked at 13.8; least free memory 7,188 MB.

## Notes from the harness

*Iteration 2: 00:01-00:56 UTC, Go ff34dd1, Rust 64b8b55*

| | Go | Rust |
|---|---|---|
| Ran for | 56 min, no panics | 56 min |
| Sites crawled (worked / error) | 677 (486 / 191) | 316 (230 / 86) |
| Articles | 6,099 | 2,427 |
| Sites with articles | 351 | 147 |
| Verdicts both made | 84, agree on 83 | |
| Liveness against the 300-site probe | 14 decided, all right | 7 decided, 6 right |
| CPU | 1,644 s | 982 s |
| Peak memory | 1,008 MB | 2,433 MB |

Winner: Go, 2.5x the articles and 2.4x the sites with articles, on less
memory. Both nearly stopped from 00:15: other programs (a cargo build, a
market-data backfill, then the :30-:45 pressure) kept the machine at load
7-11, and both governors read it as their own overload: Go fell to one site
at once and decided 1-14 sites per 5 minutes, against 213 in the first 5.

Neither tool is near the goal: 677 of 14,344 sites decided in an hour.

Go changes for iteration 3 (01f7f95): a proportional governor on the
instant run queue; cgroup memory less reclaimable page cache.
Go change waiting for iteration 4: the CPU factor counts the service's own
CPU apart from other programs', so others' load takes only the CPU a crawl
uses (at least half a core) and not its work.
