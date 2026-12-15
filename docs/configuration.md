# Configuration

## Where settings come from

Later ones win:

1. built-in defaults
2. `/etc/newspaper/config.toml`
3. `~/.config/newspaper/config.toml` (`$XDG_CONFIG_HOME/newspaper/config.toml`)
4. environment variables
5. command line flags

`--config FILE` or `NEWSPAPER_CONFIG=FILE` reads only that file instead of
2 and 3. Every key is optional. Unknown keys are errors, so a typo is
reported instead of ignored.

```console
$ newspaper config init     # write a commented ~/.config/newspaper/config.toml
$ newspaper config path     # files read, data and cache directories
$ newspaper config show     # the settings the files give
```

## Keys

```{literalinclude} ../resources/config.toml
:language: toml
```

## Environment variables

| variable | |
|---|---|
| `NEWSPAPER_CONFIG` | configuration file to read instead of the default ones |
| `NEWSPAPER_DB` | article database |
| `NEWSPAPER_PROFILES` | learned profiles |
| `NEWSPAPERD_ADDR` | address `newspaper daemon` connects to, e.g. `http://127.0.0.1:7171` |
| `NEWSPAPERD_LISTEN` | address newspaperd listens on |
| `NEWSPAPERD_STATE` | newspaperd's sources file |
| `RUST_LOG` | logging, e.g. `info` or `newspaper=debug` |
| `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME` | base directories |

## Files

newspaper follows the
[XDG Base Directory](https://specifications.freedesktop.org/basedir-spec/latest/)
layout for users and the FHS for the service.

| | user | service |
|---|---|---|
| configuration | `~/.config/newspaper/config.toml` | `/etc/newspaper/newspaperd.toml` |
| article database | `~/.local/share/newspaper/articles.db` | `/var/lib/newspaper/articles.db` |
| learned profiles | `~/.local/share/newspaper/profiles.json` | `/var/lib/newspaper/profiles.json` |
| the service's sources | `~/.local/share/newspaper/sources.json` | `/var/lib/newspaper/sources.json` |
| caches: seen URLs, category lists | `~/.cache/newspaper/` | `/var/cache/newspaper/` |
| logs | standard error | the journal |

Caches can be deleted at any time. Back up the data directory: it holds the
articles, the reviews and everything learned.
