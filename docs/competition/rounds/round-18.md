# Round 18

Started 2026-12-17T17:57:40Z UTC. Go `feda912`, Rust `59f0c71`: Counted entity co-occurrence in SQL; deferred enrichment when the writer is full.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 21,868 | 9,674 |
| Sites with articles | 1,070 | 691 |
| Sites live / dead | 7,584 / 2,068 | 11,687 / 2,657 |
| Domains where it got more | 832 | 515 |
| Sites only it got articles from | 691 | 401 |

Both decided 9,652 of 14,344 sites and agreed on 8,989.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 491 | 1 |
| dns | 751 | 1,323 |
| dns_fail | 100 | 154 |
| non_public | – | 3 |
| not_found | 69 | 125 |
| other | 31 | 48 |
| redirects | 7 | – |
| refused | 115 | 232 |
| server | 38 | 104 |
| timeout | 242 | 480 |
| tls | 225 | 187 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 174 | 300 |
| Accuracy | 0.937 | 0.880 |
| Dead sites found | 0.370 | 0.630 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 4,020 | 3,489 |
| CPU time (s) | 2,603.0 | 3,102.6 |
| Peak threads | 82 | 1,559 |

Machine load peaked at 102.8; least free memory 3,184 MB.

## Notes from the harness

*Iteration 18: 17:58-18:57 UTC, Go feda912, Rust 59f0c71*

Final: Go 21,868 articles from 1,070 sites (best yet: 14,167 / 603 in
iteration 17), Rust 9,674 from 691. Go probed 10,000 of 14,344 sites;
Rust all. Go stages: extract 24 ms, save 127 ms, story 148 ms. Go's
memory peaked at 4,003 MB, its cgroup's limit: the save backlog (fixed
in 1cf7883 for iteration 19).

At 10 minutes of iteration 18 (load 28-36), Go's save stage took 215 ms
an article and 1,645 pages waited for it; memory reached 3.5 GB. A live
profile put most of a save in entity linking's co-occurrence query.
Go for iteration 19: 1cf7883 (pages waiting to be saved hold downloads
back too) and 3105bac (co-occurrence over each candidate's latest 200
articles: 66 ms instead of 253 ms on a copy of the live database).
Rust for iteration 19 (77d11aa): the frontier holds at most 8
downloaded pages for each crawl waiting on them, and fetchers wait
rather than download more. In iteration 18 the 128-fetcher default took
Rust to 3.4 GB of its 4 GB in 15 minutes, with pages queued for parsing.
