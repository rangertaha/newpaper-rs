# Configuration

The client (`newspaper`, its terminal reader and its MCP server) and the
service (`newspaperd`) have files of their own. Each is written from a
commented template the first time the program runs.

## The client

Later ones win:

1. built-in defaults
2. `/etc/newspaper/config.toml`
3. `~/.config/newspaper/config.toml` (`$XDG_CONFIG_HOME/newspaper/config.toml`)
4. environment variables
5. command line flags

`--config FILE` or `NEWSPAPER_CONFIG=FILE` reads only that file instead of
2 and 3. Every key is optional. Unknown keys are errors, so a typo is
reported instead of ignored, and so are the service's sections.

```console
$ newspaper config init     # write a commented ~/.config/newspaper/config.toml
$ newspaper config path     # files read, data and cache directories
$ newspaper config show     # the settings the files give
```

### Servers

`[[servers]]` lists the newspaperd servers the client uses, the default
first. A server on this machine is reached by gRPC (`grpc://`), a remote
one by HTTP/JSON (`http://` or `https://`, its `public` address).

```toml
[[servers]]
name = "local"
url = "grpc://127.0.0.1:7171"

[[servers]]
name = "newsbox"
url = "http://newsbox.lan:8080"
```

### Search providers

`[[providers]]` holds the settings of the search providers, for
`newspaper discover`: those of the built-in Google News (`gnews`), and
plugins. A plugin is a command run by `sh -c` with the search in
`NEWSPAPER_QUERY`, `NEWSPAPER_LANGUAGE`, `NEWSPAPER_COUNTRY` and
`NEWSPAPER_LIMIT`, and each of its `options` in `NEWSPAPER_OPTION_<KEY>`.
It prints one JSON result per line; only `url` is required:

```json
{"url": "https://news.example/2024/05/01/story", "title": "A story", "publisher": "Example News", "site": "https://news.example/", "published": "2024-05-01T10:00:00Z"}
```

```toml
[[providers]]
name = "gnews"
country = "GB"

[[providers]]
name = "mysearch"
command = "/usr/local/bin/mysearch-newspaper"
options = { api_key = "..." }
enabled = true
```

### Every key

```{literalinclude} ../resources/config.toml
:language: toml
```

## The service

newspaperd reads `newspaperd.toml` in its configuration directory:
`/etc/newspaper` under systemd, `~/.config/newspaper` for a user, or
`--config FILE` (`NEWSPAPERD_CONFIG`). It holds `[daemon]`,
`[notifications]` and `[watch]` (see [the service](daemon.md)), and the
same `[http]`, `[extract]`, `[learning]` and `[storage]` as the client's,
which apply to its crawls.

```{literalinclude} ../resources/newspaperd.toml
:language: toml
```

## Environment variables

| variable | |
|---|---|
| `NEWSPAPER_CONFIG` | configuration file to read instead of the default ones |
| `NEWSPAPER_DB` | article database |
| `NEWSPAPER_PROFILES` | learned profiles |
| `NEWSPAPER_SERVER` | server the client uses, by name or URL (`--server`) |
| `NEWSPAPERD_CONFIG` | newspaperd's configuration file |
| `NEWSPAPERD_LISTEN` | newspaperd's gRPC address |
| `NEWSPAPERD_PUBLIC` | newspaperd's HTTP/JSON address |
| `NEWSPAPERD_STATE` | newspaperd's sources file |
| `RUST_LOG` | logging, e.g. `info` or `newspaper=debug` |
| `HTTPS_PROXY`, `HTTP_PROXY`, `NO_PROXY` | proxy for downloads, unless `[http] proxy` is set |
| `SSL_CERT_FILE` | PEM file of extra certificate authorities, unless `[http] ca_certificate` is set |
| `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME` | base directories |

## Files

newspaper follows the
[XDG Base Directory](https://specifications.freedesktop.org/basedir-spec/latest/)
layout for users and the FHS for the service.

| | user | service |
|---|---|---|
| client configuration | `~/.config/newspaper/config.toml` | `/etc/newspaper/config.toml` |
| service configuration | `~/.config/newspaper/newspaperd.toml` | `/etc/newspaper/newspaperd.toml` |
| article database | `~/.local/share/newspaper/articles.db` | `/var/lib/newspaper/articles.db` |
| learned profiles | `~/.local/share/newspaper/profiles.json` | `/var/lib/newspaper/profiles.json` |
| the service's sources | `~/.local/share/newspaper/sources.json` | `/var/lib/newspaper/sources.json` |
| caches: seen URLs, category lists | `~/.cache/newspaper/` | `/var/cache/newspaper/` |
| logs | standard error | the journal |

Caches can be deleted at any time. Back up the data directory: it holds the
articles, the reviews and everything learned.
