//! Scores the port on newspaper4k's test fixtures: shingle F1 of the text
//! and exact title, against the outputs newspaper4k recorded.
use newspaper::{Config, eval};

fn main() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let mut names: Vec<String> = std::fs::read_dir(dir.join("metadata"))
        .unwrap()
        .filter_map(|e| {
            e.ok()?
                .file_name()
                .into_string()
                .ok()?
                .strip_suffix(".json")
                .map(str::to_string)
        })
        .collect();
    names.sort();
    let mut scores = Vec::new();
    for n in names {
        let Ok(html) = std::fs::read(dir.join(format!("html/{n}.html"))) else {
            continue;
        };
        let html = newspaper::network::decode_html(&html, None);
        let meta: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join(format!("metadata/{n}.json"))).unwrap())
                .unwrap();
        let expected =
            std::fs::read_to_string(dir.join(format!("txt/{n}.txt"))).unwrap_or_default();
        let mut c = Config::new();
        c.fetch_images = false;
        let lang = meta["language"].as_str().unwrap_or("en");
        let _ = c.set_language(lang);
        let a = newspaper::article_with(
            meta["url"]
                .as_str()
                .unwrap_or("http://example.com/article.html"),
            c,
            Some(&html),
        )
        .unwrap();
        let s = eval::shingle_score(&expected, &a.text);
        let title_ok = a.title == meta["title"].as_str().unwrap_or("");
        let authors_ok = serde_json::to_value(&a.authors).unwrap() == meta["authors"];
        let date = a.publish_date.map(|d| d.to_iso());
        let date_ok = date.as_deref() == meta["publish_date"].as_str();
        println!(
            "{n:<22} f1={:.3} p={:.3} r={:.3} title={} authors={} date={} ({:?} vs {})",
            s.f1, s.precision, s.recall, title_ok, authors_ok, date_ok, date, meta["publish_date"]
        );
        if !title_ok {
            println!("    title: {:?} vs {}", a.title, meta["title"]);
        }
        if !authors_ok {
            println!("    authors: {:?} vs {}", a.authors, meta["authors"]);
        }
        scores.push(s);
    }
    let c = eval::corpus_shingle(&scores);
    println!(
        "corpus: p={:.4} r={:.4} f1={:.4}",
        c.precision, c.recall, c.f1
    );
}
