# Installation

## Packages

Download the `.deb`, `.rpm` or tarball for x86_64 or aarch64 from the
[releases](https://github.com/rangertaha/rnews/releases) page. They
hold static `rnews` and `newspaperd` binaries, so they install on any
distribution release, with the man pages, bash, zsh and fish completions,
the systemd unit and an example configuration.

```console
$ sudo dpkg -i newspaper_0.1.0-1_amd64.deb      # or _arm64.deb
$ sudo rpm -i newspaper-0.1.0-1.x86_64.rpm      # or .aarch64.rpm
```

Each release has a `SHA256SUMS` file, and build provenance attestations
you can check with `gh attestation verify FILE -R rangertaha/rnews`.

The packages install the system service (`newspaperd.service`, with its
configuration in `/etc/newspaper/newspaperd.toml`) and a user service,
but do not enable either:

```console
$ sudo systemctl enable --now newspaperd     # for the whole machine
$ systemctl --user enable --now newspaperd   # or for you, with desktop notifications
```

The tarball has an installer that does the same:

```console
$ tar xzf newspaper-0.1.0-x86_64-unknown-linux-musl.tar.gz
$ cd newspaper-0.1.0-x86_64-unknown-linux-musl
$ sudo ./install.sh --enable    # into /usr/local, the system service enabled
$ ./install.sh --user --enable  # or into ~/.local, as your user service
```

Without `--enable` it installs the service and leaves it off. See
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
$ git clone https://github.com/rangertaha/rnews
$ cd rnews
$ make build        # target/release/rnews and newspaperd
$ make install      # into ~/.local/bin
$ make install-service   # and newspaperd as your systemd user service
$ make check        # what CI runs
```
