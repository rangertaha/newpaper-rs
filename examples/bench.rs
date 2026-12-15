//! Benchmarks and trains the engine on article extraction data sets.
//!
//!   bench eval  GT.json HTML_DIR [model.json|none] [out.json]
//!   bench train OUT.json GT.json HTML_DIR [GT.json HTML_DIR ...]
//!   bench cross GT_A HTML_A GT_B HTML_B   (train on A, test on B, and back)
use std::path::Path;
use std::sync::Arc;

use newspaper::Config;
use newspaper::blocks::{self, BlockModel};
use newspaper::eval::{self, Sample};
use newspaper::neural::TrainOptions;

fn config(model: Option<Arc<BlockModel>>) -> Config {
    let mut c = Config::new();
    c.fetch_images = false;
    c.memorize_articles = false;
    c.block_model = model;
    c
}

fn show(name: &str, r: &eval::Report) {
    println!(
        "{name:<34} n={:<4} BLEU={:.4} P={:.4} R={:.4} F1={:.4} acc={:.4} time={:.2}s",
        r.documents,
        r.bleu,
        r.corpus.precision,
        r.corpus.recall,
        r.corpus.f1,
        r.corpus.accuracy,
        r.seconds
    );
}

fn train(samples: &[Sample], opts: &TrainOptions, name: &str) -> BlockModel {
    use rayon::prelude::*;
    let c = config(None);
    let data: Vec<blocks::PageData> = samples
        .par_iter()
        .filter_map(|s| blocks::page_blocks(&s.url, &s.html, &c).map(|p| p.training_data(&s.text)))
        .collect();
    let n: usize = data.iter().map(|d| d.labels.len()).sum();
    eprintln!("training on {n} blocks from {} pages", data.len());
    let mut m = BlockModel::fit(&data, opts, name);
    if let Ok(r) = std::env::var("RATIO") {
        m.use_ratio = r.parse().unwrap();
    }
    m
}

fn opts() -> TrainOptions {
    let mut o = TrainOptions::default();
    if let Ok(v) = std::env::var("HIDDEN") {
        o.hidden = v.parse().unwrap();
    }
    if let Ok(v) = std::env::var("EPOCHS") {
        o.epochs = v.parse().unwrap();
    }
    if let Ok(v) = std::env::var("LR") {
        o.learning_rate = v.parse().unwrap();
    }
    if let Ok(v) = std::env::var("PW") {
        o.positive_weight = Some(v.parse().unwrap());
    }
    o
}

fn threshold(m: &mut BlockModel) {
    if let Ok(v) = std::env::var("THRESHOLD") {
        m.threshold = v.parse().unwrap();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args[0].as_str() {
        "eval" => {
            let s = eval::load_dataset(Path::new(&args[1]), Path::new(&args[2])).unwrap();
            let model = match args.get(3).map(String::as_str) {
                None | Some("shipped") => BlockModel::shipped(),
                Some("none") => None,
                Some(p) => Some(Arc::new(
                    BlockModel::from_json(&std::fs::read_to_string(p).unwrap()).unwrap(),
                )),
            };
            let r = eval::evaluate(&s, &config(model));
            show(&args[1], &r);
            for (id, url, f1) in &r.worst {
                println!("   {f1:.3} {id} {url}");
            }
            if let Some(out) = args.get(4) {
                let v = serde_json::json!({"texts": r.texts, "seconds": r.seconds});
                std::fs::write(out, v.to_string()).unwrap();
            }
        }
        "train" => {
            let mut samples = Vec::new();
            for pair in args[2..].chunks(2) {
                samples
                    .extend(eval::load_dataset(Path::new(&pair[0]), Path::new(&pair[1])).unwrap());
            }
            let mut m = train(&samples, &opts(), &format!("{} pages", samples.len()));
            threshold(&mut m);
            std::fs::write(&args[1], serde_json::to_string_pretty(&m).unwrap()).unwrap();
            eprintln!("wrote {}", args[1]);
        }
        "cross" => {
            let a = eval::load_dataset(Path::new(&args[1]), Path::new(&args[2])).unwrap();
            let b = eval::load_dataset(Path::new(&args[3]), Path::new(&args[4])).unwrap();
            for (train_set, test_set, label) in [(&a, &b, "A->B"), (&b, &a, "B->A")] {
                let base = eval::evaluate(test_set, &config(None));
                show(&format!("{label} heuristic"), &base);
                let mut m = train(train_set, &opts(), label);
                threshold(&mut m);
                let r = eval::evaluate(test_set, &config(Some(Arc::new(m))));
                show(&format!("{label} model (held out)"), &r);
            }
        }
        "kfold" => {
            // Grouped k-fold over all data sets: pages of a site are never in both train and test.
            let k: usize = std::env::var("FOLDS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(5);
            let mut sets = Vec::new();
            for pair in args[1..].chunks(2) {
                sets.push((
                    pair[0].clone(),
                    eval::load_dataset(Path::new(&pair[0]), Path::new(&pair[1])).unwrap(),
                ));
            }
            let all: Vec<&Sample> = sets.iter().flat_map(|(_, s)| s.iter()).collect();
            let c = config(None);
            use rayon::prelude::*;
            let pages: Vec<Option<blocks::PageBlocks>> = all
                .par_iter()
                .map(|s| blocks::page_blocks(&s.url, &s.html, &c))
                .collect();
            let heur: Vec<String> = all
                .par_iter()
                .map(|s| {
                    newspaper::article_with(&s.url, c.clone(), Some(&s.html))
                        .map(|a| a.text)
                        .unwrap_or_default()
                })
                .collect();
            let fold_of = |site: &str| {
                let h = site.bytes().fold(1469598103934665603u64, |h, b| {
                    (h ^ b as u64).wrapping_mul(1099511628211)
                });
                (h % k as u64) as usize
            };
            let o = opts();
            let stacked = std::env::var("STAGES").as_deref() != Ok("1");
            let data: Vec<Option<blocks::PageData>> = pages
                .iter()
                .zip(&all)
                .map(|(p, s)| p.as_ref().map(|p| p.training_data(&s.text)))
                .collect();
            let mut texts = vec![String::new(); all.len()];
            for f in 0..k {
                let train: Vec<blocks::PageData> = all
                    .iter()
                    .enumerate()
                    .filter(|(i, s)| fold_of(&s.site) != f && data[*i].is_some())
                    .map(|(i, _)| data[i].clone().unwrap())
                    .collect();
                let mut m = if stacked {
                    BlockModel::fit(&train, &o, "fold")
                } else {
                    let (mut xs, mut ys, mut ws) = (Vec::new(), Vec::new(), Vec::new());
                    for p in &train {
                        xs.extend(p.features.iter().cloned());
                        ys.extend(p.labels.iter().copied());
                        ws.extend(p.weights.iter().map(|w| w.max(1.0)));
                    }
                    BlockModel::train_weighted(&xs, &ys, Some(&ws), &o, "fold")
                };
                threshold(&mut m);
                for (i, s) in all.iter().enumerate() {
                    if fold_of(&s.site) != f {
                        continue;
                    }
                    let t = pages[i]
                        .as_ref()
                        .map(|p| m.extract_text(p))
                        .unwrap_or_default();
                    texts[i] = if std::env::var("RAW").is_ok() {
                        if t.is_empty() { heur[i].clone() } else { t }
                    } else {
                        m.choose(&heur[i], &t).unwrap_or_else(|| heur[i].clone())
                    };
                }
                eprintln!("fold {f} done");
            }
            if let Ok(dir) = std::env::var("DUMP") {
                let _ = std::fs::create_dir_all(&dir);
                let mut deltas: Vec<(f64, usize)> = all
                    .iter()
                    .enumerate()
                    .map(|(i, s)| {
                        (
                            eval::shingle_score(&s.text, &texts[i]).f1
                                - eval::shingle_score(&s.text, &heur[i]).f1,
                            i,
                        )
                    })
                    .collect();
                deltas.sort_by(|a, b| a.0.total_cmp(&b.0));
                for (d, i) in deltas.iter().take(12) {
                    println!("{d:+.3} {} {}", all[*i].id, all[*i].url);
                    let p = pages[*i].as_ref().unwrap();
                    let y = blocks::labels(&p.blocks, &all[*i].text);
                    let sel = texts[*i].clone();
                    let mut out = String::new();
                    for (j, b) in p.blocks.iter().enumerate() {
                        let picked = sel.contains(&b.text);
                        let inh = heur[*i].contains(b.text.trim());
                        out.push_str(&format!(
                            "{}{}{} [{}] {}\n",
                            if y[j] > 0.5 { "T" } else { "." },
                            if picked { "M" } else { "." },
                            if inh { "H" } else { "." },
                            b.tag,
                            b.text.chars().take(120).collect::<String>()
                        ));
                    }
                    std::fs::write(format!("{dir}/{}.txt", all[*i].id), out).unwrap();
                }
            }
            let mut at = 0;
            for (name, s) in &sets {
                let n = s.len();
                show(
                    &format!("{name} heuristic"),
                    &eval::score(s, heur[at..at + n].to_vec(), 0.0),
                );
                let r = eval::score(s, texts[at..at + n].to_vec(), 0.0);
                show(&format!("{name} model (k-fold)"), &r);
                let wc = |t: &str| t.split_whitespace().count() as f64;
                let best: Vec<String> = (at..at + n)
                    .map(|i| {
                        let e = &all[i].text;
                        if eval::shingle_score(e, &texts[i]).f1
                            > eval::shingle_score(e, &heur[i]).f1
                        {
                            texts[i].clone()
                        } else {
                            heur[i].clone()
                        }
                    })
                    .collect();
                show(
                    &format!("{name} best-of-two (upper bound)"),
                    &eval::score(s, best, 0.0),
                );
                for r in [0.3, 0.5, 0.7] {
                    let g: Vec<String> = (at..at + n)
                        .map(|i| {
                            if wc(&heur[i]) < r * wc(&texts[i]) {
                                texts[i].clone()
                            } else {
                                heur[i].clone()
                            }
                        })
                        .collect();
                    show(&format!("{name} gate r={r}"), &eval::score(s, g, 0.0));
                }
                at += n;
            }
        }
        "oracle" => {
            // Upper bound of block selection: keep exactly the blocks labelled as article.
            let s = eval::load_dataset(Path::new(&args[1]), Path::new(&args[2])).unwrap();
            let c = config(None);
            let texts: Vec<String> = s
                .iter()
                .map(|x| {
                    let Some(p) = blocks::page_blocks(&x.url, &x.html, &c) else {
                        return String::new();
                    };
                    let y = blocks::labels(&p.blocks, &x.text);
                    p.blocks
                        .iter()
                        .zip(&y)
                        .filter(|(_, y)| **y > 0.5)
                        .map(|(b, _)| b.text.as_str())
                        .collect::<Vec<_>>()
                        .join("\n\n")
                })
                .collect();
            let r = eval::score(&s, texts, 0.0);
            show("oracle", &r);
            for (id, url, f1) in &r.worst {
                println!("   {f1:.3} {id} {url}");
            }
        }
        _ => eprintln!("unknown command"),
    }
}
