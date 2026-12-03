#!/bin/sh
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ]; then
    echo 'usage: ./deploy.sh /absolute/install/prefix' >&2
    exit 2
fi
bindir=$1/bin
cd "$(dirname "$0")"
cargo build --locked --release --target-dir target -p pi-coding-agent --bin pi

mkdir -p "$bindir"
staged=$(mktemp "$bindir/.pi-rust.XXXXXXXX")
trap 'rm -f "$staged"' EXIT
install -m 755 target/release/pi "$staged"
mv -fT "$staged" "$bindir/pi-rust"
# The shared server checks the worker's argv[0] basename for "pi".
mkdir -p "$1/libexec/pi-rust"
ln -sfnT ../../bin/pi-rust "$1/libexec/pi-rust/pi"
