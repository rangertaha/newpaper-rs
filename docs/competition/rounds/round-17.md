# Round 17

Started 2026-12-17T16:57:44Z UTC. Go `1ebd7c4`, Rust `5ea8bd2`: Stored a crawl's articles in batches, one transaction each.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 14,167 | 13,322 |
| Sites with articles | 603 | 1,007 |
| Sites live / dead | 11,196 / 3,148 | 10,506 / 3,838 |
| Domains where it got more | 434 | 812 |
| Sites only it got articles from | 322 | 729 |

Both decided 14,344 of 14,344 sites and agreed on 13,438.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 749 | 1,162 |
| dns | 1,182 | 1,327 |
| dns_fail | 154 | 154 |
| non_public | – | 3 |
| not_found | 104 | 121 |
| other | 40 | 38 |
| redirects | 10 | – |
| refused | 162 | 216 |
| server | 57 | 104 |
| timeout | 378 | 509 |
| tls | 312 | 204 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 300 |
| Accuracy | 0.923 | 0.917 |
| Dead sites found | 0.753 | 0.827 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 2,286 | 2,556 |
| CPU time (s) | 1,908.5 | 3,650.8 |
| Peak threads | 52 | 219 |

Machine load peaked at 132.9; least free memory 7,361 MB.

## Notes from the harness

*Iteration 17: 16:57-17:57 UTC, Go 1ebd7c4, Rust 5ea8bd2*

Final: Go 14,167 articles from 603 sites, Rust 13,322 from 1,007 sites;
both decided all 14,344. Go saves in batches (mean 3 an article run);
Rust leads breadth by 400 sites.

Iteration 16 compare (compare.py): Go leads on articles (14,618 vs
12,369), feeds tracked (14,282 vs 2,954) and probe accuracy (276 vs 264);
Rust leads on sites with articles (921 vs 621) and domains won (723 vs
481). Rust's next work: its 352 extra "blocked" sites and feed discovery.
Go's: breadth, i.e. why 300 more sites yield articles to Rust.

Go for iteration 18 (2fa8184): 613 of the 644 sites only Rust got
articles from were live to Go but never crawled, and Go checked about
320 of its 14,282 feeds in the hour. Feed rounds now check up to 500 due
feeds and save up to 1,000 articles (were 20 and 100), and 64 sources
are crawled at once (was 16).
Then feda912: the governor keeps a CPU share (the stages after a
download) and a network share that follows memory only (downloads,
probes, feed checks, sites at once). At 16 minutes of iteration 17, at
machine load 15-22, the single CPU-driven share had cut Go to 17
downloads and 8 probes: 5,309 sites probed to Rust's 14,344, 3,804
articles to 5,595. Iteration 18 runs feda912.
Rust for iteration 18 (59f0c71, on 384cfd1): entity co-occurrence counted in SQL over a candidate's latest 200 articles (entity writes were 500 ms an article in iteration 17), and a full enrichment queue leaves articles unenriched (daemon_enrich_deferred_total). 384cfd1: fetchers 16 -> 128 and crawl workers
8 -> 64 by default (in iteration 16 Rust had at most 16 downloads in
flight and never crawled dailymail.com or ctvnews.ca); a 401/403/429
answer now marks a site "blocked", not an error, so compare.py's error
class for those sites is empty on both sides (487 sites were dead to
Rust but live to Go in iteration 16 for this reason).
