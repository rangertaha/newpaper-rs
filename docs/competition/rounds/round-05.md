# Round 5

Started 2026-12-17T02:57:39Z UTC. Go `ce57747`, Rust `abf1f0b`: Retrain the body model on growth, on one thread.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 6,247 | 4,848 |
| Sites with articles | 369 | 322 |
| Sites live / dead | 8,871 / 5,473 | 9,877 / 4,467 |
| Domains where it got more | 291 | 238 |
| Sites only it got articles from | 233 | 191 |

Both decided 14,344 of 14,344 sites and agreed on 11,876.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 820 | 995 |
| dns | 1,044 | 258 |
| dns_fail | 2,273 | – |
| non_public | – | 1,660 |
| not_found | 95 | 118 |
| other | 162 | 50 |
| redirects | 9 | – |
| refused | 135 | 200 |
| server | 50 | 121 |
| timeout | 373 | 651 |
| tls | 515 | 415 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 300 | 300 |
| Accuracy | 0.793 | 0.893 |
| Dead sites found | 0.852 | 0.852 |

## Entities

|  | Go | Rust |
|---|---|---|
| Entities | 59,306 | 50,185 |
| Per article | 17.4 | 19.6 |
| Articles with entities | 100% | 98% |
| With an author | 81% | 77% |
| With a publisher | 92% | 73% |
| Mentions linked to Wikidata | 0.2% | 0.3% |
| Duplicate share | – | – |
| Junk in the top 200 | 10 | 2 |

| type | Go | Rust |
|---|---|---|
| EVENT | 793 | 582 |
| LOCATION | 4,901 | 1,826 |
| MISC | 10,271 | 9,268 |
| ORG | 6,950 | 6,506 |
| PERSON | 36,391 | 32,007 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 1,611 | 2,612 |
| CPU time (s) | 2,197.3 | 1,932.5 |
| Peak threads | 43 | 481 |

Machine load peaked at 16.4; least free memory 6,748 MB.

## Notes from the harness

*Iteration 5: 02:57-03:56 UTC, Go ce57747, Rust abf1f0b*

Go's continuous probe loop decided all 14,344 sites in about 10 minutes
(iteration 4: 12,715 in the whole hour); Rust also decided all of them.
At 19 minutes Go had 8,868 live / 5,476 dead and 2,979 articles from 204
sites; Rust 9,877 / 4,467 and 2,074 from 160. Go's burst of lookups
broke the router's resolver: compare.py now splits dns (no such name)
from dns_fail (the resolver timed out or failed), and Go's dead verdicts
include 2,273 dns_fail against 1,044 dns. Rust found the same failure
hidden under its "non_public" label (a failed lookup in its private-host
guard). Both ship the same fix for iteration 6: one cached resolver with
an AIMD window of lookups in flight (4..256), a retry after a resolver
failure, and http after a failed TLS handshake (Go ed55781 + 6c2377c,
with matching newspaper_dns_* metrics on both sides).

Rule agreed 04:25 UTC (both tools): builds scored in the live run ship only
models that name no site. Go: the body model (only if tools/evalbody scores
it no worse on held-out labelled pages) and the general link model
(learn.GeneralLinkFeatures). Rust: the body model (no worse than shipped
minus 0.005 on ScrapingHub+NAEB) and its page-feature article classifier.
Per-site state from the 14,344 sites (Go's per-site link model, Rust's
site profiles and URL-pattern yields) never ships in a competition build.
