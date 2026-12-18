#!/bin/sh
# Installs rnews and newspaperd from this release tarball, with the man
# pages, shell completions, configuration and the systemd service.
#
#   sudo ./install.sh            # system-wide, into /usr/local
#   sudo ./install.sh --enable   # also enable and start newspaperd
#   ./install.sh --user          # for you only, into ~/.local
#   ./install.sh --user --enable
#
# PREFIX overrides the install prefix.
set -eu

cd "$(dirname "$0")"
user=0
enable=0
for a in "$@"; do
    case "$a" in
        --user) user=1 ;;
        --enable) enable=1 ;;
        -h|--help) sed -n '2,10p' "$0"; exit 0 ;;
        *) echo "unknown option: $a" >&2; exit 2 ;;
    esac
done

if [ "$user" = 1 ]; then
    prefix="${PREFIX:-$HOME/.local}"
    units="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
    conf="${XDG_CONFIG_HOME:-$HOME/.config}/newspaper"
    share="${XDG_DATA_HOME:-$HOME/.local/share}"
    bash_c="$share/bash-completion/completions"
    zsh_c="$share/zsh/site-functions"
    fish_c="${XDG_CONFIG_HOME:-$HOME/.config}/fish/completions"
else
    if [ "$(id -u)" != 0 ]; then
        echo "run as root (sudo ./install.sh), or use --user" >&2
        exit 1
    fi
    prefix="${PREFIX:-/usr/local}"
    units=/etc/systemd/system
    conf=/etc/newspaper
    share="$prefix/share"
    bash_c="$share/bash-completion/completions"
    zsh_c="$share/zsh/site-functions"
    fish_c="$share/fish/vendor_completions.d"
fi

install -d "$prefix/bin" "$share/man/man1" "$bash_c" "$zsh_c" "$fish_c" "$units" "$conf" \
    "$share/doc/newspaper"
install -m 755 rnews newspaperd "$prefix/bin/"
install -m 644 rnews.1 newspaperd.1 "$share/man/man1/"
install -m 644 completions/rnews.bash "$bash_c/rnews"
install -m 644 completions/_rnews "$zsh_c/_rnews"
install -m 644 completions/rnews.fish "$fish_c/rnews.fish"
install -m 644 README.md LICENSE NOTICE GOOSE-LICENSE.txt config.example.toml "$share/doc/newspaper/"
# An existing configuration is kept.
[ -e "$conf/newspaperd.toml" ] || install -m 644 systemd/newspaperd.toml "$conf/newspaperd.toml"

# The units name /usr/bin; point them at this prefix.
if [ "$user" = 1 ]; then
    sed "s|/usr/bin/newspaperd|$prefix/bin/newspaperd|" systemd/newspaperd.user.service \
        > "$units/newspaperd.service"
    chmod 644 "$units/newspaperd.service"
    systemctl --user daemon-reload 2>/dev/null || true
    [ "$enable" = 1 ] && systemctl --user enable --now newspaperd
    echo "installed into $prefix; the service: systemctl --user status newspaperd"
else
    sed "s|/usr/bin/newspaperd|$prefix/bin/newspaperd|" systemd/newspaperd.service \
        > "$units/newspaperd.service"
    chmod 644 "$units/newspaperd.service"
    systemctl daemon-reload 2>/dev/null || true
    [ "$enable" = 1 ] && systemctl enable --now newspaperd
    echo "installed into $prefix; the service: systemctl status newspaperd"
fi
[ "$enable" = 1 ] || echo "enable it with: systemctl $([ "$user" = 1 ] && echo '--user ')enable --now newspaperd"
