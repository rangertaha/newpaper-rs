# Installation

## Packages

Download the `.deb`, `.rpm` or tarball for x86_64 or aarch64 from the
[releases](https://github.com/rangertaha/newspaper-rs/releases) page. They
hold static `newspaper` and `newspaperd` binaries, so they install on any
distribution release, with the man pages, bash, zsh and fish completions,
the systemd unit and an example configuration.

```console
$ sudo dpkg -i newspaper_0.1.0-1_amd64.deb      # or _arm64.deb
$ sudo rpm -i newspaper-0.1.0-1.x86_64.rpm      # or .aarch64.rpm
```

Each release has a `SHA256SUMS` file, and build provenance attestations
you can check with `gh attestation verify FILE -R rangertaha/newspaper-rs`.

The packages install the service but do not enable it; see
[the service](daemon.md).

## Cargo

```console
$ cargo install newspaper
```

Rust 1.94 or newer is needed. The `db` and `daemon` features are on by
default; `cargo install newspaper --no-default-features` builds the
extraction tool alone, without storage or the service.

## From source

```console
$ git clone https://github.com/rangertaha/newspaper-rs
$ cd newspaper-rs
$ make build        # target/release/newspaper and newspaperd
$ make install      # into ~/.local/bin
$ make check        # what CI runs
```
