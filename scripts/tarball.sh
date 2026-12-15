#!/usr/bin/env bash
# Package the built release binaries for TARGET into dist/ with their man
# pages, shell completions (which the binaries generate themselves) and the
# systemd unit.
set -euo pipefail

target="$1"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
dir="${CARGO_TARGET_DIR:-target}/$target/release"
name="newspaper-$version-$target"
stage="dist/$name"

mkdir -p "$stage/completions" "$stage/systemd"
cp "$dir/newspaper" "$dir/newspaperd" README.md LICENSE NOTICE GOOSE-LICENSE.txt "$stage/"
"$dir/newspaper" --man > "$stage/newspaper.1"
"$dir/newspaperd" --man > "$stage/newspaperd.1"
"$dir/newspaper" --completions bash > "$stage/completions/newspaper.bash"
"$dir/newspaper" --completions zsh > "$stage/completions/_newspaper"
"$dir/newspaper" --completions fish > "$stage/completions/newspaper.fish"
cp packaging/newspaperd.service "$stage/systemd/"
cp packaging/newspaperd-user.service "$stage/systemd/newspaperd.user.service"
cp resources/newspaperd.toml "$stage/systemd/"
cp resources/config.toml "$stage/config.example.toml"
tar -C dist -czf "dist/$name.tar.gz" "$name"
rm -rf "$stage"
