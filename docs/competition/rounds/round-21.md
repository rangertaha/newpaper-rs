# Round 21

Started 2026-12-17T20:57:40Z UTC. Go `4bd4358`, Rust `d6acb63`: Ran entity rules before context reads; stopped compounding the network share down.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 12,432 | 17,496 |
| Sites with articles | 1,009 | 1,484 |
| Sites live / dead | 10,950 / 3,282 | 11,618 / 2,726 |
| Domains where it got more | 595 | 1,204 |
| Sites only it got articles from | 399 | 911 |

Both decided 14,232 of 14,344 sites and agreed on 13,155.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 842 | 18 |
| dns | 1,183 | 1,336 |
| dns_fail | 160 | 152 |
| non_public | – | 3 |
| not_found | 112 | 127 |
| other | 41 | 49 |
| redirects | 11 | – |
| refused | 156 | 207 |
| server | 60 | 100 |
| timeout | 380 | 533 |
| tls | 340 | 211 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 295 | 300 |
| Accuracy | 0.932 | 0.873 |
| Dead sites found | 0.790 | 0.654 |

## Article quality

40 random articles per tool, fetched again and compared with trafilatura.

|  | Go | Rust |
|---|---|---|
| title | 1.0 | 0.863 |
| body | 0.813 | 0.961 |
| start | 0.821 | 0.895 |
| end | 0.692 | 0.789 |
| authors | 0.817 | 0.935 |
| date | 0.897 | 0.921 |
| junk_per_article | 0.026 | 0.105 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 3,182 | 3,308 |
| CPU time (s) | 1,396.2 | 4,889.4 |
| Peak threads | 489 | 1,563 |

Machine load peaked at 277.5; least free memory 2,263 MB.

## Notes from the harness

*Iteration 21: 21:00-21:57 UTC, Go 4bd4358, Rust d6acb63*

Final: Rust 17,496 articles from 1,484 sites, Go 12,432 from 1,009 -
Rust's best hour and its first win since iteration 17. Go probed 13,724
(538 in iteration 20). The machine was thrashing for much of the hour
(two compilers beside the daemons): Go's saves took 260 ms, story 285
ms. Peak memory: Go 3,082 MB, Rust 3,128 MB.
Quality at 21:48: Go title 1.00, body 0.81, starts 0.82, ends 0.69,
authors 0.82, date 0.90, junk 0.03; Rust title 0.86, body 0.96, starts
0.89, ends 0.79, authors 0.94, date 0.92, junk 0.11. Go's low body
score was not the edge changes (the builds before and after give the
same bodies on its 10 worst pages); it was pages cut short. BLOX CMS
sends the full story hidden in div.subscriber-only display:none, and Go
skipped hidden boxes: fixed for iteration 23.
Rust plan (from the Rust agent, 21:0x): iteration 22 runs rs-a7cc1d6
(author clean-up, future dates dropped, slug numbers not read as days);
after that Rust's live build is frozen until its "graph" refactor lands
(four layers of node DAGs: per-page collection, associations and
recommendations, learned per-site/CMS extraction rules, entity
profiles). Go keeps iterating against that fixed Rust build.
At 21:24 (iteration 21): Go 4,311 articles / 560 sites, Rust 9,392 /
844; Go had probed 4,438 sites (538 in all of iteration 20), so probes
outside the frontier work. But the machine was thrashing: load 29-36,
7.7 GB of swap in use and swapping 2-5 MB/s, from an imux release build
(rustc 3.0 GB) and the Rust agent's compile (1.2 GB) beside both
daemons. Go's CPU use fell to 0.04 cores; saves took 342 ms and story
grouping 375 ms, waiting on swapped pages, and back-pressure held Go
to 2 downloads. Iteration 21's numbers are skewed by this load.
Go for iteration 22: 8554be6 (network share also shrinks under PSI memory stall past 5%).
Go for iteration 23: 2467b59 (BLOX subscriber-only text kept).
