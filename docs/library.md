# Library

```toml
[dependencies]
newspaper = "0.1"
# extraction only, without SQLite and the service:
# newspaper = { version = "0.1", default-features = false }
```

API documentation: [docs.rs/newspaper](https://docs.rs/newspaper).

## Articles

```rust
use newspaper::{Article, Config};

fn main() -> newspaper::Result<()> {
    let mut a = Article::new("https://www.example.com/2024/05/01/story.html")?;
    a.download().parse()?;
    a.nlp()?;
    println!("{} by {:?} on {:?}", a.title, a.authors, a.publish_date);
    println!("{}", a.to_json()?);

    // A page you already have, in German:
    let config = Config::default().with_language("de")?;
    let mut b = Article::with_config("https://www.example.de/artikel.html", config)?;
    b.download_html("<html>...</html>");
    b.parse()?;
    Ok(())
}
```

`newspaper::fulltext(html, "en")` returns only the text, and
`newspaper::article(url, None)` downloads and parses in one call.

## News sites

```rust
let site = newspaper::build("https://www.example.com", newspaper::Config::default(), false, false, false)?;
println!("{:?} {:?}", site.category_urls(), site.feed_urls());
for url in site.article_urls() {
    println!("{url}");
}
```

## Learning

Give the configuration a profiles file to learn across runs, and feed
reviews back:

```rust
use newspaper::{Article, Config, Feedback, Profiles};

let mut config = Config::default();
config.profiles = Profiles::open("profiles.json")?;
let mut a = Article::with_config(url, config.clone())?;
a.download().parse()?;

let mut fb = Feedback { url: url.into(), source: "human:me".into(), is_article: Some(true), ..Default::default() };
fb.corrections.insert("title".into(), "The Right Title".into());
let report = a.learn(&fb)?;          // what was learned
config.profiles.save()?;
```

With the `db` feature, `newspaper::db::submit` also applies the review to
the stored article.

## Extending the pipeline

A step implements `Extractor` and goes into a `Pipeline`:

```rust
use std::sync::Arc;
use newspaper::{Article, Extractor, ParseState, Pipeline};

struct WordCount;

impl Extractor for WordCount {
    fn name(&self) -> &str {
        "word_count"
    }
    fn extract(&self, a: &mut Article, _s: &mut ParseState) -> newspaper::Result<()> {
        let n = a.text.split_whitespace().count();
        a.extra.insert("word_count".into(), n.into());
        Ok(())
    }
}

let mut p = Pipeline::default();
p.insert_after("text", Arc::new(WordCount));
article.set_pipeline(Arc::new(p));
```

`Pipeline` also has `insert_before`, `replace`, `remove` and `push`;
`names()` lists the steps.

## Your own downloads

Downloads go through a `Fetcher`. Set `config.fetcher` to add a cache, a
rate limit or a headless browser:

```rust
use std::sync::Arc;
use newspaper::{Config, FetchRequest, FetchResponse, Fetcher, HttpFetcher};

#[derive(Debug)]
struct Logged(HttpFetcher);

impl Fetcher for Logged {
    fn fetch(&self, req: &FetchRequest, config: &Config) -> newspaper::Result<FetchResponse> {
        eprintln!("GET {}", req.url);
        self.0.fetch(req, config)
    }
}

let mut config = Config::default();
config.fetcher = Some(Arc::new(Logged(HttpFetcher)));
```

## The service client

`newspaper::client::Client` talks to a newspaperd (feature `client`): by
gRPC to a server on this machine (`grpc://127.0.0.1:7171`), by HTTP/JSON
to a remote one (`http://newsbox.lan:8080`). It blocks; async programs can
use `client::AsyncClient`, the generated tonic client, with the messages
of `client::pb`.

```rust
use newspaper::client::{ArticleQuery, Client};
use newspaper::{Feedback, PageKind};

let c = Client::connect("grpc://127.0.0.1:7171")?;
c.add_source("https://www.example.com", false, 20)?;
c.crawl_now(None)?;

let q = ArticleQuery { text: "storm".into(), limit: 100, ..Default::default() };
for a in c.list_articles(&q)? {                  // without the text; a.words counts it
    println!("{} {} {}", a.id, a.words, a.title);
}
let a = c.get_article(1)?.expect("stored");     // with the text

let mut fb = Feedback { url: a.url.clone(), source: "human:me".into(), ..Default::default() };
fb.kind = Some(PageKind::Article);
fb.is_article = Some(true);
fb.corrections.insert("title".into(), "The Right Title".into());
let r = c.submit_review(&fb)?;                    // stored, applied, learned from
println!("changed {:?}, wrong {:?}", r.revisions, r.wrong_fields);
```

A `client::Pool` uses several servers as one. Its lists are merged, newest
first, and each article shows once even when several servers store it
(`client::dedupe_keys`: the URL without tracking parameters, or the site
and a long enough title):

```rust
use newspaper::client::{ArticleQuery, Pool};

let (file, _) = newspaper::config_file::ConfigFile::load(None)?;
let pool = Pool::new(&file.servers())?;
let (found, down) = pool.list_articles(&ArticleQuery::default(), 50);
for f in found {
    println!("{} on {} (+{})", f.article.title, pool.client(f.server).name(), f.also_on.len());
}
```

`daemon::serve_background` runs a daemon on a thread of its own in your
program, and stops it when dropped.

## Search providers

`newspaper::providers` finds news with search services: `GNews` (Google
News) and `CommandProvider` plugins, behind the `Provider` trait. Send what
they find to a server with `Client::add_leads`: it stores the articles and
crawls their sites.

```rust
use newspaper::providers::{self, GNews, Provider, Search};

let g = GNews::new(newspaper::Config::default());
let mut leads = g.search(&Search { query: "rate cut".into(), limit: 20, ..Default::default() })?;
for s in providers::sites(&leads) {
    println!("{} {} ({} articles)", s.site, s.publisher, s.articles);
}
g.resolve(&mut leads);                         // Google News links to the articles' own
client.add_leads(&leads, false)?;
```

## Watch rules

```rust
let watch = newspaper::watch::Watch::new(["climate"], [r"\bCVE-\d{4}-\d+\b"])?;
let rules: Vec<String> = watch.matches(&article);
profiles.learn_interest(&site, &article.url, "", !rules.is_empty());
```

## Storage

```rust
use newspaper::db::{Query, SqliteStore, Store};

let store = SqliteStore::open(newspaper::paths::database())?;
let id = store.save(&article)?;
for a in store.search(&Query { text: "storm".into(), ..Default::default() })? {
    println!("{} {}", a.id, a.title);
}
```

## Configuration files

```rust
use newspaper::config_file::ConfigFile;

let (file, _read) = ConfigFile::load(None)?;   // /etc and ~/.config
let mut config = newspaper::Config::default();
file.apply(&mut config)?;
```
