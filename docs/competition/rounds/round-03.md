# Round 3

Started 2026-12-17T00:57:22Z UTC. Go `01f7f95`, Rust `f14d05c`: Follow the run queue in the governor; log HTTP error causes.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 572 | 2,176 |
| Sites with articles | 18 | 118 |
| Sites live / dead | 31 / 6 | 158 / 45 |
| Domains where it got more | 16 | 105 |
| Sites only it got articles from | 15 | 104 |

Both decided 2 of 14,344 sites and agreed on 2.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 3 | 10 |
| dns | 2 | 1 |
| non_public | – | 18 |
| other | – | 1 |
| refused | – | 2 |
| server | – | 2 |
| timeout | – | 7 |
| tls | 1 | 4 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 0 | 5 |
| Accuracy | 0.000 | 1.000 |
| Dead sites found | 0.000 | 0.012 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 188 | 1,894 |
| CPU time (s) | 134.8 | 708.9 |
| Peak threads | 21 | 2,204 |

Machine load peaked at 22.8; least free memory 6,222 MB.

## Notes from the harness

*Iteration 3: 00:57-01:56 UTC, Go 01f7f95, Rust f14d05c*

Both handicapped: Go's governor still counted other programs' load as its
own (held at 1 download at once for most of the hour), and Rust f14d05c
leaked a blocking HTTP client per site (563 threads and 2,100 file
descriptors after 17 minutes; fixed in Rust PR #66 for iteration 4).
