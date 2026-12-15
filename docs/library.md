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
