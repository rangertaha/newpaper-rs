# Round 20

Started 2026-12-17T19:58:12Z UTC. Go `8517028`, Rust `1b4bc3e`: Gave parsing and enriching at least half the cores.

## Collection

|  | Go | Rust |
|---|---|---|
| Articles | 30,600 | 9,611 |
| Sites with articles | 2,178 | 637 |
| Sites live / dead | 3,108 / 950 | 11,721 / 2,623 |
| Domains where it got more | 1,746 | 339 |
| Sites only it got articles from | 1,504 | 183 |

Both decided 4,058 of 14,344 sites and agreed on 3,736.

Why sites were judged dead:

| cause | Go | Rust |
|---|---|---|
| blocked | 233 | 2 |
| dns | 314 | 1,321 |
| dns_fail | 47 | 153 |
| non_public | – | 3 |
| not_found | 28 | 122 |
| other | 12 | 45 |
| redirects | 5 | – |
| refused | 43 | 208 |
| server | 21 | 99 |
| timeout | 84 | 480 |
| tls | 165 | 190 |

## Liveness against the neutral probe

|  | Go | Rust |
|---|---|---|
| Sites decided (of 300) | 56 | 300 |
| Accuracy | 0.875 | 0.877 |
| Dead sites found | 0.148 | 0.617 |

## Article quality

40 random articles per tool, fetched again and compared with trafilatura.

|  | Go | Rust |
|---|---|---|
| title | 0.995 | 0.912 |
| body | 0.879 | 0.924 |
| start | 0.811 | 0.897 |
| end | 0.703 | 0.821 |
| authors | 0.829 | 0.782 |
| date | 0.919 | 0.846 |
| junk_per_article | 0.162 | 0.154 |

## Resources

|  | Go | Rust |
|---|---|---|
| Peak memory (MB) | 2,929 | 3,396 |
| CPU time (s) | 2,758.7 | 2,990.2 |
| Peak threads | 86 | 1,336 |

Machine load peaked at 68.9; least free memory 3,075 MB.

## Notes from the harness

*Iteration 20: 19:58-20:57 UTC, Go 8517028, Rust 1b4bc3e*

Final: Go 30,600 articles from 2,178 sites (best so far), Rust 9,611
from 637. Go probed only 538 sites (back-pressure held probes inside
the frontier's cap of 8; fixed for 21 by 416b7a3), Rust all 14,344.
Go stages: extract 17 ms, save 89 ms (was 157), story 113 ms (was 195),
from the rules-first entity linking. Peak memory: Go 2,823 MB, Rust
3,266 MB.

Article quality check (validate.py, new this iteration): 40 random
articles per tool, each page fetched fresh and compared with trafilatura.
Start/end count as right when the tool's first/last 8 words fall within
the reference's first/last 60 (the reference keeps headlines and share
bars). At 20:02 (seed 2):

| tool | checked | title | body F1 | starts right | ends right | authors | date | junk lines/article |
|---|---|---|---|---|---|---|---|---|
| go | 38 | 1.00 | 0.94 | 0.87 | 0.82 | 0.83 | 0.95 | 0.03 |
| rs | 39 | 0.90 | 0.95 | 0.87 | 0.82 | 0.85 | 0.90 | 0.23 |

Read by hand: Go kept other stories' headlines after AP and Gray TV
articles (all-link paragraphs, some between paragraphs), a region menu
before 20 Minutes articles, and a dateline with the headline before an
Al-Quds one. Rust saved two section pages (ainsworthnews.com/index.php/news,
a 26sep.net ebook page) and leaves more junk lines. Go for iteration 21:
f9433e7 (drops all-link headlines, leading menus and headline tails;
labelled-page body F1 0.957 -> 0.958, precision 0.967 -> 0.972).
quality.sh now runs the check at :48 every hour.

Quality at 20:48 (iteration 20, Go 8517028 without the body fixes):
| tool | checked | title | body F1 | starts right | ends right | authors | date | junk lines/article |
|---|---|---|---|---|---|---|---|---|
| go | 37 | 0.99 | 0.88 | 0.81 | 0.70 | 0.83 | 0.92 | 0.16 |
| rs | 39 | 0.91 | 0.92 | 0.90 | 0.82 | 0.78 | 0.85 | 0.15 |
Read by hand: the reference was wrong on delfi.lt (it took the legal
notice); Go kept login/paywall prompts and a reCAPTCHA notice, related
headlines at the end (daytondailynews), and missed most of a long
code-heavy css-tricks guide. Go for iteration 21: 4bd4358, which adds
to f9433e7 (body edges), 416b7a3 (probes beside the frontier) and
f45cb74 (read pool): account, paywall and reCAPTCHA lines dropped.
