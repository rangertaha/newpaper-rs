# Round 1

Started 2026-12-16T23:19:00Z UTC. Go `1211503`, Rust `64b8b55`: Let headroom decide how far work grows.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 1,715 | 3,480 |
| Sites with articles | 146 | 261 |
| Sites live / dead | 190 / 115 | 340 / 107 |
| Domains where it got more | 119 | 210 |
| Sites only it got articles from | 110 | 198 |

Both decided 61 of 14,344 sites and agreed on 58.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 32 | 37 |
| dns | 36 | – |
| non_public | – | 34 |
| not_found | 3 | 3 |
| other | 10 | – |
| refused | 4 | 29 |
| server | 2 | 4 |
| timeout | 10 | – |
| tls | 18 | – |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 5 | 4 |
| Accuracy | 1.000 | 1.000 |
| Dead sites found | 0.012 | 0.000 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 659 | 3,134 |
| CPU time (s) | – | 1,507.5 |
| Peak threads | 24 | 1,981 |

Machine load peaked at 7.1; least free memory 10,394 MB.

## Notes from the harness

*Iteration 1: 23:19-23:55 UTC, Go 1211503, Rust 64b8b55*

| | Go | Rust |
|---|---|---|
| Ran for | 5 min: crashed 23:24 (panic in the head check) | 36 min |
| Sites decided (live / dead) | 190 / 115 | 340 / 107 |
| Articles | 1,572 | 3,062 |
| Sites with articles | 113 | 220 |
| Verdicts both made | 61, agree on 58 | |
| Concurrency at peak | 10.4x: 332 requests, 166 sites at once | 4x: 64 requests, 8 sites |
| CPU in the first 4 min | 230 s | ~30 s |

Winner: Rust (Go stopped). Before it crashed Go was decided on 230 sites in 5
minutes, Rust on 447 in 36.

Go fixes for iteration 2:
- the head check's `</head>` offset ran past the buffer on bytes that grow
  when lower-cased (the crash);
- a panic in one download, site, feed or job now fails only that piece;
- 24heures.ca/.ch were called dead on colly's "already visited" for a
  redirect chain back to www (a live site taken for dead).
