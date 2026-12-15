//! newspaperd: crawls news sites on a schedule and stores new articles.
//! Control it with `newspaper daemon`.

use std::path::PathBuf;
use std::time::Duration;

use clap::Parser;
use newspaper::config_file::ConfigFile;
use newspaper::daemon::{self, Daemon, Settings};
use newspaper::{Config, Profiles};

#[derive(Parser, Debug)]
#[command(
    name = "newspaperd",
    version,
    about = "Crawl news sites on a schedule and store new articles"
)]
struct Args {
    /// Read only this configuration file (default: /etc/newspaper/config.toml,
    /// then ~/.config/newspaper/config.toml). The service uses
    /// /etc/newspaper/newspaperd.toml.
    #[arg(short, long, env = "NEWSPAPER_CONFIG", value_name = "FILE")]
    config: Option<PathBuf>,

    /// Address of the gRPC interface, a loopback address: it has no
    /// authentication, so only clients on this machine may connect
    /// [default: 127.0.0.1:7171].
    #[arg(long, env = "NEWSPAPERD_LISTEN")]
    listen: Option<std::net::SocketAddr>,

    /// SQLite database of articles [default: DATA_DIR/articles.db].
    #[arg(long, env = "NEWSPAPER_DB")]
    db: Option<PathBuf>,

    /// File of the learned site profiles and classifier [default: DATA_DIR/profiles.json].
    #[arg(long, env = "NEWSPAPER_PROFILES")]
    profiles: Option<PathBuf>,

    /// File of the sources and their schedule [default: DATA_DIR/sources.json].
    #[arg(long, env = "NEWSPAPERD_STATE")]
    state: Option<PathBuf>,

    /// Minutes between crawls of a site without history [default: 60].
    #[arg(long)]
    interval: Option<u64>,

    /// Shortest wait between crawls of a site, in minutes [default: 10].
    #[arg(long)]
    min_interval: Option<u64>,

    /// Longest wait between crawls of a site, in minutes [default: 1440].
    #[arg(long)]
    max_interval: Option<u64>,

    /// Crawls running at once [default: 2].
    #[arg(long)]
    workers: Option<usize>,

    /// Most articles downloaded per crawl [default: 50].
    #[arg(long)]
    limit: Option<u32>,

    /// Seconds to wait for a response [default: 10].
    #[arg(long)]
    request_timeout: Option<u64>,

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
    let (file, loaded) = ConfigFile::load(a.config.as_deref())?;
    for f in &loaded {
        log::info!("read {}", f.display());
    }
    let fd = &file.daemon;
    let minutes = |m: u64| Duration::from_secs(m * 60);

    // Flags and environment, then the configuration file, then defaults.
    let mut s = Settings::default();
    s.db = a.db.clone().unwrap_or_else(|| file.database());
    s.state = a
        .state
        .clone()
        .or_else(|| fd.state.clone())
        .unwrap_or_else(newspaper::paths::daemon_state);
    s.interval = minutes(a.interval.or(fd.interval).unwrap_or(60));
    s.min_interval = minutes(a.min_interval.or(fd.min_interval).unwrap_or(10));
    s.max_interval =
        minutes(a.max_interval.or(fd.max_interval).unwrap_or(1440)).max(s.min_interval);
    s.workers = a.workers.or(fd.workers).unwrap_or(2).max(1);
    s.limit = a.limit.or(fd.limit).unwrap_or(50);
    let listen: std::net::SocketAddr = match a.listen {
        Some(l) => l,
        None => fd
            .listen
            .as_deref()
            .unwrap_or(daemon::DEFAULT_LISTEN)
            .parse()
            .map_err(|e| format!("bad listen address in the configuration: {e}"))?,
    };
    daemon::check_listen(&listen)?;

    let mut c = Config::default();
    // A crawler that runs unattended keeps to robots.txt unless told not to.
    c.honor_robots_txt = true;
    c.request_timeout = Duration::from_secs(10);
    file.apply(&mut c)?;
    if let Some(t) = a.request_timeout {
        c.request_timeout = Duration::from_secs(t);
    }
    if a.allow_private_hosts {
        c.allow_private_hosts = true;
    }
    if let Some(ua) = &a.user_agent {
        c.set_user_agent(ua);
    }
    let profiles_path = a.profiles.clone().unwrap_or_else(|| file.profiles());
    c.profiles = if file.learning_enabled() {
        Profiles::open(&profiles_path)?
    } else {
        Profiles::disabled()
    };
    log::info!(
        "database {}, sources {}, profiles {}, cache {}",
        s.db.display(),
        s.state.display(),
        profiles_path.display(),
        newspaper::paths::cache_dir().display()
    );
    let d = Daemon::new(s, c)?;
    for u in fd.sources.iter().flatten().chain(&a.sources) {
        d.ensure_source(u)?;
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async move {
        log::info!("listening on {listen}");
        daemon::serve(d, listen, shutdown()).await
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
