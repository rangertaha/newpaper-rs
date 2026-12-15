# How it learns

## The pipeline

An article goes through these steps. Each is timed and counted
(`newspaper stats --prometheus`, `newspaper daemon metrics`).

1. **fetch**: HTTP with a timeout learned from the site's response times,
   a browser User-Agent for sites that refused the default, robots.txt.
2. **site_rules**: elements removed by the site's cleaning rules.
3. **title, authors, metadata, publish_date**: newspaper4k's extractors,
   or CSS selectors learned from corrections.
4. **body**: newspaper4k's gravity scoring, helped by where the body was
   found on earlier pages of the site.
5. **images, videos**: image downloads are skipped on sites where the meta
   image always turns out to be the top image.
6. **body_model**: the block model (below).
7. **field_rules**: patterns the site's cleaning rules strip from the title,
   description, text and authors.
8. **classify**: how likely the page is an article.

## Site profiles

Everything learned is kept per site (registered domain) in the profiles
file:

| stage | what is kept | what it changes |
|---|---|---|
| fetch | response times, errors, refusals | timeouts, User-Agent |
| site traversal | articles found per category page and feed | which are read first, and a second level of sections |
| URL filtering | URL shapes that were and were not articles | URLs not worth downloading are skipped |
| body | where the body was | a hint for the next pages |
| images | whether the meta image won | image downloads |
| scheduling | new articles per crawl | the service's interval |
| fields | selectors, accuracy of each field | extraction of the field |
| cleaning | elements to remove, patterns to strip | the page and fields |

`newspaper stats SITE` shows a site's profile; `newspaper forget SITE`
clears it.

## Reviews

A review, from `newspaper feedback`, MCP's `submit_review` or the library,
says whether a page is an article and what its fields should be. It:

- trains the article classifier on the page's features;
- records the URL shape as an article or not for the site;
- for each correction, records whether the field was right and, when it
  was wrong, finds the element holding the right value and keeps its CSS
  selector for the site;
- keeps given selectors and cleaning rules (they are checked first: a bad
  selector or regex is refused);
- updates the stored article, recording each changed field as a revision
  with who made it, and marks it reviewed or rejected.

The page is re-parsed from the HTML stored with the article, so a review
needs no new download.

## The article classifier

A logistic regression over the page's word, sentence and paragraph counts,
link density, `og:type` and JSON-LD article markup, publish date, authors,
title length, URL shape and the site's URL history. Each article gets an
`article_score` and the reasons that moved it most. Reviews train it
online.

## The block model

The page is cut into text blocks. A small neural network scores each block
from its own features (text, links, tags, classes, position, the heuristic's
choice); a second network rescores each block from the first's scores of
its neighbours, its parent and its look-alikes. Its text replaces the
heuristic's when the heuristic found less than 70% as many words: the
heuristic is more precise, the model misses less.

The shipped model (`resources/model/blocks.json`) is trained by
backpropagation on two public data sets; `make train` retrains it. See the
[benchmark](benchmark.md).
