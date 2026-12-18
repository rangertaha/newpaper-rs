# Round 16

Started 2026-12-17T15:57:10Z UTC. Go `b768014`, Rust `680998b`: Streamed a crawl's articles through a graph of parse and keep nodes.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 14,858 | 12,722 |
| Sites with articles | 621 | 948 |
| Sites live / dead | 11,160 / 3,184 | 10,555 / 3,789 |
| Domains where it got more | 481 | 723 |
| Sites only it got articles from | 334 | 644 |

Both decided 14,344 of 14,344 sites and agreed on 13,511.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 791 | 1,143 |
| dns | 1,184 | 1,324 |
| dns_fail | 154 | 153 |
| non_public | – | 3 |
| not_found | 105 | 120 |
| other | 39 | 43 |
| redirects | 10 | – |
| refused | 155 | 202 |
| server | 55 | 99 |
| timeout | 381 | 503 |
| tls | 311 | 199 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 300 |
| Accuracy | 0.920 | 0.880 |
| Dead sites found | 0.741 | 0.802 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 2,019 | 2,195 |
| CPU time (s) | 2,058.7 | 3,484.4 |
| Peak threads | 63 | 224 |

Machine load peaked at 42.0; least free memory 4,533 MB.

## Notes from the harness

*Iteration 16: 15:57-16:57 UTC, Go b768014, Rust 680998b*

Final (59 min): Go 14,858 articles from 621 sites, Rust 12,722 from 948
sites. At 51 minutes: Go 12,601 articles from 575 sites (761 fetches/min), Rust
10,833 from 823 sites (790 fetches/min); both decided all 14,344 sites.
Both more than 1.5x their best earlier hour (Go 8,014, Rust 8,738). The
machine ran at load 8-22; Go's governor held downloads at ~19 at once.
Go's stages: extract 27 ms, save 156 ms, story 151 ms an article, no
backlog at the end. Both tools' next limit is their one SQLite
connection (Go save 128-156 ms, Rust row save 190 ms p50).

Rust for iteration 17 (5ea8bd2): a short CPU share goes to the node with
the most work per replica (73e7bba); the crawl graph is parse -> enrich ->
store, with store writing up to 32 rows per transaction.

Go for iteration 17 (1ebd7c4): saves are batched, up to 32 articles per
transaction (newspaper_save_batch_articles).
