#!/bin/sh
set -eu

windows=false
case "$(uname -s)" in
    MINGW*|MSYS*) windows=true ;;
esac
if [ "$#" -eq 1 ] && [ "$windows" = true ]; then
    case "$1" in
        [A-Za-z]:/*) set -- "$(cygpath -u "$1")" ;;
    esac
fi
if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ]; then
    echo 'usage: ./deploy.sh /absolute/install/prefix' >&2
    exit 2
fi
bindir=$1/bin
cd "$(dirname "$0")"
if [ "$windows" = true ]; then
    target=$(cygpath -u "${CARGO_TARGET_DIR:-target}")
    cargo build --locked --release --target-dir "$target" -p pi-coding-agent --bin pi
    mkdir -p "$bindir"
    staged=$(mktemp --suffix=.exe "$bindir/.pi.XXXXXXXX")
    trap 'rm -f "$staged"' EXIT
    cp "$target/release/pi.exe" "$staged"
    mv -fT "$staged" "$bindir/pi.exe"
    exit 0
fi
cargo build --locked --release --target-dir target -p pi-coding-agent --bin pi

mkdir -p "$bindir"
staged=$(mktemp "$bindir/.pi-rust.XXXXXXXX")
trap 'rm -f "$staged"' EXIT
install -m 755 target/release/pi "$staged"
mv -fT "$staged" "$bindir/pi-rust"
# The shared server checks the worker's argv[0] basename for "pi".
mkdir -p "$1/libexec/pi-rust"
ln -sfnT ../../bin/pi-rust "$1/libexec/pi-rust/pi"
