//! The news server (`newspaperd`, `rnews server`): crawls news sites on a
//! schedule, stores new articles, sends desktop notifications, and serves
//! gRPC to clients on this machine and HTTP/JSON to remote ones.

use std::path::PathBuf;
use std::time::Duration;

use crate::config_file::ConfigFile;
use crate::daemon::{self, Daemon, Settings};
use crate::{Config, Profiles};
use clap::Parser;

#[derive(Parser, Debug)]
#[command(
    name = "newspaperd",
    version,
    about = "Crawl news sites on a schedule and store new articles"
)]
pub struct Args {
    /// Configuration file, written from a template if missing [default:
    /// newspaperd.toml in the configuration directory: /etc/newspaper for
    /// the system service, ~/.config/newspaper for a user].
    #[arg(short, long, env = "NEWSPAPERD_CONFIG", value_name = "FILE")]
    config: Option<PathBuf>,

    /// Address of the gRPC API for clients on this machine, a loopback
    /// address [default: 127.0.0.1:7171].
    #[arg(
        long = "grpc",
        alias = "listen",
        env = "NEWSPAPERD_LISTEN",
        value_name = "ADDR"
    )]
    listen: Option<std::net::SocketAddr>,

    /// Address of the HTTP/JSON API for remote clients, e.g. 0.0.0.0:8080
    /// [default: none]. It has no authentication: anyone who reaches it can
    /// use it.
    #[arg(
        long = "http",
        alias = "public",
        env = "NEWSPAPERD_PUBLIC",
        value_name = "ADDR"
    )]
    public: Option<std::net::SocketAddr>,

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

    /// User-Agent: "random" (a browser's, one per site; the default),
    /// "named" (rnews/VERSION), or the string to send.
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

/// Runs the server from command-line arguments (the first is the program
/// name), logging at info unless RUST_LOG says otherwise, and exits the
/// process on error.
/// Keeps glibc to two malloc arenas, unless `MALLOC_ARENA_MAX` says
/// otherwise. glibc gives each busy thread its own (up to 8 per core),
/// and with a hundred download threads their freed pages stay with the
/// process: the server grew past 3 GB holding about 100 MB of data.
fn limit_malloc_arenas() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if std::env::var_os("MALLOC_ARENA_MAX").is_none() {
        const M_ARENA_MAX: libc::c_int = -8;
        // SAFETY: mallopt only changes a malloc setting; called before
        // the server starts its threads.
        unsafe {
            libc::mallopt(M_ARENA_MAX, 2);
        }
    }
}

/// The service's log filter when RUST_LOG is not set.
const QUIET_LOG: &str = "info,html5ever=error,sqlx::pool::acquire=error";

pub fn main_from<I, T>(args: I)
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    // Without RUST_LOG: html5ever's notes on odd markup, and sqlx's note
    // on every wait for the one connection (20,000 an hour under load),
    // only when they are errors. The waits show in the store and enrich
    // timers on /metrics.
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(QUIET_LOG))
        .try_init();
    limit_malloc_arenas();
    if let Err(e) = run(crate::help::parse::<Args, _, _>(args)) {
        log::error!("{e}");
        std::process::exit(1);
    }
}

/// Runs the server until SIGTERM or Ctrl-C.
pub fn run(a: Args) -> Result<(), Box<dyn std::error::Error>> {
    if a.man {
        use clap::CommandFactory;
        clap_mangen::Man::new(Args::command()).render(&mut std::io::stdout())?;
        return Ok(());
    }
    let (file, path, created) = ConfigFile::load_daemon(a.config.as_deref())?;
    if created {
        log::info!("wrote {} from the template", path.display());
    }
    log::info!("configuration {}", path.display());
    let fd = &file.daemon;
    let minutes = |m: u64| Duration::from_secs(m * 60);

    // Flags and environment, then the configuration file, then defaults.
    let mut s = Settings::default();
    s.db = a.db.clone().unwrap_or_else(|| file.database());
    s.state = a
        .state
        .clone()
        .or_else(|| fd.state.clone())
        .unwrap_or_else(crate::paths::daemon_state);
    s.interval = minutes(a.interval.or(fd.interval).unwrap_or(60));
    s.min_interval = minutes(a.min_interval.or(fd.min_interval).unwrap_or(10));
    s.max_interval =
        minutes(a.max_interval.or(fd.max_interval).unwrap_or(1440)).max(s.min_interval);
    s.workers = a
        .workers
        .or(fd.workers)
        .unwrap_or(crate::daemon::Settings::default().workers)
        .max(1);
    s.fetchers = fd
        .fetchers
        .unwrap_or(crate::daemon::Settings::default().fetchers);
    // Three months by default; 0 keeps articles for ever.
    s.article_ttl = Some(fd.article_ttl_days.unwrap_or(90))
        .filter(|&d| d > 0)
        .map(|d| Duration::from_secs(d * 86400));
    s.profile_lookups = fd.profile_lookups_per_hour.unwrap_or(120).min(3600) as u32;
    s.down_retry_max = Duration::from_secs(fd.down_retry_max_hours.unwrap_or(24).max(1) * 3600);
    s.limit = a.limit.or(fd.limit).unwrap_or(50);
    s.feeds.min = minutes(fd.feed_min_interval.unwrap_or(5).max(1));
    s.feeds.max = minutes(fd.feed_max_interval.unwrap_or(360)).max(s.feeds.min);
    s.feeds.start = minutes(fd.feed_interval.unwrap_or(10)).clamp(s.feeds.min, s.feeds.max);
    s.notify = crate::notify::Notifier::from_config(&file.notifications);
    let ld = &file.load;
    s.load = crate::load::Limits {
        min_free_memory_mb: ld.min_free_memory_mb.unwrap_or(0),
        max_load_per_core: ld.max_load_per_core.unwrap_or(1.5),
        max_scale: ld.max_scale.unwrap_or(4.0).clamp(1.0, 16.0),
    };
    let tr = &file.tracing;
    crate::spans::install(crate::spans::TraceSettings {
        sample: tr.sample.unwrap_or(0.01),
        file: Some(
            tr.file
                .clone()
                .unwrap_or_else(|| crate::paths::logs_dir().join("spans.jsonl")),
        ),
        endpoint: tr.endpoint.clone().filter(|e| !e.is_empty()),
    });
    s.watch = crate::watch::Watch::new(
        file.watch.keywords.iter().flatten(),
        file.watch.patterns.iter().flatten(),
    )?;
    if !s.watch.is_empty() {
        log::info!("watching for {}", s.watch.rules().join(", "));
    }
    if file.stories.enabled == Some(true) {
        let every = Duration::from_secs(60 * file.stories.interval.unwrap_or(30).max(1));
        let mut opts = file.stories.options();
        opts.watch = s.watch.clone();
        s.stories = Some((opts, every));
        log::info!("writing stories every {}m", every.as_secs() / 60);
    }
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
    let public: Option<std::net::SocketAddr> = match a.public {
        Some(p) => Some(p),
        None => fd
            .public
            .as_deref()
            .filter(|p| !p.trim().is_empty())
            .map(|p| p.parse())
            .transpose()
            .map_err(|e| format!("bad public address in the configuration: {e}"))?,
    };

    let mut c = Config::default();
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
        crate::paths::cache_dir().display()
    );
    // Articles' texts are kept in the cache, the database keeps metadata.
    crate::textcache::enable(crate::textcache::dir_for(&s.db));
    let d = Daemon::new(s, c)?;
    if file.learning_enabled() {
        let l = std::sync::Arc::new(crate::learn::Learner::new(
            crate::learn::Learner::default_dir(),
        ));
        log::info!("learning the body model in {}", l.dir().display());
        d.set_learner(l);
    }
    for u in fd.sources.iter().flatten().chain(&a.sources) {
        d.ensure_source(u)?;
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let metrics = daemon::metrics_address(file.metrics.listen.as_deref().unwrap_or(""), public)?;
    rt.block_on(async move {
        if let Some(m) = metrics {
            let l = tokio::net::TcpListener::bind(m).await?;
            log::info!("metrics on http://{m}/metrics");
            tokio::spawn(async move {
                if let Err(e) = axum::serve(l, daemon::metrics_router()).await {
                    log::warn!("metrics: {e}");
                }
            });
        }
        log::info!("gRPC API on grpc://{listen}");
        if let Some(p) = public {
            log::info!("HTTP/JSON API on http://{p}");
        }
        daemon::serve(
            d,
            daemon::Listen {
                grpc: listen,
                http: public,
            },
            shutdown(),
        )
        .await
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
