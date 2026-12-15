# Benchmark

Text extraction is scored like newspaper4k's evaluation: shingle precision,
recall and F1 of each page's text against the expected text, and corpus
BLEU, on two public data sets:

- the [ScrapingHub article extraction benchmark](https://github.com/scrapinghub/article-extraction-benchmark), 181 pages
- newspaper4k's [article extraction dataset](https://github.com/AndyTheFactory/article-extraction-dataset) (NAEB), 424 pages

| | ScrapingHub F1 | BLEU | NAEB F1 | BLEU |
|---|---|---|---|---|
| newspaper4k (Python) | 0.936 | 0.951 | 0.903 | 0.869 |
| newspaper, heuristic only | 0.946 | 0.953 | 0.900 | 0.867 |
| newspaper, with the block model | **0.948** | 0.942 | **0.918** | 0.860 |

The block model rows are held out: 5-fold cross-validation over both data
sets, grouped by site, so no page is scored by a model trained on its
site. The shipped model is trained on all pages, so scoring it on them
would overstate it. The 70% rule for choosing the model's text was picked
among three values on the same data.

Picking the better of the heuristic's and the model's text for every page
would reach 0.966 and 0.934: a better per-page choice is where the next
gain is.

On one thread on the same machine, newspaper takes 9.7 s for ScrapingHub
and 32.4 s for NAEB, against 23.5 s and 91.4 s for newspaper4k.

## Running it

```console
$ make bench     # downloads the data sets into target/datasets, scores k-fold
$ make train     # retrains resources/model/blocks.json on both
```

`examples/bench.rs` has more: `eval` scores one model, `cross` trains on
one data set and scores the other, `oracle` scores a perfect block choice.
