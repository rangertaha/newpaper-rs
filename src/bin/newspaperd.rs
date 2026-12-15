//! newspaperd: crawls news sites on a schedule and stores new articles.
//! Control it with `newspaper daemon`.

use std::path::PathBuf;
use std::time::Duration;

use clap::Parser;
use newspaper::daemon::{self, Daemon, Settings};
use newspaper::{Config, Profiles};

#[derive(Parser, Debug)]
#[command(
    name = "newspaperd",
    version,
    about = "Crawl news sites on a schedule and store new articles"
)]
struct Args {
    /// Address of the gRPC control interface.
    #[arg(long, env = "NEWSPAPERD_LISTEN", default_value = daemon::DEFAULT_LISTEN)]
    listen: std::net::SocketAddr,

    /// SQLite database of articles.
    #[arg(long, env = "NEWSPAPER_DB")]
    db: Option<PathBuf>,

    /// File of the learned site profiles and classifier.
    #[arg(long, env = "NEWSPAPER_PROFILES")]
    profiles: Option<PathBuf>,

    /// File of the sources and their schedule.
    #[arg(long, env = "NEWSPAPERD_STATE")]
    state: Option<PathBuf>,

    /// Minutes between crawls of a site without history.
    #[arg(long, default_value_t = 60)]
    interval: u64,

    /// Shortest wait between crawls of a site, in minutes.
    #[arg(long, default_value_t = 10)]
    min_interval: u64,

    /// Longest wait between crawls of a site, in minutes.
    #[arg(long, default_value_t = 1440)]
    max_interval: u64,

    /// Crawls running at once.
    #[arg(long, default_value_t = 2)]
    workers: usize,

    /// Most articles downloaded per crawl.
    #[arg(long, default_value_t = 50)]
    limit: u32,

    /// Seconds to wait for a response.
    #[arg(long, default_value_t = 10)]
    request_timeout: u64,

    /// User-Agent header.
    #[arg(long)]
    user_agent: Option<String>,

    /// Allow crawling hosts on private networks (localhost, 10.x...).
    #[arg(long)]
    allow_private_hosts: bool,

    /// A site to crawl, added to the saved ones. Can be given more than once.
    #[arg(long = "source", value_name = "URL")]
    sources: Vec<String>,

    /// Print a man page and exit.
    #[arg(long, hide = true)]
    man: bool,
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    if let Err(e) = run(Args::parse()) {
        log::error!("{e}");
        std::process::exit(1);
    }
}

fn run(a: Args) -> Result<(), Box<dyn std::error::Error>> {
    if a.man {
        use clap::CommandFactory;
        clap_mangen::Man::new(Args::command()).render(&mut std::io::stdout())?;
        return Ok(());
    }
    let mut s = Settings::default();
    if let Some(db) = a.db {
        s.state = db.with_file_name("sources.json");
        s.db = db;
    }
    if let Some(st) = a.state {
        s.state = st;
    }
    s.interval = Duration::from_secs(a.interval * 60);
    s.min_interval = Duration::from_secs(a.min_interval * 60);
    s.max_interval = Duration::from_secs(a.max_interval.max(a.min_interval) * 60);
    s.workers = a.workers;
    s.limit = a.limit;

    let profiles_path = a
        .profiles
        .unwrap_or_else(|| s.db.with_file_name("profiles.json"));
    let mut c = Config::default();
    c.profiles = Profiles::open(&profiles_path)?;
    c.request_timeout = Duration::from_secs(a.request_timeout);
    c.allow_private_hosts = a.allow_private_hosts;
    if let Some(ua) = &a.user_agent {
        c.set_user_agent(ua);
    }
    log::info!(
        "database {}, sources {}, profiles {}",
        s.db.display(),
        s.state.display(),
        profiles_path.display()
    );
    let d = Daemon::new(s, c)?;
    for u in &a.sources {
        d.add_source(u, false, 0)?;
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async move {
        log::info!("listening on {}", a.listen);
        daemon::serve(d, a.listen, shutdown()).await
    })?;
    log::info!("stopped");
    Ok(())
}

async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
