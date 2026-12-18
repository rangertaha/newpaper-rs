//! The `rnews` command line tool.

use std::collections::BTreeMap;
use std::io::{BufRead, Read, Write};
use std::path::PathBuf;
use std::time::Duration;

use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use newspaper::article::ARTICLE_JSON_FIELDS;
use newspaper::{Article, Config, Feedback, PageKind, Profiles, Source};
use serde_json::Value;

#[cfg(feature = "tui")]
mod tui;

#[derive(Parser, Debug)]
#[command(
    name = "rnews",
    version,
    about = "Download news articles and extract their title, authors, date, text, images, keywords and summary"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,

    #[command(flatten)]
    article: ArticleArgs,

    #[command(flatten)]
    global: Global,

    /// Print a man page and exit.
    #[arg(long, hide = true)]
    man: bool,

    /// Print shell completions and exit.
    #[arg(long, hide = true, value_name = "SHELL")]
    completions: Option<clap_complete::Shell>,
}

#[derive(Args, Debug, Clone)]
struct Global {
    /// Read only this configuration file (default: /etc/newspaper/config.toml,
    /// then ~/.config/newspaper/config.toml).
    #[arg(long, global = true, env = "NEWSPAPER_CONFIG", value_name = "FILE")]
    config: Option<PathBuf>,

    /// File of the learned site profiles and article classifier.
    #[arg(long, global = true, env = "NEWSPAPER_PROFILES", value_name = "FILE")]
    profiles: Option<PathBuf>,

    /// Do not learn from this run or use what was learned.
    #[arg(long, global = true)]
    no_learn: bool,

    /// SQLite database of articles.
    #[cfg(feature = "db")]
    #[arg(long, global = true, env = "NEWSPAPER_DB", value_name = "FILE")]
    db: Option<PathBuf>,

    /// Server to use: a name of `[[servers]]` in the configuration, or a URL
    /// [default: the first server of the configuration].
    #[cfg(feature = "client")]
    #[arg(long, global = true, env = "NEWSPAPER_SERVER", value_name = "NAME|URL")]
    server: Option<String>,

    /// More logging (-v info, -vv debug).
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    verbose: u8,
}

#[derive(Args, Debug, Clone, Default)]
struct ArticleArgs {
    /// Article URL. Can be given more than once.
    #[arg(short = 'u', long = "url", value_name = "URL")]
    urls: Vec<String>,

    /// File with one article URL per line.
    #[arg(long = "urls-from-file", visible_alias = "uf", value_name = "FILE")]
    urls_from_file: Option<PathBuf>,

    /// Read article URLs from standard input, one per line.
    #[arg(long = "urls-from-stdin", visible_alias = "us")]
    urls_from_stdin: bool,

    /// Parse this HTML file instead of downloading (use with one --url).
    #[arg(long = "html-from-file", visible_alias = "hf", value_name = "FILE")]
    html_from_file: Option<PathBuf>,

    #[command(flatten)]
    opts: ParseOpts,

    /// Output format.
    #[arg(long = "output-format", visible_alias = "of", value_enum, default_value_t = Format::Json)]
    output_format: Format,

    /// Write the output to this file instead of standard output.
    #[arg(short = 'o', long = "output-file", value_name = "FILE")]
    output_file: Option<PathBuf>,

    /// Store the parsed articles in the database.
    #[cfg(feature = "db")]
    #[arg(long)]
    save: bool,
}

#[derive(Args, Debug, Clone)]
struct ParseOpts {
    /// Language code (en, de, zh...). Detected from the page when not given.
    #[arg(short = 'l', long)]
    language: Option<String>,

    /// XPath-like selector of a "read more" link to follow (kept for compatibility).
    #[arg(long = "read-more-link")]
    read_more_link: Option<String>,

    /// User-Agent: "random" (a browser's, one per site; the default),
    /// "named" (rnews/VERSION), or the string to send.
    #[arg(long = "browser-user-agent", visible_alias = "ua")]
    user_agent: Option<String>,

    /// Proxy URL, e.g. http://host:3128.
    #[arg(long)]
    proxy: Option<String>,

    /// Seconds to wait for a response [default: 7].
    #[arg(long = "request-timeout", value_name = "SECONDS")]
    request_timeout: Option<u64>,

    /// Cookies: `name=value; name2=value2`.
    #[arg(long)]
    cookies: Option<String>,

    /// Do not verify TLS certificates.
    #[arg(long = "skip-ssl-verify")]
    skip_ssl_verify: bool,

    /// Most keywords to extract [default: 10].
    #[arg(long = "max-nr-keywords", value_name = "N")]
    max_keywords: Option<usize>,

    /// Do not download images (the default; kept for compatibility).
    #[arg(long = "skip-fetch-images", conflicts_with = "fetch_images")]
    skip_fetch_images: bool,

    /// Download candidate images to choose the top image by size.
    #[arg(long = "fetch-images")]
    fetch_images: bool,

    /// Follow `<meta http-equiv="refresh">` redirects.
    #[arg(long = "follow-meta-refresh")]
    follow_meta_refresh: bool,

    /// Skip keywords and summary.
    #[arg(long = "skip-nlp")]
    skip_nlp: bool,

    /// Ignore robots.txt's rules (the default; it is still read for the
    /// site's sitemaps and sections).
    #[arg(long = "ignore-robots", conflicts_with = "honor_robots")]
    ignore_robots: bool,

    /// Obey robots.txt's rules.
    #[arg(long = "honor-robots")]
    honor_robots: bool,
}

impl Default for ParseOpts {
    fn default() -> Self {
        OptsOnly::parse_from(["rnews"]).opts
    }
}

#[derive(Parser, Debug)]
struct OptsOnly {
    #[command(flatten)]
    opts: ParseOpts,
}

#[derive(ValueEnum, Debug, Clone, Copy, Default, PartialEq)]
enum Format {
    #[default]
    Json,
    Csv,
    Text,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Crawl a news site's home page, categories and feeds for articles.
    Source(SourceArgs),
    /// IPTC Media Topics of an article, a site, or an address (-u).
    #[cfg(feature = "db")]
    Topics(InsightArgs),
    /// Named entities of an article, a site, or an address (-u): people,
    /// organizations, places and events, with the authors and the
    /// publisher marked.
    #[cfg(feature = "db")]
    #[command(visible_aliases = ["entity", "e"])]
    Entities(InsightArgs),
    /// Look up stored articles.
    #[cfg(feature = "db")]
    #[command(subcommand)]
    Db(DbCmd),
    /// Articles waiting for review, the least certain first.
    #[cfg(feature = "db")]
    Review {
        #[arg(short = 'n', long, default_value_t = 10)]
        limit: u64,
        #[arg(long, value_enum, default_value_t = Format::Json)]
        format: Format,
    },
    /// Run the news server (newspaperd): crawl sites on a schedule, store
    /// articles, serve clients. `rnews server --help` lists its options.
    #[cfg(feature = "daemon")]
    #[command(disable_help_flag = true)]
    Server {
        /// The server's options, as newspaperd takes them.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<std::ffi::OsString>,
    },
    /// Browse news, entities, topics, watches, sources and stats
    #[cfg(feature = "tui")]
    Tui {
        /// Who reviews (kept for scripts: reviews go through `rnews feedback`).
        #[arg(long, default_value = "human:tui")]
        source: String,
    },
    /// Tell the engine whether a page is an article and correct its fields.
    Feedback(FeedbackArgs),
    /// Show what was learned and the metrics of this process.
    Stats {
        /// Only this site.
        site: Option<String>,
        /// Prometheus text format.
        #[arg(long)]
        prometheus: bool,
    },
    /// Forget what was learned (about one site, or everything).
    Forget { site: Option<String> },
    /// How well the stored data is extracted: articles (fields filled and
    /// sane), URLs (the share of links downloaded that were articles),
    /// named entities (found in their articles' text) and topics (agreeing
    /// with the URL's section). Measured on the database (--db).
    #[cfg(feature = "db")]
    Quality {
        #[arg(long)]
        json: bool,
    },
    /// Serve the Model Context Protocol on standard input and output, for AI agents.
    Mcp,
    /// Have the server crawl a news site on a schedule (same as `daemon
    /// add`): `rnews add example.com --every 2h`.
    #[cfg(feature = "client")]
    Add(AddArgs),
    /// The server's sites: list, add, import a list, reject (mark invalid),
    /// approve, pause, resume, crawl, remove.
    #[cfg(feature = "client")]
    Sources {
        #[command(subcommand)]
        cmd: SourcesCmd,
    },
    /// Control newspaperd, the crawling daemon.
    #[cfg(feature = "client")]
    Daemon {
        #[command(subcommand)]
        cmd: DaemonCmd,
    },
    /// Settings of the server that can change while it runs: list them,
    /// or `set KEY VALUE` / `reset KEY`. Its configuration file gives the
    /// defaults; a change is kept by the server until reset.
    #[cfg(feature = "client")]
    Settings {
        #[command(subcommand)]
        cmd: Option<SettingCmd>,
        #[arg(long)]
        json: bool,
    },
    /// What the server watches for: keywords, regexes, IPTC Media Topics
    /// and named entities. Matching links are downloaded first, matching
    /// articles steer the crawl, and matching stories are notified.
    #[cfg(feature = "client")]
    #[command(visible_alias = "watches")]
    Interests {
        #[command(subcommand)]
        cmd: Option<InterestCmd>,
        #[arg(long)]
        json: bool,
    },
    /// The servers of the configuration, and whether they answer.
    #[cfg(feature = "client")]
    Servers {
        #[arg(long)]
        json: bool,
    },
    /// Configuration files and where data is kept.
    #[command(subcommand)]
    Config(ConfigCmd),
    /// The body model learned from crawled pages: status, training, reset.
    #[command(subcommand)]
    Model(ModelCmd),
    /// List the supported languages.
    Languages,
    /// Home pages of popular news sites.
    Popular,
    /// Known news sites (14,000+ domains): by country or name, or whether
    /// a URL is on one. --add sends their home pages to the server
    /// (--server) as sources to crawl.
    Sites {
        /// Only domains containing this text, or a URL to look up.
        text: Option<String>,
        /// Only this country's sites (ISO code, e.g. us, gb, de).
        #[arg(long)]
        country: Option<String>,
        /// Most sites listed (0 for all).
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Add the listed sites to the server as sources to crawl.
        #[cfg(feature = "client")]
        #[arg(long)]
        add: bool,
        #[arg(long)]
        json: bool,
    },
    /// Trending search terms.
    Hot,
}

#[derive(Args, Debug)]
struct SourceArgs {
    /// The site's home page.
    url: String,
    /// Only look at the home page, not categories and feeds.
    #[arg(long)]
    only_homepage: bool,
    /// Only keep articles under the URL's path.
    #[arg(long)]
    only_in_path: bool,
    /// Only list the URLs found, do not download the articles.
    #[arg(long)]
    dry_run: bool,
    /// Most articles to download.
    #[arg(short = 'n', long, default_value_t = 50)]
    limit: usize,
    /// Do not skip articles seen in earlier runs.
    #[arg(long)]
    no_memo: bool,
    #[command(flatten)]
    opts: ParseOpts,
    #[arg(long = "output-format", visible_alias = "of", value_enum, default_value_t = Format::Json)]
    output_format: Format,
    #[arg(short = 'o', long = "output-file")]
    output_file: Option<PathBuf>,
    /// Store the articles in the database.
    #[cfg(feature = "db")]
    #[arg(long)]
    save: bool,
}

#[derive(Args, Debug)]
struct InsightArgs {
    /// An article's URL; a site (a domain, or a home or section page's
    /// URL); or an IPv4/IPv6 address, with or without a port.
    #[arg(short = 'u', long = "url", value_name = "TARGET")]
    url: String,
    /// Most articles read from a site.
    #[arg(short = 'n', long, default_value_t = 20)]
    limit: usize,
    /// Most section pages crawled.
    #[arg(long, value_name = "N")]
    max_categories: Option<usize>,
    /// Only the home page's links.
    #[arg(long)]
    only_homepage: bool,
    /// Only articles under the URL's path.
    #[arg(long)]
    only_in_path: bool,
    /// Leave out the site's feeds and news sitemaps.
    #[arg(long)]
    no_feeds: bool,
    /// Read articles seen before too (always so here).
    #[arg(long)]
    no_memo: bool,
    /// Only articles published within this long: 36h, 7d, 2w.
    #[arg(long, value_name = "DURATION")]
    max_age: Option<String>,
    /// Only articles published on or after this day (YYYY-MM-DD).
    #[arg(long, value_name = "DATE")]
    since: Option<String>,
    /// Only articles published on or before this day (YYYY-MM-DD).
    #[arg(long, value_name = "DATE")]
    until: Option<String>,
    /// How many to show [default: 5 topics, 20 entities].
    #[arg(short = 'k', long)]
    top: Option<usize>,
    /// Entities of one type: person, org, place (location), event, misc.
    #[arg(long = "type", value_name = "TYPE")]
    entity_type: Option<String>,
    /// Entities typed by the local Ollama chat model (`[stories] chat_model`).
    #[arg(long)]
    llm: bool,
    /// text (pretty) or json.
    #[arg(long = "output-format", visible_alias = "of", default_value = "text")]
    output_format: String,
    /// The same as --of json.
    #[arg(long)]
    json: bool,
    #[command(flatten)]
    opts: ParseOpts,
}

#[derive(Args, Debug)]
struct FeedbackArgs {
    /// The page's URL.
    url: Option<String>,
    /// It is a news article.
    #[arg(long, conflicts_with = "not_article")]
    article: bool,
    /// It is not a news article.
    #[arg(long)]
    not_article: bool,
    /// What the page is: article, listing, video, gallery, paywall, error, advertisement, other.
    #[arg(long)]
    kind: Option<String>,
    /// Right value of a field: `title=...`, `authors=A, B`, `publish_date=...`, `text=@file`.
    #[arg(short = 'c', long = "correct", value_name = "FIELD=VALUE")]
    corrections: Vec<String>,
    /// CSS selector of a field on this site: `title=h1.headline`.
    #[arg(short = 's', long = "selector", value_name = "FIELD=CSS")]
    selectors: Vec<String>,
    /// Elements to remove on this whole site (CSS selector).
    #[arg(long = "remove", value_name = "CSS")]
    remove_selectors: Vec<String>,
    /// Text to strip from a field on this whole site: `title= \| Example News$` (regex).
    #[arg(long = "strip", value_name = "FIELD=REGEX")]
    strip_patterns: Vec<String>,
    /// Quality of the extraction, 1 to 5.
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=5))]
    rating: Option<u8>,
    #[arg(long, default_value = "")]
    note: String,
    /// Who gives it.
    #[arg(long, default_value = "human:cli")]
    source: String,
    /// Read the whole feedback as JSON from this file (`-` for standard input).
    #[arg(long, value_name = "FILE")]
    json: Option<String>,
}

#[derive(Subcommand, Debug)]
enum ModelCmd {
    /// Labelled pages kept, the model in use and the last training runs.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Train now on the labelled pages kept; the new model is used only if
    /// it extracts better on the pages of sites it was not trained on.
    Train {
        #[arg(long)]
        json: bool,
    },
    /// Go back to the shipped model (the labelled pages are kept).
    Reset,
    /// A page's text blocks with the model's scores and choice, to review
    /// or label it.
    Blocks {
        /// The page's URL.
        url: String,
        /// Read the page from this file instead of downloading it.
        #[arg(long)]
        html: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Keep the stored articles whose page carries its own text as
    /// labelled pages.
    #[cfg(feature = "db")]
    Import {
        /// Article database (default: the configured one).
        #[arg(long)]
        db: Option<PathBuf>,
        /// JSON lines of `{"url": ..., "text": ...}`: the article text of
        /// stored pages, as a reviewer gave it. Without it, pages whose
        /// structured data carries their text are kept.
        #[arg(long)]
        labels: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
enum ConfigCmd {
    /// The configuration files read and the data and cache directories.
    Path,
    /// The settings from the configuration files, as TOML.
    Show,
    /// Write a commented configuration file to fill in.
    Init {
        /// Where to write it (default: ~/.config/newspaper/config.toml, or
        /// newspaperd.toml with --daemon).
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Replace an existing file.
        #[arg(long)]
        force: bool,
        /// Write newspaperd's template instead of the client's.
        #[arg(long)]
        daemon: bool,
    },
}

#[cfg(feature = "client")]
#[derive(Subcommand, Debug)]
enum SourcesCmd {
    /// The server's sites and their schedules.
    List {
        /// Also rejected sites.
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// Crawl a news site on a schedule.
    Add(AddArgs),
    /// Add the sites of a file: a CSV with a `domain` or `url` column
    /// (and `title`, `country`, `enabled`), or one domain or URL a line,
    /// `#` starting a comment. `-` reads standard input.
    Import {
        file: String,
        /// Crawl them; otherwise they are added paused, to approve later.
        #[arg(long)]
        approve: bool,
        /// Also rows with enabled=false.
        #[arg(long)]
        all: bool,
        /// Only this country's (ISO code, e.g. GB).
        #[arg(long)]
        country: Option<String>,
    },
    /// Mark sites invalid: never crawled, and never added again (by
    /// imports or articles sent) until approved.
    Reject {
        #[arg(required = true)]
        urls: Vec<String>,
        /// Why, kept with the site.
        #[arg(long, default_value = "")]
        reason: String,
        /// Delete their stored articles too.
        #[arg(long)]
        purge: bool,
    },
    /// Crawl sites again: undo a rejection, or start one imported paused.
    Approve {
        #[arg(required = true)]
        urls: Vec<String>,
    },
    /// Forget sites (they can be added again; see `reject`).
    Remove {
        #[arg(required = true)]
        urls: Vec<String>,
    },
    /// Pause scheduled crawls of a site, or of all sites.
    Pause { url: Option<String> },
    /// Resume scheduled crawls of a site, or of all sites.
    Resume { url: Option<String> },
    /// Crawl a site (or all sites) now.
    Crawl { url: Option<String> },
}

#[cfg(feature = "client")]
#[derive(clap::Args, Debug)]
struct AddArgs {
    /// The site's address or domain, e.g. example.com (https is assumed).
    url: String,
    /// Only the home page, not its sections and feeds.
    #[arg(long)]
    only_homepage: bool,
    /// Most articles per crawl (0: the server's default).
    #[arg(short = 'n', long, default_value_t = 0)]
    limit: u32,
    /// Time between crawls: 30m, 2h, 1d, 1h30m (default: the server's
    /// interval). It adapts to how much the site publishes.
    #[arg(short = 'e', long, value_parser = newspaper::client::parse_minutes)]
    every: Option<u32>,
    /// Crawl exactly every --every instead of adapting.
    #[arg(long, requires = "every")]
    fixed: bool,
}

#[cfg(feature = "client")]
#[derive(Subcommand, Debug)]
enum DaemonCmd {
    /// The daemon and its sources.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Add a site to crawl.
    /// Crawl a news site on a schedule, or change the schedule of one the
    /// server has: `rnews daemon add example.com --every 2h`.
    Add(AddArgs),
    /// Stop crawling a site.
    Remove { url: String },
    /// Crawl a site (or all sites) now.
    Crawl { url: Option<String> },
    /// Pause scheduled crawls of a site, or of all sites.
    Pause { url: Option<String> },
    /// Resume scheduled crawls of a site, or of all sites.
    Resume { url: Option<String> },
    /// The daemon's metrics.
    Metrics {
        #[arg(long)]
        prometheus: bool,
    },
    /// Feeds the daemon reads (RSS, Atom, JSON Feed, news sitemaps), each
    /// on its own schedule; it finds them while crawling.
    Feeds {
        /// Only this site's (example.com).
        site: Option<String>,
        /// Also those no longer read.
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// Read a feed on its own schedule from now on.
    AddFeed { url: String },
    /// Stop reading a feed.
    RemoveFeed { url: String },
}

#[cfg(feature = "db")]
#[derive(Subcommand, Debug)]
enum DbCmd {
    /// Newest articles.
    List {
        #[arg(long)]
        site: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        /// pending, reviewed or rejected.
        #[arg(long)]
        status: Option<String>,
        /// Articles naming this person, organization, place or event
        /// ("Jane Doe", or "PERSON:Jane Doe" for one type).
        #[arg(long)]
        entity: Option<String>,
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: u64,
        #[arg(long, default_value_t = 0)]
        offset: u64,
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
    },
    /// Articles containing all the words.
    Search {
        words: Vec<String>,
        #[arg(long)]
        site: Option<String>,
        /// Only articles naming this entity.
        #[arg(long)]
        entity: Option<String>,
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: u64,
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
    },
    /// One article, by id or URL.
    Get {
        id_or_url: String,
        #[arg(long, value_enum, default_value_t = Format::Json)]
        format: Format,
    },
    /// Changes made to an article by reviews.
    Revisions { id_or_url: String },
    /// Delete an article.
    Delete { id_or_url: String },
    /// Recent crawls.
    Crawls {
        #[arg(long)]
        site: Option<String>,
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: u64,
    },
    /// Counts.
    Stats,
    /// Downloads and stores a site's articles of past dates, found in its
    /// archive sitemaps (and the Wayback Machine's index with `[backfill]
    /// wayback = true`). Progress is saved: --resume ID goes on.
    Backfill {
        /// The site, as a home page or domain (example.com).
        site: Option<String>,
        /// First day (YYYY-MM-DD).
        #[arg(long)]
        from: Option<chrono::NaiveDate>,
        /// Day after the last (YYYY-MM-DD); default: today.
        #[arg(long)]
        to: Option<chrono::NaiveDate>,
        /// Only find the URLs; download nothing.
        #[arg(long)]
        dry_run: bool,
        /// Go on with this job.
        #[arg(long, conflicts_with_all = ["site", "from", "to"])]
        resume: Option<i64>,
    },
    /// Named entities (people, organizations, places, events) named by the
    /// most articles. See their articles with `db list --entity NAME`.
    Entities {
        /// PERSON, ORG, LOCATION or MISC.
        #[arg(long = "type")]
        entity_type: Option<String>,
        #[arg(short = 'n', long, default_value_t = 30)]
        limit: u64,
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
    },
    /// Entities associated with one: named with it more often than chance,
    /// or (--role author) the writers covering it.
    Related {
        /// The entity's id (see `db entities --format json`).
        id: i64,
        #[arg(long)]
        role: Option<String>,
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: usize,
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
    },
    /// Backfill jobs, the newest first.
    Backfills {
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: u64,
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
    },
    /// AI-written stories, the newest first.
    Stories {
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: u64,
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
    },
    /// Give stored articles their entities (authors and publisher
    /// included) and topics again, as newly stored ones get them.
    Enrich {
        /// Most articles [default: all].
        #[arg(short = 'n', long)]
        limit: Option<usize>,
        /// Also those already enriched.
        #[arg(long)]
        all: bool,
    },
    /// IPTC Media Topics: an article's, or how many articles each has.
    Topics {
        /// An article id; without it, the topics with the most articles.
        id: Option<i64>,
        #[arg(short = 'n', long, default_value_t = 30)]
        limit: usize,
    },
    /// One story with its sources.
    Story {
        id: i64,
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
    },
    /// Embed new articles, group those about the same thing and have a
    /// local model (Ollama) write a story of each group. Slow on a CPU: run
    /// it when the machine is idle.
    /// Embeds new articles, groups those about the same thing and has a
    /// local Ollama write their stories. Settings: `[stories]` and
    /// `[watch]` of newspaperd's config file.
    MakeStories {
        /// Only embed and show the groups; write nothing.
        #[arg(long)]
        dry_run: bool,
    },
}

fn main() {
    // Exit quietly when the reader of our output goes away (`| head`).
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    // `rnews server ...` is newspaperd, with its own options and logging.
    #[cfg(feature = "daemon")]
    {
        let mut args = std::env::args_os();
        let _ = args.next();
        if args.next().is_some_and(|a| a == "server") {
            newspaper::server::main_from(
                std::iter::once(std::ffi::OsString::from("rnews server")).chain(args),
            );
            return;
        }
    }
    let cli: Cli = newspaper::help::parse(std::env::args_os());
    let level = match cli.global.verbose {
        0 => "warn",
        1 => "info",
        _ => "debug",
    };
    let filter = format!("{level},html5ever=error,sqlx::pool::acquire=error");
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(filter)).init();
    if let Err(e) = run(cli) {
        eprintln!("rnews: {e}");
        std::process::exit(1);
    }
}

type Res<T> = Result<T, Box<dyn std::error::Error>>;

fn run(cli: Cli) -> Res<()> {
    if cli.man {
        clap_mangen::Man::new(Cli::command()).render(&mut std::io::stdout())?;
        return Ok(());
    }
    if let Some(shell) = cli.completions {
        clap_complete::generate(shell, &mut Cli::command(), "rnews", &mut std::io::stdout());
        return Ok(());
    }
    let g = &cli.global;
    let (file_cfg, loaded, created) =
        newspaper::config_file::ConfigFile::load_client(g.config.as_deref())?;
    if let Some(p) = created {
        eprintln!(
            "rnews: wrote {} (first run); edit it to add servers",
            p.display()
        );
    }
    for f in &loaded {
        log::info!("read {}", f.display());
    }
    let _ = FILE.set(file_cfg);
    let profiles = open_profiles(g)?;
    if cli.command.is_some() && article_args_given(&cli.article) {
        return Err(
            "article options (-u, --urls-from-file, -o...) cannot be used with a subcommand".into(),
        );
    }
    let result = match cli.command {
        None => articles(&cli.article, g, &profiles),
        Some(Cmd::Source(a)) => source(&a, g, &profiles),
        #[cfg(feature = "db")]
        Some(Cmd::Topics(a)) => insight_cmd(&a, g, &profiles, false),
        #[cfg(feature = "db")]
        Some(Cmd::Entities(a)) => insight_cmd(&a, g, &profiles, true),
        // Run from main() before the command line is parsed.
        #[cfg(feature = "daemon")]
        Some(Cmd::Server { .. }) => Ok(()),
        #[cfg(feature = "db")]
        Some(Cmd::Db(c)) => db_cmd(c, g),
        #[cfg(feature = "db")]
        Some(Cmd::Review { limit, format }) => {
            let s = store(g)?;
            print_stored(&newspaper::db::Store::review_queue(&s, limit)?, format)
        }
        #[cfg(feature = "tui")]
        Some(Cmd::Tui { source }) => {
            // All servers as one list, unless --server names one.
            let mut servers = file().servers();
            let start = match g.server.as_deref() {
                None => None,
                Some(w) => {
                    let chosen = file().server(Some(w))?;
                    Some(match servers.iter().position(|s| *s == chosen) {
                        Some(i) => i,
                        None => {
                            servers.insert(0, chosen);
                            0
                        }
                    })
                }
            };
            tui::run(servers, start, source)
        }
        Some(Cmd::Feedback(a)) => feedback(&a, g, &profiles),
        #[cfg(feature = "db")]
        Some(Cmd::Quality { json }) => {
            use newspaper::db::Store;
            let r = store(g)?.quality()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                print!("{}", newspaper::quality::text(&r));
            }
            Ok(())
        }
        Some(Cmd::Stats { site, prometheus }) => {
            stats(site.as_deref(), prometheus, &profiles);
            Ok(())
        }
        Some(Cmd::Forget { site }) => {
            profiles.clear(site.as_deref());
            Ok(())
        }
        Some(Cmd::Mcp) => mcp(g, &profiles),
        #[cfg(feature = "client")]
        Some(Cmd::Daemon { cmd }) => daemon_cmd(&client(g)?, cmd),
        #[cfg(feature = "client")]
        Some(Cmd::Sources { cmd }) => sources_cmd(&client(g)?, cmd),
        #[cfg(feature = "client")]
        Some(Cmd::Settings { cmd, json }) => settings_cmd(&client(g)?, cmd, json),
        #[cfg(feature = "client")]
        Some(Cmd::Interests { cmd, json }) => interests_cmd(&client(g)?, cmd, json),
        #[cfg(feature = "client")]
        Some(Cmd::Add(a)) => daemon_cmd(&client(g)?, DaemonCmd::Add(a)),
        #[cfg(feature = "client")]
        Some(Cmd::Servers { json }) => servers_cmd(json),
        Some(Cmd::Config(c)) => config_cmd(c, g, &loaded),
        Some(Cmd::Model(m)) => model_cmd(m, g, &profiles),
        Some(Cmd::Languages) => {
            for (code, name) in newspaper::languages() {
                println!("{code}\t{name}");
            }
            Ok(())
        }
        Some(Cmd::Sites {
            text,
            country,
            limit,
            #[cfg(feature = "client")]
            add,
            json,
        }) => {
            let text = text.unwrap_or_default();
            let found: Vec<&newspaper::sites::NewsSite> = if text.contains('/') {
                newspaper::sites::find(&text).into_iter().collect()
            } else {
                newspaper::sites::search(country.as_deref().unwrap_or(""), &text, limit)
            };
            if text.contains('/') && found.is_empty() {
                return Err(format!("{text} is not on a known news site").into());
            }
            #[cfg(feature = "client")]
            if add {
                let c = client(g)?;
                let o = newspaper::client::SourceOptions::default();
                let mut added = 0;
                for s in &found {
                    match c.add_source(s.home, &o) {
                        Ok(_) => added += 1,
                        Err(e) => eprintln!("{}: {e}", s.home),
                    }
                }
                eprintln!("added {added} of {} sites", found.len());
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&found)?);
            } else {
                for s in &found {
                    println!("{}\t{}\t{}", s.domain, s.country, s.home);
                }
            }
            Ok(())
        }
        Some(Cmd::Popular) => {
            for u in newspaper::popular_urls() {
                println!("{u}");
            }
            Ok(())
        }
        Some(Cmd::Hot) => {
            for t in newspaper::hot()? {
                println!("{t}");
            }
            Ok(())
        }
    };
    if let Err(e) = profiles.save() {
        log::warn!("cannot save the profiles: {e}");
    }
    result
}

static FILE: std::sync::OnceLock<newspaper::config_file::ConfigFile> = std::sync::OnceLock::new();

/// The settings from the configuration files.
fn file() -> &'static newspaper::config_file::ConfigFile {
    FILE.get_or_init(Default::default)
}

fn open_profiles(g: &Global) -> Res<Profiles> {
    if g.no_learn || !file().learning_enabled() {
        return Ok(Profiles::disabled());
    }
    let path = g.profiles.clone().unwrap_or_else(|| file().profiles());
    Ok(Profiles::open(path)?)
}

#[cfg(feature = "db")]
fn store(g: &Global) -> Res<newspaper::db::SqliteStore> {
    let path = g.db.clone().unwrap_or_else(|| file().database());
    newspaper::textcache::enable(newspaper::textcache::dir_for(&path));
    Ok(newspaper::db::SqliteStore::open(path)?)
}

/// Defaults, then the configuration files, then the flags given.
fn config(o: &ParseOpts, profiles: &Profiles) -> Res<Config> {
    let mut c = Config::default();
    // The command line's own defaults, as newspaper4k's.
    c.max_keywords = 10;
    file().apply(&mut c)?;
    if let Some(l) = &o.language {
        c.set_language(l)?;
    }
    if let Some(ua) = &o.user_agent {
        c.set_user_agent(ua);
    }
    if o.proxy.is_some() {
        c.proxy = o.proxy.clone();
    }
    if let Some(t) = o.request_timeout {
        c.request_timeout = Duration::from_secs(t);
    }
    if let Some(n) = o.max_keywords {
        c.max_keywords = n;
    }
    if o.skip_ssl_verify {
        c.verify_ssl = false;
    }
    if o.fetch_images {
        c.fetch_images = true;
    }
    if o.skip_fetch_images {
        c.fetch_images = false;
    }
    if o.follow_meta_refresh {
        c.follow_meta_refresh = true;
    }
    if o.honor_robots {
        c.honor_robots_txt = true;
    }
    if o.ignore_robots {
        c.honor_robots_txt = false;
    }
    if let Some(cookies) = &o.cookies {
        c.cookies = cookies
            .split(';')
            .filter_map(|kv| kv.split_once('='))
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            .collect();
    }
    c.profiles = profiles.clone();
    // The body model learned from crawled pages, if any.
    if profiles.is_enabled()
        && let Some(m) =
            newspaper::learn::Learner::new(newspaper::learn::Learner::default_dir()).current()
    {
        c.block_model = Some(m);
    }
    Ok(c)
}

#[cfg_attr(not(feature = "db"), allow(unused_variables))]
fn model_cmd(m: ModelCmd, g: &Global, profiles: &Profiles) -> Res<()> {
    let l = newspaper::learn::Learner::new(newspaper::learn::Learner::default_dir());
    match m {
        ModelCmd::Status { json } => {
            let st = l.status();
            if json {
                println!("{}", serde_json::to_string_pretty(&st)?);
                return Ok(());
            }
            println!("folder:   {}", st.dir.display());
            println!("model:    {}", st.model);
            println!(
                "labelled: {} pages from {} sites, {} new since the last run",
                st.examples, st.sites, st.new_since_run
            );
            for r in l.history().iter().rev().take(5) {
                println!("{}", run_line(r));
            }
            Ok(())
        }
        ModelCmd::Train { json } => {
            let c = config(&ParseOpts::default(), profiles)?;
            let (run, _) = l.train(&c)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&run)?);
            } else {
                println!("{}", run_line(&run));
            }
            Ok(())
        }
        ModelCmd::Reset => {
            l.reset()?;
            println!("using the shipped model");
            Ok(())
        }
        ModelCmd::Blocks { url, html, json } => {
            let c = config(&ParseOpts::default(), profiles)?;
            let html = match html {
                Some(p) => newspaper::network::decode_html(&std::fs::read(p)?, None),
                None => {
                    let mut a = newspaper::Article::with_config(&url, c.clone())?;
                    a.download();
                    if a.html.is_empty() {
                        return Err(a
                            .download_exception_msg
                            .clone()
                            .unwrap_or_else(|| "download failed".into())
                            .into());
                    }
                    a.html
                }
            };
            let model = c.block_model.clone().ok_or("no body model")?;
            let page =
                newspaper::blocks::page_blocks(&url, &html, &c).ok_or("cannot parse the page")?;
            let (_, scores) = model.extract_scored(&page);
            let mut sel = model.select(&scores);
            newspaper::blocks::complete_selection(&page.blocks, &mut sel);
            if json {
                let rows: Vec<serde_json::Value> = page
                    .blocks
                    .iter()
                    .zip(&scores)
                    .zip(&sel)
                    .enumerate()
                    .map(|(i, ((b, s), k))| {
                        serde_json::json!({"index": i, "score": s, "selected": k, "tag": b.tag, "text": b.text})
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&rows)?);
                return Ok(());
            }
            for (i, ((b, s), k)) in page.blocks.iter().zip(&scores).zip(&sel).enumerate() {
                let t: String = b.text.chars().take(100).collect();
                println!(
                    "{i:4} {s:.3} {} {:<6} {t}",
                    if *k { "*" } else { " " },
                    b.tag
                );
            }
            Ok(())
        }
        #[cfg(feature = "db")]
        ModelCmd::Import { db, labels } => {
            use newspaper::db::Store;
            let path = db
                .or_else(|| g.db.clone())
                .unwrap_or_else(|| file().database());
            newspaper::textcache::enable(newspaper::textcache::dir_for(&path));
            let store = newspaper::db::SqliteStore::open(path)?;
            let c = config(&ParseOpts::default(), profiles)?;
            if let Some(f) = labels {
                let (mut seen, mut kept) = (0, 0);
                for line in std::fs::read_to_string(f)?
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                {
                    let v: serde_json::Value = serde_json::from_str(line)?;
                    let (Some(url), Some(text)) = (v["url"].as_str(), v["text"].as_str()) else {
                        continue;
                    };
                    seen += 1;
                    let html = match store.get_by_url(url)? {
                        Some(m) => store.html(m.id)?,
                        None => None,
                    };
                    match html {
                        Some(h) if l.add(url, &h, text, "review", &c) => kept += 1,
                        Some(_) => eprintln!("not kept (too short, or not on the page): {url}"),
                        None => eprintln!("no stored page: {url}"),
                    }
                }
                println!("{kept} of {seen} labels kept");
                return Ok(());
            }
            let (mut seen, mut kept) = (0, 0);
            let mut offset = 0;
            loop {
                let page = store.search(&newspaper::db::Query {
                    limit: Some(200),
                    offset: Some(offset),
                    ..Default::default()
                })?;
                if page.is_empty() {
                    break;
                }
                offset += page.len() as u64;
                for m in page {
                    let Some(html) = store.html(m.id)? else {
                        continue;
                    };
                    seen += 1;
                    let mut a = newspaper::Article::with_config(&m.url, c.clone())?;
                    a.download_html(&html);
                    if l.collect(&a, &c) {
                        kept += 1;
                    }
                }
            }
            println!("{kept} of {seen} stored pages kept as labelled pages");
            Ok(())
        }
    }
}

fn run_line(r: &newspaper::learn::Run) -> String {
    let when = chrono::DateTime::from_timestamp(r.time, 0)
        .map(|t| t.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default();
    if r.train_pages == 0 {
        return format!("{when}  not trained: {}", r.note);
    }
    format!(
        "{when}  trained on {} pages; F1 on {} pages of {} unseen sites {:.4} -> {:.4}, on {} newest pages {:.4} -> {:.4}: {}",
        r.train_pages,
        r.test_pages,
        r.test_sites.len(),
        r.f1_before,
        r.f1_after,
        r.recent_pages,
        r.recent_before,
        r.recent_after,
        if r.accepted { "kept" } else { "not kept" }
    )
}

fn read_lines(r: impl BufRead) -> Res<Vec<String>> {
    let mut out = Vec::new();
    for l in r.lines() {
        let l = l?;
        let l = l.trim();
        if !l.is_empty() && !l.starts_with('#') {
            out.push(l.to_string());
        }
    }
    Ok(out)
}

fn articles(a: &ArticleArgs, g: &Global, profiles: &Profiles) -> Res<()> {
    let mut urls = a.urls.clone();
    if let Some(f) = &a.urls_from_file {
        urls.extend(read_lines(std::io::BufReader::new(std::fs::File::open(
            f,
        )?))?);
    }
    if a.urls_from_stdin {
        urls.extend(read_lines(std::io::stdin().lock())?);
    }
    let html = match &a.html_from_file {
        Some(f) => {
            if urls.len() > 1 {
                return Err("--html-from-file takes a single --url".into());
            }
            if urls.is_empty() {
                urls.push("http://localhost/article.html".into());
            }
            // Any encoding: the page's charset decides, as for downloads.
            Some(newspaper::network::decode_html(&std::fs::read(f)?, None))
        }
        None => None,
    };
    if urls.is_empty() {
        Cli::command().print_help()?;
        return Err(
            "give an article with --url, --urls-from-file, --urls-from-stdin or --html-from-file"
                .into(),
        );
    }
    let c = config(&a.opts, profiles)?;
    use rayon::prelude::*;
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(c.number_threads.max(1))
        .build()?;
    let results: Vec<Result<Article, String>> = pool.install(|| {
        urls.par_iter()
            .map(|u| {
                parse_one(u, c.clone(), html.as_deref(), &a.opts).map_err(|e| format!("{u}: {e}"))
            })
            .collect()
    });
    let mut ok = Vec::new();
    let mut failed = 0;
    for r in results {
        match r {
            Ok(x) => ok.push(x),
            Err(e) => {
                failed += 1;
                eprintln!("rnews: {e}");
            }
        }
    }
    #[cfg(feature = "db")]
    if a.save {
        save_all(&ok, g)?;
    }
    let _ = g;
    write_articles(
        &ok,
        a.output_format,
        a.output_file.as_ref(),
        urls.len() == 1,
    )?;
    if ok.is_empty() && failed > 0 {
        return Err("no article could be extracted".into());
    }
    Ok(())
}

fn parse_one(
    url: &str,
    c: Config,
    html: Option<&str>,
    o: &ParseOpts,
) -> newspaper::Result<Article> {
    let mut a = Article::with_config(url, c)?;
    if let Some(r) = &o.read_more_link {
        a.read_more_link = r.clone();
    }
    match html {
        Some(h) => {
            a.download_html(h);
        }
        None => {
            a.download();
        }
    }
    a.parse()?;
    if !skip_nlp(o) {
        a.nlp()?;
    }
    Ok(a)
}

#[cfg(feature = "db")]
fn save_all(arts: &[Article], g: &Global) -> Res<()> {
    use newspaper::db::Store;
    let s = store(g)?;
    for a in arts {
        let id = s.save(a)?;
        log::info!("saved {} as {id}", a.url);
    }
    Ok(())
}

fn csv_value(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(csv_value).collect::<Vec<_>>().join(", "),
        v => v.to_string(),
    }
}

fn output(file: Option<&PathBuf>) -> Res<Box<dyn Write>> {
    Ok(match file {
        Some(p) => Box::new(std::io::BufWriter::new(std::fs::File::create(p)?)),
        None => Box::new(std::io::stdout().lock()),
    })
}

fn write_articles(arts: &[Article], f: Format, file: Option<&PathBuf>, single: bool) -> Res<()> {
    let mut w = output(file)?;
    match f {
        Format::Json => {
            let vals = arts
                .iter()
                .map(|a| a.to_value())
                .collect::<newspaper::Result<Vec<_>>>()?;
            if single && vals.len() == 1 {
                serde_json::to_writer_pretty(&mut w, &vals[0])?;
            } else {
                serde_json::to_writer_pretty(&mut w, &vals)?;
            }
            writeln!(w)?;
        }
        Format::Csv => {
            let mut c = csv::Writer::from_writer(w);
            c.write_record(ARTICLE_JSON_FIELDS)?;
            for a in arts {
                let v = a.to_value()?;
                c.write_record(ARTICLE_JSON_FIELDS.iter().map(|k| csv_value(&v[*k])))?;
            }
            c.flush()?;
        }
        Format::Text => {
            for (i, a) in arts.iter().enumerate() {
                if i > 0 {
                    writeln!(w, "\n{}\n", "-".repeat(72))?;
                }
                writeln!(w, "{}", a.title)?;
                if !a.authors.is_empty() {
                    writeln!(w, "By {}", a.authors.join(", "))?;
                }
                if let Some(d) = a.publish_date {
                    writeln!(w, "{}", d.to_iso())?;
                }
                writeln!(w, "{}\n", a.url)?;
                writeln!(w, "{}", a.text)?;
            }
        }
    }
    Ok(())
}

fn source(a: &SourceArgs, g: &Global, profiles: &Profiles) -> Res<()> {
    let mut c = config(&a.opts, profiles)?;
    c.memorize_articles = !a.no_memo;
    let mut s = Source::new(&a.url, c)?;
    s.build(None, a.only_homepage, a.only_in_path)?;
    eprintln!(
        "{}: {} categories, {} feeds, {} articles",
        s.url,
        s.category_urls().len(),
        s.feed_urls().len(),
        s.size()
    );
    if a.dry_run {
        let mut w = output(a.output_file.as_ref())?;
        for u in s.article_urls() {
            writeln!(w, "{u}")?;
        }
        return Ok(());
    }
    s.articles.truncate(a.limit);
    s.download_articles();
    s.parse_articles();
    let mut arts: Vec<Article> = std::mem::take(&mut s.articles)
        .into_iter()
        .filter(|x| x.is_parsed)
        .collect();
    if !skip_nlp(&a.opts) {
        for x in &mut arts {
            let _ = x.nlp();
        }
    }
    #[cfg(feature = "db")]
    if a.save {
        save_all(&arts, g)?;
    }
    let _ = g;
    write_articles(&arts, a.output_format, a.output_file.as_ref(), false)
}

/// A duration such as 90m, 36h, 7d or 2w.
#[cfg(feature = "db")]
fn parse_age(s: &str) -> Res<chrono::Duration> {
    let s = s.trim();
    let (n, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: i64 = n
        .parse()
        .map_err(|_| format!("bad duration {s:?}: use 90m, 36h, 7d or 2w"))?;
    Ok(match unit {
        "m" => chrono::Duration::minutes(n),
        "h" | "" => chrono::Duration::hours(n),
        "d" => chrono::Duration::days(n),
        "w" => chrono::Duration::weeks(n),
        _ => return Err(format!("bad duration {s:?}: use 90m, 36h, 7d or 2w").into()),
    })
}

#[cfg(feature = "db")]
fn parse_day(s: &str, end: bool) -> Res<chrono::NaiveDateTime> {
    let d = chrono::NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d")
        .map_err(|_| format!("bad date {s:?}: use YYYY-MM-DD"))?;
    Ok(if end {
        d.and_hms_opt(23, 59, 59).expect("a valid time")
    } else {
        d.and_hms_opt(0, 0, 0).expect("a valid time")
    })
}

/// `rnews topics` and `rnews entities`.
#[cfg(feature = "db")]
fn insight_cmd(a: &InsightArgs, g: &Global, profiles: &Profiles, entities: bool) -> Res<()> {
    use newspaper::insight;
    let target = insight::parse_target(&a.url)?;
    let mut crawl = insight::Crawl {
        limit: a.limit.max(1),
        max_categories: a.max_categories,
        only_homepage: a.only_homepage,
        only_in_path: a.only_in_path,
        feeds: !a.no_feeds,
        memo: false,
        since: a
            .since
            .as_deref()
            .map(|d| parse_day(d, false))
            .transpose()?,
        until: a.until.as_deref().map(|d| parse_day(d, true)).transpose()?,
    };
    if let Some(age) = a.max_age.as_deref() {
        let from = (chrono::Utc::now() - parse_age(age)?).naive_utc();
        crawl.since = Some(crawl.since.map_or(from, |s| s.max(from)));
    }
    let mut c = config(&a.opts, profiles)?;
    c.memorize_articles = false;
    let arts = insight::read(&target, &crawl, &c)?;
    let json = a.json || a.output_format.eq_ignore_ascii_case("json");
    let what = match &target {
        insight::Target::Article(_) => "article",
        insight::Target::Site(_) => "site",
    };
    if !json {
        eprintln!("{} ({what}): {} articles read", target.url(), arts.len());
    }
    if entities {
        let ollama = a.llm.then(|| {
            let st = &file().stories;
            newspaper::stories::Ollama::new(
                st.ollama.as_deref().unwrap_or("http://127.0.0.1:11434"),
                st.embed_model.as_deref().unwrap_or("nomic-embed-text"),
                st.chat_model.as_deref().unwrap_or("qwen3:4b"),
            )
        });
        let mut per = Vec::new();
        for x in &arts {
            per.push(match &ollama {
                Some(o) => insight::llm_entities(x, o).unwrap_or_else(|e| {
                    eprintln!("rnews: the model failed on {}: {e}", x.url);
                    insight::entities(x)
                }),
                None => insight::entities(x),
            });
        }
        let mut all = insight::tally(&per);
        if let Some(t) = a.entity_type.as_deref() {
            all.retain(|e| e.entity.is(t));
        }
        all.truncate(a.top.unwrap_or(20));
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "target": target.url(), "kind": what, "articles": arts.len(), "entities": all,
                }))?
            );
        } else {
            println!(
                "{:<8} {:>6} {:>8}  {:<10} NAME",
                "TYPE", "COUNT", "ARTICLES", "ROLE"
            );
            for e in &all {
                let t = if e.entity.event {
                    "EVENT"
                } else {
                    &e.entity.entity_type
                };
                println!(
                    "{:<8} {:>6} {:>8}  {:<10} {}",
                    t,
                    e.entity.count,
                    e.articles,
                    e.entity.role.as_deref().unwrap_or(""),
                    e.entity.name
                );
            }
        }
        return Ok(());
    }
    // Topics: from a model's vectors when the topics are embedded and
    // Ollama answers, else from the articles' words.
    let n = a.top.unwrap_or(5);
    let mut per: Vec<Vec<(String, f64)>> = Vec::new();
    let mut how = "lexical";
    let tagger = store(g).ok().and_then(|s| {
        let model = file()
            .stories
            .embed_model
            .clone()
            .unwrap_or_else(|| "nomic-embed-text".into());
        let t = newspaper::topics::Tagger::load(&s, &model).ok()?;
        (!t.is_empty()).then_some((t, model))
    });
    if let Some((t, model)) = &tagger {
        let st = &file().stories;
        let o = newspaper::stories::Ollama::new(
            st.ollama.as_deref().unwrap_or("http://127.0.0.1:11434"),
            model,
            st.chat_model.as_deref().unwrap_or("qwen3:4b"),
        );
        let texts: Vec<String> = arts
            .iter()
            .map(|x| {
                format!(
                    "{}\n{}",
                    x.title,
                    x.text.chars().take(2000).collect::<String>()
                )
            })
            .collect();
        if let Ok(vs) = o.embed(&texts) {
            how = "vector";
            per = vs.iter().map(|v| t.top(v, n)).collect();
        }
    }
    if per.is_empty() {
        per = arts.iter().map(|x| insight::lexical_topics(x, n)).collect();
    }
    let all = insight::tally_topics(&per, n);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "target": target.url(), "kind": what, "articles": arts.len(), "method": how, "topics": all,
            }))?
        );
    } else {
        println!("{:<9} {:>6} {:>8}  LABEL", "CODE", "SCORE", "ARTICLES");
        for t in &all {
            println!(
                "{:<9} {:>6.3} {:>8}  {}",
                t.code,
                t.score,
                t.articles.max(1),
                t.label
            );
        }
    }
    Ok(())
}

fn split_kv(s: &str) -> Res<(String, String)> {
    let (k, v) = s
        .split_once('=')
        .ok_or_else(|| format!("expected FIELD=VALUE, got {s:?}"))?;
    let v = match v.strip_prefix('@') {
        Some(path) => std::fs::read_to_string(path)?,
        None => v.to_string(),
    };
    Ok((k.trim().to_string(), v))
}

fn parse_kind(s: &str) -> Res<PageKind> {
    Ok(serde_json::from_value(Value::String(s.to_lowercase()))
        .map_err(|_| format!("unknown kind {s:?}"))?)
}

fn feedback(a: &FeedbackArgs, g: &Global, profiles: &Profiles) -> Res<()> {
    let mut fb: Feedback = match &a.json {
        Some(p) => {
            let mut s = String::new();
            if p == "-" {
                std::io::stdin().read_to_string(&mut s)?;
            } else {
                s = std::fs::read_to_string(p)?;
            }
            serde_json::from_str(&s)?
        }
        None => Feedback::default(),
    };
    if let Some(u) = &a.url {
        fb.url = u.clone();
    }
    if fb.url.is_empty() {
        return Err("give the page's URL".into());
    }
    if fb.source.is_empty() || a.json.is_none() {
        fb.source = a.source.clone();
    }
    if a.article {
        fb.is_article = Some(true);
    }
    if a.not_article {
        fb.is_article = Some(false);
    }
    if let Some(k) = &a.kind {
        let k = parse_kind(k)?;
        fb.kind = Some(k);
        fb.is_article.get_or_insert(k == PageKind::Article);
    }
    for c in &a.corrections {
        let (k, v) = split_kv(c)?;
        fb.corrections.insert(k, v);
    }
    for c in &a.selectors {
        let (k, v) = split_kv(c)?;
        fb.selectors.insert(k, v);
    }
    fb.cleaning
        .remove_selectors
        .extend(a.remove_selectors.iter().cloned());
    for c in &a.strip_patterns {
        let (k, v) = split_kv(c)?;
        fb.cleaning.strip_patterns.entry(k).or_default().push(v);
    }
    if a.rating.is_some() {
        fb.rating = a.rating;
    }
    if !a.note.is_empty() {
        fb.note = a.note.clone();
    }
    let c = config(&ParseOpts::default(), profiles)?;
    let report: Value = {
        #[cfg(feature = "db")]
        {
            let s = store(g)?;
            serde_json::to_value(newspaper::db::submit(&s, &c, &fb)?)?
        }
        #[cfg(not(feature = "db"))]
        {
            let _ = g;
            let mut art = Article::with_config(&fb.url, c)?;
            art.download();
            art.parse()?;
            serde_json::to_value(art.learn(&fb)?)?
        }
    };
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn stats(site: Option<&str>, prometheus: bool, profiles: &Profiles) {
    if prometheus {
        print!("{}", newspaper::metrics::prometheus());
        return;
    }
    let all: BTreeMap<String, newspaper::SiteProfile> = match site {
        Some(s) => {
            let u = if s.contains("://") {
                s.to_string()
            } else {
                format!("http://{s}/")
            };
            let key = newspaper::feedback::site_of(&u);
            profiles
                .get(&key)
                .map(|p| [(key, p)].into())
                .unwrap_or_default()
        }
        None => profiles.all(),
    };
    let out = serde_json::json!({
        "profiles": profiles.path().map(|p| p.display().to_string()),
        "sites": all,
        "classifier": profiles.model(),
    });
    println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
}

#[cfg(feature = "db")]
fn find(s: &newspaper::db::SqliteStore, id_or_url: &str) -> Res<newspaper::db::StoredArticle> {
    use newspaper::db::Store;
    let found = match id_or_url.parse::<i64>() {
        Ok(id) => s.get(id)?,
        Err(_) => s.get_by_url(id_or_url)?,
    };
    found.ok_or_else(|| format!("no stored article {id_or_url}").into())
}

#[cfg(feature = "db")]
fn print_stored(rows: &[newspaper::db::StoredArticle], f: Format) -> Res<()> {
    use newspaper::db::StoredArticleView;
    let views: Vec<StoredArticleView> = rows.iter().map(Into::into).collect();
    let mut w = std::io::stdout().lock();
    match f {
        Format::Json => {
            serde_json::to_writer_pretty(&mut w, &views)?;
            writeln!(w)?;
        }
        Format::Csv => {
            let mut c = csv::Writer::from_writer(w);
            for v in &views {
                c.serialize((
                    v.id,
                    &v.url,
                    &v.title,
                    v.publish_date.as_deref().unwrap_or(""),
                    &v.kind,
                    &v.review_status,
                    v.article_score,
                ))?;
            }
            c.flush()?;
        }
        Format::Text => {
            for v in &views {
                let score = v
                    .article_score
                    .map(|s| format!("{s:.2}"))
                    .unwrap_or_else(|| "-".into());
                let date = v
                    .publish_date
                    .as_deref()
                    .map(|d| &d[..d.len().min(10)])
                    .unwrap_or("          ");
                writeln!(
                    w,
                    "{:>6}  {date}  {score}  {:<9} {}  {}",
                    v.id, v.review_status, v.title, v.url
                )?;
            }
        }
    }
    Ok(())
}

#[cfg(feature = "db")]
fn db_cmd(c: DbCmd, g: &Global) -> Res<()> {
    use newspaper::db::{Query, Store, StoredArticleView};
    let s = store(g)?;
    match c {
        DbCmd::List {
            site,
            kind,
            status,
            entity,
            limit,
            offset,
            format,
        } => {
            let q = Query {
                site,
                kind,
                review_status: status,
                entity,
                limit: Some(limit),
                offset: Some(offset),
                ..Default::default()
            };
            print_stored(&s.search(&q)?, format)
        }
        DbCmd::Search {
            words,
            site,
            entity,
            limit,
            format,
        } => {
            let q = Query {
                text: words.join(" "),
                site,
                entity,
                limit: Some(limit),
                ..Default::default()
            };
            print_stored(&s.search(&q)?, format)
        }
        DbCmd::Get { id_or_url, format } => {
            let m = find(&s, &id_or_url)?;
            match format {
                Format::Json => println!(
                    "{}",
                    serde_json::to_string_pretty(&StoredArticleView::from(&m))?
                ),
                f => print_stored(&[m], f)?,
            }
            Ok(())
        }
        DbCmd::Revisions { id_or_url } => {
            let m = find(&s, &id_or_url)?;
            for r in s.revisions(m.id)? {
                println!(
                    "{}  {}  {}: {:?} -> {:?}",
                    r.created_at.to_rfc3339(),
                    r.source,
                    r.field,
                    r.old_value,
                    r.new_value
                );
            }
            Ok(())
        }
        DbCmd::Delete { id_or_url } => {
            let m = find(&s, &id_or_url)?;
            s.delete(m.id)?;
            eprintln!("deleted {} ({})", m.id, m.url);
            Ok(())
        }
        DbCmd::Crawls { site, limit } => {
            for r in s.crawl_runs(site.as_deref(), limit)? {
                println!(
                    "{}  {}  found {}  new {}  errors {}",
                    r.started_at.to_rfc3339(),
                    r.site,
                    r.found,
                    r.new_articles,
                    r.errors
                );
            }
            Ok(())
        }
        DbCmd::Stats => {
            println!("{}", serde_json::to_string_pretty(&s.stats()?)?);
            Ok(())
        }
        DbCmd::Backfill {
            site,
            from,
            to,
            dry_run,
            resume,
        } => {
            use newspaper::backfill;
            let mut cfg = Config::default();
            file().apply(&mut cfg)?;
            let wayback = file().backfill.wayback.unwrap_or(false);
            let limit = file().backfill.pages_per_run.unwrap_or(1000);
            let job = match resume {
                Some(id) => s.backfill(id)?.ok_or(format!("no backfill job {id}"))?,
                None => {
                    let site = site.ok_or("give a site, or --resume ID")?;
                    let site = if site.contains("://") {
                        site
                    } else {
                        format!("https://{site}")
                    };
                    let from = backfill::day_start(from.ok_or("give --from YYYY-MM-DD")?);
                    let to = to.map_or_else(chrono::Utc::now, backfill::day_start);
                    if from >= to {
                        return Err("--from must be before --to".into());
                    }
                    if dry_run {
                        let mut urls = backfill::sitemap_urls(&site, from, to, &cfg);
                        if wayback {
                            let domain = newspaper::feedback::site_of(&site);
                            urls.extend(backfill::wayback_urls(&domain, from, to, 10_000, &cfg));
                        }
                        for u in &urls {
                            println!("{u}");
                        }
                        eprintln!("{} URLs", urls.len());
                        return Ok(());
                    }
                    s.create_backfill(&site, from, to, wayback)?
                }
            };
            eprintln!("backfill {} of {}", job.id, job.site);
            let job = backfill::run(&s, job, &cfg, limit, &mut |j| {
                eprintln!(
                    "  {}/{} pages: {} saved, {} known, {} failed",
                    j.done, j.found, j.saved, j.skipped, j.failed
                );
            })?;
            println!(
                "backfill {}: {} ({} of {} pages; {} saved)",
                job.id, job.status, job.done, job.found, job.saved
            );
            Ok(())
        }
        DbCmd::Entities {
            entity_type,
            limit,
            format,
        } => {
            let rows = s.top_entities(entity_type.as_deref(), limit)?;
            if format == Format::Json {
                let v: Vec<_> = rows.iter().map(newspaper::db::entity_json).collect();
                println!("{}", serde_json::to_string_pretty(&v)?);
                return Ok(());
            }
            for e in rows {
                let title = if e.title.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", e.title)
                };
                println!("{:>6}  {:<8} {}{title}", e.articles, e.entity_type, e.name);
            }
            Ok(())
        }
        DbCmd::Related {
            id,
            role,
            limit,
            format,
        } => {
            let rows = s.related_entities(id, role.as_deref(), limit)?;
            if format == Format::Json {
                let v: Vec<_> = rows
                    .iter()
                    .map(|(e, together, score)| {
                        let mut j = newspaper::db::entity_json(e);
                        j["together"] = (*together).into();
                        j["score"] = (*score).into();
                        j
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&v)?);
                return Ok(());
            }
            for (e, together, score) in rows {
                println!(
                    "{score:>7.1} {together:>5}  {:<8} {}",
                    e.entity_type, e.name
                );
            }
            Ok(())
        }
        DbCmd::Backfills { limit, format } => {
            let jobs = s.backfills(limit)?;
            if format == Format::Json {
                println!("{}", serde_json::to_string_pretty(&jobs)?);
                return Ok(());
            }
            for j in jobs {
                println!(
                    "{:>4}  {:<8} {} {}..{}  {}/{} pages, {} saved",
                    j.id,
                    j.status,
                    j.site,
                    j.from_date.format("%Y-%m-%d"),
                    j.to_date.format("%Y-%m-%d"),
                    j.done,
                    j.found,
                    j.saved
                );
            }
            Ok(())
        }
        DbCmd::Stories { limit, format } => {
            let stories = s.stories(limit)?;
            if format == Format::Json {
                println!("{}", serde_json::to_string_pretty(&stories)?);
                return Ok(());
            }
            for st in stories {
                println!(
                    "{:>5}  {}  {} sources, {} sites  {}",
                    st.id,
                    st.updated_at.format("%Y-%m-%d %H:%M"),
                    st.sources,
                    st.sites,
                    st.title
                );
            }
            Ok(())
        }
        DbCmd::Enrich { limit, all } => {
            let (mut done, mut skipped, mut offset) = (0usize, 0usize, 0u64);
            let started = std::time::Instant::now();
            loop {
                let page = s.search(&Query {
                    limit: Some(500),
                    offset: Some(offset),
                    ..Default::default()
                })?;
                if page.is_empty() {
                    break;
                }
                offset += page.len() as u64;
                for m in page {
                    if limit.is_some_and(|l| done >= l) {
                        break;
                    }
                    if !all && !s.article_topics(m.id)?.is_empty() {
                        skipped += 1;
                        continue;
                    }
                    let a = newspaper::insight::from_stored(&m, s.html(m.id)?)?;
                    newspaper::insight::enrich(&s, m.id, &a)?;
                    done += 1;
                    if done % 500 == 0 {
                        eprintln!("{done} enriched");
                    }
                }
                if limit.is_some_and(|l| done >= l) {
                    break;
                }
            }
            eprintln!(
                "{done} articles enriched ({skipped} already were) in {:.1}s",
                started.elapsed().as_secs_f64()
            );
            Ok(())
        }
        DbCmd::Topics { id, limit } => {
            let names: std::collections::HashMap<String, String> = newspaper::topics::vocabulary()
                .into_iter()
                .map(|t| (t.code, t.label))
                .collect();
            let label = |c: &str| names.get(c).cloned().unwrap_or_else(|| c.to_string());
            match id {
                Some(id) => {
                    for t in s.article_topics(id)? {
                        println!(
                            "{:.3}  {}  {}  ({})",
                            t.score,
                            t.code,
                            label(&t.code),
                            t.source
                        );
                    }
                }
                None => {
                    let mut counts: std::collections::HashMap<String, usize> = Default::default();
                    for a in s.search(&newspaper::db::Query {
                        limit: Some(100_000),
                        ..Default::default()
                    })? {
                        for t in s.article_topics(a.id)? {
                            *counts.entry(t.code).or_default() += 1;
                        }
                    }
                    let mut counts: Vec<_> = counts.into_iter().collect();
                    counts.sort_by_key(|c| std::cmp::Reverse(c.1));
                    for (code, n) in counts.into_iter().take(limit) {
                        println!("{n:>6}  {code}  {}", label(&code));
                    }
                }
            }
            Ok(())
        }
        DbCmd::Story { id, format } => {
            let Some((st, sources)) = s.story(id)? else {
                return Err(format!("no story {id}").into());
            };
            if format == Format::Json {
                let src: Vec<_> = sources
                    .iter()
                    .enumerate()
                    .map(|(i, a)| {
                        serde_json::json!({"n": i + 1, "id": a.id, "url": a.url, "site": a.site, "title": a.title})
                    })
                    .collect();
                let mut v = serde_json::to_value(&st)?;
                v["sources_list"] = src.into();
                v["topics"] = serde_json::to_value(s.story_topics(id)?)?;
                println!("{}", serde_json::to_string_pretty(&v)?);
                return Ok(());
            }
            println!("{}\n\n{}\n", st.title, st.summary);
            let names: std::collections::HashMap<String, String> = newspaper::topics::vocabulary()
                .into_iter()
                .map(|t| (t.code, t.label))
                .collect();
            let topics: Vec<String> = s
                .story_topics(id)?
                .into_iter()
                .map(|t| names.get(&t.code).cloned().unwrap_or(t.code))
                .collect();
            if !topics.is_empty() {
                println!("Topics: {}\n", topics.join("; "));
            }
            println!("AI-generated by {} from {} sources:", st.model, st.sources);
            for (i, a) in sources.iter().enumerate() {
                println!("[{}] {} ({})\n    {}", i + 1, a.title, a.site, a.url);
            }
            Ok(())
        }
        DbCmd::MakeStories { dry_run } => {
            use newspaper::stories;
            // The service's own settings, so both make the same stories.
            let path = newspaper::paths::daemon_config();
            let d = if path.exists() {
                newspaper::config_file::ConfigFile::read(&path)?
            } else {
                Default::default()
            };
            let mut opts = d.stories.options();
            opts.watch = newspaper::watch::Watch::new(
                d.watch.keywords.iter().flatten(),
                d.watch.patterns.iter().flatten(),
            )?;
            let (hours, threshold, min_sites) = (opts.hours, opts.threshold, opts.min_sites);
            let embed_model = opts.ollama.embed_model.clone();
            if !dry_run {
                let r = stories::run(&s, &opts)?;
                eprintln!(
                    "{} embedded, {} tagged, {} groups",
                    r.embedded, r.tagged, r.groups
                );
                for id in r.written {
                    match r.matched.iter().find(|m| m.id == id) {
                        Some(m) => println!("story {id}: matches {}", m.rules.join(", ")),
                        None => println!("story {id}"),
                    }
                }
                return Ok(());
            }
            let n = stories::embed_new(&s, &opts.ollama, 10_000, 16)?;
            eprintln!("embedded {n} new articles");
            let since = chrono::Utc::now() - chrono::Duration::hours(hours);
            let arts = s.vectors_since(since, &embed_model, 5_000)?;
            let groups = stories::group(&arts, threshold, min_sites);
            eprintln!("{} articles, {} groups", arts.len(), groups.len());
            for g in &groups {
                println!("group of {}:", g.len());
                for &i in g {
                    println!("    {}  {}", arts[i].0.site, arts[i].0.title);
                }
            }
            Ok(())
        }
    }
}

fn mcp(g: &Global, profiles: &Profiles) -> Res<()> {
    #[allow(unused_mut)]
    let mut server = newspaper::mcp::Server::new(config(&ParseOpts::default(), profiles)?);
    // Stored articles come from the servers: all of them, or the one
    // --server names.
    #[cfg(feature = "client")]
    {
        let servers = match g.server.as_deref() {
            Some(w) => vec![file().server(Some(w))?],
            None => file().servers(),
        };
        server.pool = Some(newspaper::client::Pool::new(&servers)?);
    }
    #[cfg(all(feature = "db", not(feature = "client")))]
    {
        server.store = Some(std::sync::Arc::new(store(g)?));
    }
    let _ = g;
    server.serve(std::io::stdin().lock(), std::io::stdout().lock())?;
    Ok(())
}

/// A client of the server `--server` names, or of the default one.
#[cfg(feature = "client")]
fn client(g: &Global) -> Res<newspaper::client::Client> {
    let s = file().server(g.server.as_deref())?;
    Ok(newspaper::client::Client::for_server(&s)?)
}

#[cfg(feature = "client")]
fn servers_cmd(json: bool) -> Res<()> {
    let mut out = Vec::new();
    for s in file().servers() {
        let r = newspaper::client::Client::for_server(&s).and_then(|c| c.status());
        if json {
            out.push(match &r {
                Ok(st) => serde_json::json!({"name": s.name, "url": s.url, "up": true,
                    "version": st.version, "articles": st.articles, "sources": st.sources.len(),
                    "paused": st.paused}),
                Err(e) => serde_json::json!({"name": s.name, "url": s.url, "up": false,
                    "error": e.to_string()}),
            });
        } else {
            match &r {
                Ok(st) => println!(
                    "{:<12} {:<32} up    {} articles, {} sources{}",
                    s.name,
                    s.url,
                    st.articles,
                    st.sources.len(),
                    if st.paused { ", paused" } else { "" }
                ),
                Err(e) => println!("{:<12} {:<32} down  {e}", s.name, s.url),
            }
        }
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&out)?);
    }
    Ok(())
}

#[cfg(feature = "client")]
#[derive(Subcommand, Debug)]
enum SettingCmd {
    /// List them (the default).
    List,
    /// Change one now: `rnews settings set http.max_per_site 4`.
    Set { key: String, value: String },
    /// Back to the configuration file's value.
    Reset { key: String },
}

#[cfg(feature = "client")]
fn settings_cmd(c: &newspaper::client::Client, cmd: Option<SettingCmd>, json: bool) -> Res<()> {
    let show = |s: &newspaper::client::pb::Setting| {
        let mark = if s.changed { "*" } else { " " };
        println!("{mark} {:<30} {:<8} {}", s.key, s.value, s.about);
    };
    let out = match cmd.unwrap_or(SettingCmd::List) {
        SettingCmd::List => c.settings()?,
        SettingCmd::Set { key, value } => vec![c.set_setting(&key, Some(&value))?],
        SettingCmd::Reset { key } => vec![c.set_setting(&key, None)?],
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        out.iter().for_each(show);
        if out.iter().any(|s| s.changed) {
            println!("(* changed through the API; reset to go back to the configuration file)");
        }
    }
    Ok(())
}

#[cfg(feature = "client")]
#[derive(Subcommand, Debug)]
enum InterestCmd {
    /// List them (the default).
    List,
    /// Watch for one more: `rnews interests add keyword climate`,
    /// `add topic election`, `add entity "Volodymyr Zelensky"`,
    /// `add regex "\bAI\b"`.
    Add {
        /// keyword, regex, topic (an IPTC code or label) or entity.
        kind: String,
        value: String,
    },
    /// Stop watching for one, by id.
    Remove { id: i64 },
}

#[cfg(feature = "client")]
fn interests_cmd(c: &newspaper::client::Client, cmd: Option<InterestCmd>, json: bool) -> Res<()> {
    let show = |i: &newspaper::client::pb::Interest| {
        let what = if i.label.is_empty() {
            i.value.clone()
        } else {
            format!("{} ({})", i.label, i.value)
        };
        let more = if i.matches.len() > 1 {
            format!("  [{} terms]", i.matches.len())
        } else {
            String::new()
        };
        println!("{:>4}  {:<8} {what}{more}", i.id, i.kind);
    };
    match cmd.unwrap_or(InterestCmd::List) {
        InterestCmd::List => {
            let list = c.interests()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else {
                list.iter().for_each(show);
            }
        }
        InterestCmd::Add { kind, value } => {
            let (i, added) = c.add_interest(&kind, &value)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&i)?);
            } else {
                show(&i);
                if !added {
                    println!("(already watched)");
                }
            }
        }
        InterestCmd::Remove { id } => {
            if !c.remove_interest(id)? {
                return Err(format!("no interest {id}").into());
            }
            println!("removed {id}");
        }
    }
    Ok(())
}

#[cfg(feature = "client")]
fn sources_cmd(c: &newspaper::client::Client, cmd: SourcesCmd) -> Res<()> {
    match cmd {
        SourcesCmd::List { all, json } => {
            let mut s = c.status()?;
            s.sources.retain(|x| all || !x.rejected);
            if json {
                let v: Vec<_> = s
                    .sources
                    .iter()
                    .map(|x| {
                        serde_json::json!({
                            "url": x.url, "site": x.site, "title": x.title, "country": x.country,
                            "paused": x.paused, "rejected": x.rejected, "reason": x.reason,
                            "crawling": x.crawling, "last_crawl": x.last_crawl,
                            "next_crawl": x.next_crawl, "crawls": x.crawls,
                            "last_found": x.last_found, "last_new": x.last_new,
                            "last_error": x.last_error,
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                for x in &s.sources {
                    let state = if x.rejected {
                        "rejected"
                    } else if x.crawling {
                        "crawling"
                    } else if x.paused {
                        "paused"
                    } else {
                        "active"
                    };
                    let mut line = format!("{state:<9} {}", x.url);
                    if !x.title.is_empty() {
                        line += &format!("  {}", x.title);
                    }
                    if !x.reason.is_empty() {
                        line += &format!("  ({})", x.reason);
                    }
                    println!("{line}");
                }
                eprintln!("{} sites", s.sources.len());
            }
        }
        SourcesCmd::Add(a) => daemon_cmd(c, DaemonCmd::Add(a))?,
        SourcesCmd::Import {
            file,
            approve,
            all,
            country,
        } => {
            let text = if file == "-" {
                std::io::read_to_string(std::io::stdin())?
            } else {
                std::fs::read_to_string(&file).map_err(|e| format!("{file}: {e}"))?
            };
            let list = newspaper::client::read_site_list(&text, all, country.as_deref());
            let r = c.import_sources(&list.sites, approve)?;
            let added = if approve {
                format!("{} added as active", r.active)
            } else {
                format!("{} added paused", r.paused)
            };
            println!(
                "{added}, {} already known, {} rejected before, {} invalid ({} rows skipped)",
                r.known,
                r.rejected,
                r.invalid.len() + list.invalid,
                list.skipped
            );
            for u in r.invalid.iter().take(20) {
                eprintln!("invalid: {u}");
            }
        }
        SourcesCmd::Reject {
            urls,
            reason,
            purge,
        } => {
            for u in &urls {
                let r = c.reject_source(u, &reason, purge)?;
                let mut line = format!("rejected {u}");
                if !r.rejected {
                    line += " (was not a source; kept rejected)";
                }
                if purge {
                    line += &format!(", {} articles deleted", r.purged);
                }
                println!("{line}");
            }
        }
        SourcesCmd::Approve { urls } => {
            for u in &urls {
                if !c.approve_source(u)? {
                    return Err(format!("no source {u}").into());
                }
                println!("approved {u}");
            }
        }
        SourcesCmd::Remove { urls } => {
            for url in urls {
                daemon_cmd(c, DaemonCmd::Remove { url })?;
            }
        }
        SourcesCmd::Pause { url } => daemon_cmd(c, DaemonCmd::Pause { url })?,
        SourcesCmd::Resume { url } => daemon_cmd(c, DaemonCmd::Resume { url })?,
        SourcesCmd::Crawl { url } => daemon_cmd(c, DaemonCmd::Crawl { url })?,
    }
    Ok(())
}

#[cfg(feature = "client")]
fn daemon_cmd(c: &newspaper::client::Client, cmd: DaemonCmd) -> Res<()> {
    use newspaper::client::pb;

    fn when(t: i64) -> String {
        if t <= 0 {
            return "-".into();
        }
        chrono::DateTime::from_timestamp(t, 0)
            .map(|d| {
                d.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_default()
    }
    /// "every 2h (adapts)", "every 30m", "default schedule".
    fn schedule(x: &pb::SourceInfo) -> String {
        if x.interval == 0 {
            return "default schedule".into();
        }
        let m = x.interval;
        let t = if m.is_multiple_of(1440) {
            format!("{}d", m / 1440)
        } else if m.is_multiple_of(60) {
            format!("{}h", m / 60)
        } else if m > 60 {
            format!("{}h{}m", m / 60, m % 60)
        } else {
            format!("{m}m")
        };
        if x.fixed {
            format!("every {t}")
        } else {
            format!("every {t} (adapts)")
        }
    }

    fn print_status(s: &pb::StatusReply) {
        println!(
            "newspaperd {}  up since {}  {}  {} articles in {}",
            s.version,
            when(s.started),
            if s.paused { "PAUSED" } else { "running" },
            s.articles,
            s.db
        );
        for x in &s.sources {
            let state = if x.rejected {
                "rejected"
            } else if x.crawling {
                "crawling"
            } else if x.paused {
                "paused"
            } else {
                "scheduled"
            };
            println!(
                "  {:<9} {}  {}  last {}  next {}  crawls {}  found {}  new {}{}",
                state,
                x.url,
                schedule(x),
                when(x.last_crawl),
                if x.next_crawl <= 0 {
                    "now".into()
                } else {
                    when(x.next_crawl)
                },
                x.crawls,
                x.last_found,
                x.last_new,
                if x.last_error.is_empty() {
                    String::new()
                } else {
                    format!("  error: {}", x.last_error)
                }
            );
        }
    }

    match cmd {
        DaemonCmd::Status { json } => {
            let s = c.status()?;
            if json {
                let v = serde_json::json!({
                    "version": s.version, "started": s.started, "paused": s.paused, "db": s.db, "articles": s.articles,
                    "sources": s.sources.iter().map(|x| serde_json::json!({
                        "url": x.url, "site": x.site, "paused": x.paused, "crawling": x.crawling,
                        "only_homepage": x.only_homepage, "limit": x.limit, "last_crawl": x.last_crawl,
                        "next_crawl": x.next_crawl, "last_found": x.last_found, "last_new": x.last_new,
                        "crawls": x.crawls, "last_error": x.last_error})).collect::<Vec<_>>(),
                });
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                print_status(&s);
            }
        }
        DaemonCmd::Add(AddArgs {
            url,
            only_homepage,
            limit,
            every,
            fixed,
        }) => {
            let o = newspaper::client::SourceOptions {
                only_homepage,
                limit,
                interval: every.unwrap_or(0),
                fixed,
            };
            let s = c.add_source(&url, &o)?;
            println!("added {}  {}", s.url, schedule(&s));
        }
        DaemonCmd::Remove { url } => {
            if !c.remove_source(&url)? {
                return Err(format!("no source {url}").into());
            }
            println!("removed {url}");
        }
        DaemonCmd::Crawl { url } => {
            let queued = c.crawl_now(url.as_deref())?;
            if queued.is_empty() {
                return Err("no such source".into());
            }
            for u in queued {
                println!("queued {u}");
            }
        }
        DaemonCmd::Pause { url } => print_status(&c.pause(url.as_deref())?),
        DaemonCmd::Resume { url } => print_status(&c.resume(url.as_deref())?),
        DaemonCmd::Metrics { prometheus } => print!("{}", c.metrics(prometheus)?),
        DaemonCmd::Feeds { site, all, json } => {
            let mut feeds = c.feeds(site.as_deref(), 0)?;
            feeds.retain(|f| all || !f.disabled);
            if json {
                println!("{}", serde_json::to_string_pretty(&feeds)?);
            } else {
                let t = chrono::Utc::now().timestamp();
                for f in &feeds {
                    let next = if f.disabled {
                        "not read".to_string()
                    } else if f.next_read <= t {
                        "due".to_string()
                    } else {
                        format!("next in {}m", (f.next_read - t + 59) / 60)
                    };
                    println!(
                        "{:7} {:>4} new  every {:>4}m  {:12}  {}{}",
                        if f.kind.is_empty() { "?" } else { &f.kind },
                        f.new_total,
                        f.interval_secs / 60,
                        next,
                        f.url,
                        if f.last_error.is_empty() {
                            String::new()
                        } else {
                            format!("  ({})", f.last_error)
                        }
                    );
                }
                if feeds.is_empty() {
                    println!("no feeds yet: they are found while crawling");
                }
            }
        }
        DaemonCmd::AddFeed { url } => {
            let f = c.add_feed(&url)?;
            println!("reading {} every {}m", f.url, f.interval_secs / 60);
        }
        DaemonCmd::RemoveFeed { url } => {
            if !c.remove_feed(&url)? {
                return Err(format!("no feed {url}").into());
            }
            println!("removed {url}");
        }
    }
    Ok(())
}

/// `--skip-nlp`, or `nlp = false` in the configuration.
fn skip_nlp(o: &ParseOpts) -> bool {
    o.skip_nlp || file().extract.nlp == Some(false)
}

fn config_cmd(c: ConfigCmd, g: &Global, loaded: &[PathBuf]) -> Res<()> {
    use newspaper::paths;
    match c {
        ConfigCmd::Path => {
            let files: Vec<PathBuf> = match &g.config {
                Some(p) => vec![p.clone()],
                None => paths::config_files(),
            };
            for f in files {
                let state = if loaded.contains(&f) {
                    "read"
                } else {
                    "missing"
                };
                println!("config    {}  ({state})", f.display());
            }
            println!(
                "service   {}  (newspaperd's own file)",
                paths::daemon_config().display()
            );
            println!("data      {}", paths::data_dir().display());
            println!("cache     {}", paths::cache_dir().display());
            #[cfg(feature = "db")]
            println!(
                "database  {}",
                g.db.clone().unwrap_or_else(|| file().database()).display()
            );
            println!(
                "profiles  {}",
                g.profiles
                    .clone()
                    .unwrap_or_else(|| file().profiles())
                    .display()
            );
        }
        ConfigCmd::Show => print!("{}", file().to_toml()),
        ConfigCmd::Init {
            output,
            force,
            daemon,
        } => {
            let (default, template) = if daemon {
                (
                    paths::daemon_config(),
                    newspaper::config_file::DAEMON_TEMPLATE,
                )
            } else {
                (paths::user_config(), newspaper::config_file::TEMPLATE)
            };
            let path = output.unwrap_or(default);
            if path.exists() && !force {
                return Err(format!("{} exists; use --force to replace it", path.display()).into());
            }
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&path, template)?;
            eprintln!("wrote {}", path.display());
        }
    }
    Ok(())
}

/// True if an option of the article command (no subcommand) was given.
fn article_args_given(a: &ArticleArgs) -> bool {
    let o = &a.opts;
    !a.urls.is_empty()
        || a.urls_from_file.is_some()
        || a.urls_from_stdin
        || a.html_from_file.is_some()
        || a.output_file.is_some()
        || a.output_format != Format::Json
        || o.language.is_some()
        || o.read_more_link.is_some()
        || o.user_agent.is_some()
        || o.proxy.is_some()
        || o.request_timeout.is_some()
        || o.cookies.is_some()
        || o.max_keywords.is_some()
        || o.skip_ssl_verify
        || o.skip_fetch_images
        || o.fetch_images
        || o.follow_meta_refresh
        || o.skip_nlp
        || o.ignore_robots
        || o.honor_robots
}
