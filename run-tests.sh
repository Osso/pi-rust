#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT_DIR"

# scripts/test-sandbox.py keeps each test's state and logs in $TMPDIR/pi-test-*; keep one day.
prune_test_state() {
	fd --no-ignore --hidden --type d --max-depth 1 --changed-before 1d '^pi-test-' "${TMPDIR:-/tmp}" --exec-batch rm -rf
}

case "${1:-all}" in
	focused)
		shift
		exec python3 scripts/select_tests.py focused "$@"
		;;
	all)
		shift
		prune_test_state
		exec cargo nextest run --workspace --all-targets "$@"
		;;
	*)
		echo "usage: ./run-tests.sh {focused|all} [test arguments...]" >&2
		exit 2
		;;
esac
