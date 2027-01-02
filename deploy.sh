#!/bin/sh
set -eu

usage='usage: ./deploy.sh /absolute/install/prefix | --broker [--wait REV] | --broker-aso [--wait REV]'
if [ "$#" -eq 1 ] && [ "$1" = --help ]; then
    printf '%s\n' "$usage" '  --wait REV  Read the broker result for the full revision printed at submission. Do not submit a deploy.'
    exit 0
fi

usage_error() {
    echo "$usage" >&2
    exit 2
}

# The cache only grows, and a full project quota stops every session (19 GB on 2027-01-01).
# A running debug build holds the lock; the cache then stays until the next deploy.
delete_large_debug_cache() {
    cache=target/debug/incremental
    [ -d "$cache" ] || return 0
    size_kb=$(du -sk "$cache" | cut -f1)
    if [ "$size_kb" -gt $((15 * 1024 * 1024)) ]; then
        flock -n target/debug/.cargo-lock rm -rf "$cache" || echo "Kept $cache ($size_kb KB)" >&2
    fi
}

# The build reads the working tree, and the request names only a commit. On 2027-01-02 an edit during
# the build went live before its commit and CI.
require_committed_tree() {
    changes=$(git status --porcelain --untracked-files=no)
    if [ -n "$changes" ] || [ "$(git rev-parse HEAD)" != "$1" ]; then
        printf '%s\n' "$2 Commit the changes, then deploy again." "$changes" >&2
        exit 1
    fi
}

submit_broker_deploy() {
    mode=$1
    deploy=$2
    cd "$(dirname "$0")"
    rev=$(git rev-parse HEAD)
    require_committed_tree "$rev" "The working tree is not committed; nothing was built."
    delete_large_debug_cache
    # Test environments set CARGO_BUILD_JOBS=1; a serial release build takes over 20 minutes.
    load() { cut -d' ' -f1-3 /proc/loadavg; }
    echo "Load before the build: $(load)"
    build_start=$(date +%s)
    # Incremental code generation: 110 s instead of 198 s for a 23-file change, 16 s for one function
    # (2026-12-28). It defaults to 256 units, so keep the 16 of a normal release build: Pi is then as fast.
    env -u CARGO_BUILD_JOBS CARGO_INCREMENTAL=1 CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
        cargo build --locked --release --target-dir target -p pi-coding-agent --bin pi
    echo "Load after the build: $(load); build $(($(date +%s) - build_start)) s"
    require_committed_tree "$rev" "The source changed during the build; nothing was deployed."
    mkdir -p "$deploy"
    install -m 755 target/release/pi "$deploy/.pi.tmp"
    mv -fT "$deploy/.pi.tmp" "$deploy/pi"
    sha=$(sha256sum "$deploy/pi" | cut -d' ' -f1)
    rm -f "$deploy/result.json"
    printf '{"rev":"%s","sha256":"%s"}\n' "$rev" "$sha" >"$deploy/.request.tmp"
    requested=$(date +%s)
    printf 'To resume after a pi-server restart: ./deploy.sh %s --wait %s\n' "$mode" "$rev"
    mv -fT "$deploy/.request.tmp" "$deploy/request.json"
    echo "Requested deploy of $rev ($sha). The pi-server restart may end this process; the outcome is in $deploy/result.json."
    wait_for_broker_result "$deploy" "$rev" "$requested"
}

wait_for_broker_result() {
    deploy=$1
    rev=$2
    requested=${3-}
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
    result=$(cat "$deploy/result.json")
    printf '%s\n' "$result"
    if [ -n "$requested" ]; then
        started=$(printf '%s\n' "$result" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("startedAt") or "")')
        if [ -n "$started" ]; then
            echo "Request to broker start: $(($(date -d "$started" +%s) - requested)) s"
        fi
    fi
    printf '%s\n' "$result" | python3 -c 'import json,sys; r=json.load(sys.stdin); sys.exit(0 if r.get("status")=="deployed" and r.get("rev")==sys.argv[1] else 1)' "$rev"
}

# Inside the managed pi-rust project the host install is owned by the osso deploy broker.
if [ "$#" -eq 0 ] && [ -e /opt/pi-project/pi-rust ]; then
    set -- --broker
fi
case "${1-}" in
    --broker|--broker-aso)
        if [ "$#" -ne 1 ]; then
            [ "$#" -eq 3 ] && [ "$2" = --wait ] || usage_error
            case "$3" in
                *[!0123456789abcdef]*) usage_error ;;
            esac
            [ "${#3}" -eq 40 ] || usage_error
        fi
        deploy=$HOME/.deploy${1#--broker}
        if [ "$#" -eq 1 ]; then
            submit_broker_deploy "$1" "$deploy"
        else
            wait_for_broker_result "$deploy" "$3"
        fi
        exit ;;
esac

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
if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ]; then
    usage_error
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
