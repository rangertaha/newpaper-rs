# Round 19

Started 2026-12-17T18:57:56Z UTC. Go `3105bac`, Rust `77d11aa`: Bounded the frontier's pages waiting for each crawl.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 19,081 | 10,017 |
| Sites with articles | 1,086 | 683 |
| Sites live / dead | 6,782 / 1,887 | 11,691 / 2,653 |
| Domains where it got more | 906 | 525 |
| Sites only it got articles from | 780 | 452 |

Both decided 8,669 of 14,344 sites and agreed on 8,067.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 462 | 2 |
| dns | 663 | 1,320 |
| dns_fail | 96 | 154 |
| non_public | – | 3 |
| not_found | 64 | 123 |
| other | 28 | 60 |
| redirects | 8 | – |
| refused | 97 | 206 |
| server | 38 | 96 |
| timeout | 225 | 491 |
| tls | 208 | 198 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 178 | 300 |
| Accuracy | 0.927 | 0.870 |
| Dead sites found | 0.383 | 0.642 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 4,009 | 3,212 |
| CPU time (s) | 2,094.4 | 3,020.6 |
| Peak threads | 219 | 1,401 |

Machine load peaked at 118.5; least free memory 3,205 MB.

## Notes from the harness

*Iteration 19: 18:58-19:57 UTC, Go 3105bac, Rust 77d11aa*

Final: Go 19,081 articles from 1,086 sites, Rust 10,017 from 683. Go
probed 8,390 of 14,344 (back-pressure held it to one download for much
of the hour); Rust all. Go stages: extract 25 ms, save 157 ms, story
195 ms. Peak memory: Go 3,758 MB, Rust 3,154 MB.
At 17 minutes of iteration 19: Go 6,424 articles / 411 sites, Rust
7,470 / 615; Go had probed 3,468 sites. Back-pressure (1cf7883) had
held Go to one download (the CPU share at load 16-21 was 0.01), shared
by probes. The story stage waited 192 ms an article on the database
connection, behind saves that spent most of their time in entity
linking. Go for iteration 20: c586e94 (exact-name and surname rules
before the candidate context queries) and 8517028 (back-pressure holds
downloads to 8, then 2, and counts the story queue).
