#!/bin/sh
# Installs omnigraph-ingest (workstation) or omnigraph-ingest-server from GitHub Releases.
#
#   install.sh [omnigraph-ingest | omnigraph-ingest-server] [--version vX.Y.Z] [--dir DIR]
set -eu

repository="${OMNIGRAPH_INGEST_REPOSITORY:-https://github.com/trainvent/omnigraph-ingest}"
package=omnigraph-ingest
version=latest
directory="$HOME/.local/bin"

fail() {
    echo "install.sh: $*" >&2
    exit 1
}

while [ $# -gt 0 ]; do
    case "$1" in
        omnigraph-ingest | omnigraph-ingest-server) package=$1 ;;
        --version) version=${2:?--version needs a tag such as v0.2.0}; shift ;;
        --dir) directory=${2:?--dir needs a directory}; shift ;;
        -h | --help) echo "usage: install.sh [omnigraph-ingest | omnigraph-ingest-server] [--version vX.Y.Z] [--dir DIR]"; exit 0 ;;
        *) fail "unknown argument: $1" ;;
    esac
    shift
done

case "$(uname -s)/$(uname -m)" in
    Linux/x86_64 | Linux/amd64) target=x86_64-unknown-linux-musl ;;
    Linux/aarch64 | Linux/arm64) target=aarch64-unknown-linux-musl ;;
    Darwin/arm64) target=aarch64-apple-darwin ;;
    *) fail "no prebuilt binary for $(uname -s) $(uname -m); install with: cargo install --locked --git $repository $package" ;;
esac

asset="$package-$target.tar.gz"
if [ "$version" = latest ]; then
    url="$repository/releases/latest/download/$asset"
else
    url="$repository/releases/download/$version/$asset"
fi

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT HUP INT TERM
curl -fsSL -o "$work/$asset" "$url" || fail "download failed: $url"
curl -fsSL -o "$work/$asset.sha256" "$url.sha256" || fail "checksum download failed: $url.sha256"
if command -v sha256sum >/dev/null 2>&1; then
    (cd "$work" && sha256sum -c "$asset.sha256" >/dev/null)
else
    (cd "$work" && shasum -a 256 -c "$asset.sha256" >/dev/null)
fi || fail "checksum mismatch for $asset"
tar -xzf "$work/$asset" -C "$work"
mkdir -p "$directory"
install -m 755 "$work/$package" "$directory/$package"
"$directory/$package" --version
case ":$PATH:" in
    *":$directory:"*) ;;
    *) echo "Add $directory to your PATH to run $package." ;;
esac
