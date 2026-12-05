#!/bin/sh
# Cargo's common test-binary entrypoint (.cargo/config.toml). Keep ordinary
# `cargo run` unchanged; test binaries and every CLI/oracle descendant enter
# the same mandatory helper/network boundary used by bounded startup proofs.
# `cargo run` executes uplifted binaries in a profile directory (or its
# examples/), whose parent holds CACHEDIR.TAG. Every other binary is sandboxed,
# so a change in Cargo's test-binary layout cannot bypass isolation.
binary_dir=$(dirname -- "$1")
if [ -f "$binary_dir/../CACHEDIR.TAG" ]; then
	exec "$@"
fi
if [ "${binary_dir##*/}" = examples ] && [ -f "$binary_dir/../../CACHEDIR.TAG" ]; then
	exec "$@"
fi
root_dir=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd) || exit 1
exec /usr/bin/python3 "$root_dir/scripts/test-sandbox.py" -- "$@"
