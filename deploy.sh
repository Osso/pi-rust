#!/bin/sh
set -eu

usage='usage: ./deploy.sh /absolute/install/prefix | --broker | --broker-aso'
if [ "$#" -eq 1 ] && [ "$1" = --help ]; then
    echo "$usage"
    exit 0
fi
windows=false
platform=$(uname -s)
case "$platform" in
    MINGW*|MSYS*) windows=true ;;
esac
if [ "$#" -eq 1 ] && [ "$windows" = true ]; then
    case "$1" in
        [A-Za-z]:/*) set -- "$(cygpath -u "$1")" ;;
    esac
fi
# Inside the managed pi-rust project the host install is owned by the osso deploy broker:
# stage the binary, write the request last, then read the broker's result.
if [ "$#" -eq 0 ] && [ -e /opt/pi-project/pi-rust ]; then
    set -- --broker
fi
if [ "$#" -eq 1 ] && { [ "$1" = --broker ] || [ "$1" = --broker-aso ]; }; then
    cd "$(dirname "$0")"
    # Test environments set CARGO_BUILD_JOBS=1; a serial release build takes over 20 minutes.
    load() { cut -d' ' -f1-3 /proc/loadavg; }
    echo "Load before the build: $(load)"
    build_start=$(date +%s)
    # Incremental code generation: 110 s instead of 198 s for a 23-file change, 16 s for one function
    # (2026-12-28). It defaults to 256 units, so keep the 16 of a normal release build: Pi is then as fast.
    env -u CARGO_BUILD_JOBS CARGO_INCREMENTAL=1 CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
        cargo build --locked --release --target-dir target -p pi-coding-agent --bin pi
    echo "Load after the build: $(load); build $(($(date +%s) - build_start)) s"
    deploy=$HOME/.deploy${1#--broker}
    mkdir -p "$deploy"
    install -m 755 target/release/pi "$deploy/.pi.tmp"
    mv -fT "$deploy/.pi.tmp" "$deploy/pi"
    rev=$(git rev-parse HEAD)
    sha=$(sha256sum "$deploy/pi" | cut -d' ' -f1)
    rm -f "$deploy/result.json"
    printf '{"rev":"%s","sha256":"%s"}\n' "$rev" "$sha" >"$deploy/.request.tmp"
    mv -fT "$deploy/.request.tmp" "$deploy/request.json"
    requested=$(date +%s)
    echo "Requested deploy of $rev ($sha). The pi-server restart may end this process; the outcome is in $deploy/result.json."
    waited=0
    while [ ! -e "$deploy/result.json" ]; do
        if [ -e "$deploy/request.json" ] && [ "$waited" -ge 120 ]; then
            # The aso broker polls once a minute.
            echo "The broker did not take $deploy/request.json within 120s; ask Maintenance to check it" >&2
            exit 1
        fi
        if [ "$waited" -ge 1500 ]; then
            echo "No broker result after ${waited}s" >&2
            exit 1
        fi
        sleep 2
        waited=$((waited + 2))
    done
    cat "$deploy/result.json"
    started=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("startedAt") or "")' "$deploy/result.json")
    if [ -n "$started" ]; then
        echo "Request to broker start: $(($(date -d "$started" +%s) - requested)) s"
    fi
    python3 -c 'import json,sys; r=json.load(open(sys.argv[1])); sys.exit(0 if r.get("status")=="deployed" and r.get("rev")==sys.argv[2] else 1)' \
        "$deploy/result.json" "$rev"
    exit
fi
if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ]; then
    echo "$usage" >&2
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

if [ "$platform" = Darwin ]; then
    # Terminal and launchd both use bin/pi, a link to share/pi/pi.
    bindir=$1/share/pi
    if [ -d "$bindir/pi" ]; then
        echo "Cannot replace directory $bindir/pi" >&2
        exit 1
    fi
fi
mkdir -p "$bindir"
staged=$(mktemp "$bindir/.pi-rust.XXXXXXXX")
trap 'rm -f "$staged"' EXIT
install -m 755 target/release/pi "$staged"
if [ "$platform" = Darwin ]; then
    mv -f "$staged" "$bindir/pi"
    exit 0
fi
mv -fT "$staged" "$bindir/pi-rust"
# The shared server checks the worker's argv[0] basename for "pi".
mkdir -p "$1/libexec/pi-rust"
ln -sfnT ../../bin/pi-rust "$1/libexec/pi-rust/pi"
