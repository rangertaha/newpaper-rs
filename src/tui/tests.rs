use std::sync::Arc;

use ctm_app::testing::{draw, press, type_text, until};
use newspaper::config_file::ServerEntry;
use newspaper::daemon::Daemon;
use newspaper::db::Store;
use ratatui::crossterm::event::KeyCode;

use super::App;

const W: u16 = 140;
const H: u16 = 36;

const CNN: &str = "After storm";
const WIRED: &str = "Intensified Israeli";

/// A daemon storing two articles, served on a free loopback port for the
/// rest of the test run: its URL and itself.
fn stored_daemon() -> (String, Arc<Daemon>) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "np-tui-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let settings = newspaper::daemon::Settings {
        db: dir.join("a.db"),
        state: dir.join("sources.json"),
        ..Default::default()
    };
    let mut c = newspaper::Config::default();
    c.profiles = newspaper::Profiles::new();
    c.fetch_images = false;
    let d = Daemon::new(settings, c.clone()).unwrap();
    for (url, file) in [
        (
            "https://edition.cnn.com/2013/11/27/travel/weather-thanksgiving/index.html",
            "cnn_article.html",
        ),
        (
            "https://www.wired.com/2016/01/the-best-tech-of-the-year/",
            "wired_001.html",
        ),
    ] {
        let html = std::fs::read_to_string(format!(
            "{}/tests/data/html/{file}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let mut a = newspaper::Article::with_config(url, c.clone()).unwrap();
        a.download_html(&html);
        a.parse().unwrap();
        Store::save(d.store.as_ref(), &a).unwrap();
    }
    let server = newspaper::daemon::serve_background(
        Arc::clone(&d),
        newspaper::daemon::Listen {
            grpc: "127.0.0.1:0".parse().unwrap(),
            http: None,
        },
    )
    .unwrap();
    let url = server.url();
    // Served until the tests end.
    std::mem::forget(server);
    (url, d)
}

/// The interface on a served daemon, `page` rows a page, its marks kept
/// in memory.
fn app(page: u64) -> (App, Arc<Daemon>) {
    let (url, d) = stored_daemon();
    let servers = vec![ServerEntry {
        name: "test".into(),
        url,
    }];
    let a = App::build(servers, Some(0), "human:test".into(), page, None).unwrap();
    (a, d)
}

fn screen(a: &mut App) -> String {
    draw(a, W, H)
}

fn wait(a: &mut App, ready: impl Fn(&str) -> bool) -> String {
    until(a, |a| draw(a, W, H), ready)
}

#[test]
fn tabs_and_their_lists() {
    let (mut a, _d) = app(super::PAGE);
    let s = wait(&mut a, |s| s.contains(CNN));
    for tab in ["NEWS", "ENTITIES", "TOPICS", "KEYWORDS", "SOURCES", "STATS"] {
        assert!(s.contains(tab), "tab {tab}:\n{s}");
    }
    for heading in ["Title", "Author", "Published", "Modified", "Read"] {
        assert!(s.contains(heading), "column {heading}:\n{s}");
    }
    assert!(s.contains(WIRED), "{s}");
    // Tab goes on to ENTITIES, its search above the table.
    press(&mut a, &[KeyCode::Tab]);
    let s = wait(&mut a, |s| s.contains("Search:"));
    assert!(s.contains("Mentions"), "{s}");
    // 5 jumps to SOURCES, 6 to STATS, 1 back to NEWS.
    type_text(&mut a, "5");
    let s = wait(&mut a, |s| s.contains("Failures"));
    assert!(s.contains("Last error"), "{s}");
    type_text(&mut a, "6");
    let s = wait(&mut a, |s| s.contains("version"));
    assert!(s.contains("articles"), "{s}");
    type_text(&mut a, "1");
    wait(&mut a, |s| s.contains(CNN) && s.contains("Published"));
}

#[test]
fn the_reading_pane_slides_in_and_out() {
    let (mut a, _d) = app(super::PAGE);
    wait(&mut a, |s| s.contains(CNN));
    // j to the first row, Enter: the pane slides in over the table.
    press(&mut a, &[KeyCode::Char('j'), KeyCode::Enter]);
    let s = wait(&mut a, |s| s.contains("h close"));
    assert!(
        s.contains("ARTICLE") && s.contains("ENTITIES") && s.contains("TOPICS"),
        "{s}"
    );
    // Read: the row says so.
    press(&mut a, &[KeyCode::Esc]);
    let s = wait(&mut a, |s| !s.contains("h close"));
    assert!(s.contains('✓'), "marked read:\n{s}");
    // h closes it too.
    press(&mut a, &[KeyCode::Enter]);
    wait(&mut a, |s| s.contains("h close"));
    type_text(&mut a, "h");
    wait(&mut a, |s| !s.contains("h close"));
}

#[test]
fn row_actions_archive_and_delete() {
    let (mut a, d) = app(super::PAGE);
    wait(&mut a, |s| s.contains(CNN) && s.contains(WIRED));
    let before = Store::stats(d.store.as_ref()).unwrap().articles;
    // The first row's actions: archive.
    type_text(&mut a, "j");
    type_text(&mut a, "a");
    let s = screen(&mut a);
    assert!(s.contains("archive") && s.contains("delete"), "{s}");
    type_text(&mut a, "x");
    let s = wait(&mut a, |s| s.contains("archived"));
    let left = ["cnn.com", "wired.com"]
        .iter()
        .filter(|t| s.contains(**t))
        .count();
    assert_eq!(left, 1, "one row archived:\n{s}");
    // Kept by the server, only hidden here.
    assert_eq!(Store::stats(d.store.as_ref()).unwrap().articles, before);
    // :archived lists it again.
    type_text(&mut a, ":archived");
    press(&mut a, &[KeyCode::Enter]);
    wait(&mut a, |s| s.contains(CNN) && s.contains(WIRED));
    // Delete takes it off the server.
    type_text(&mut a, "ja");
    type_text(&mut a, "d");
    wait(&mut a, |s| s.contains("deleted"));
    assert_eq!(Store::stats(d.store.as_ref()).unwrap().articles, before - 1);
}

#[test]
fn news_loads_page_after_page() {
    // A page of one row: the second comes as the cursor nears the end.
    let (mut a, _d) = app(1);
    let s = wait(&mut a, |s| s.contains(CNN) && s.contains(WIRED));
    assert!(s.contains("2"), "{s}");
    type_text(&mut a, "jj");
    let s = screen(&mut a);
    assert!(s.contains(CNN) && s.contains(WIRED), "{s}");
}

#[test]
fn keywords_are_added_and_removed() {
    let (mut a, d) = app(super::PAGE);
    wait(&mut a, |s| s.contains(CNN));
    type_text(&mut a, "4");
    wait(&mut a, |s| s.contains("to watch"));
    type_text(&mut a, ":add keyword turkey");
    press(&mut a, &[KeyCode::Enter]);
    let s = wait(&mut a, |s| s.contains("turkey"));
    assert!(s.contains("keyword"), "{s}");
    assert_eq!(d.store.interests().unwrap().len(), 1);
    type_text(&mut a, "jad");
    wait(&mut a, |s| s.contains("stopped watching"));
    assert!(d.store.interests().unwrap().is_empty());
}
