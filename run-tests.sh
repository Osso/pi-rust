#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT_DIR"

# Keep failed automatic sandboxes for one day. Explicit proof runs own their state.
prune_test_state() {
	fd --no-ignore --hidden --type d --max-depth 1 --changed-before 1d '^pi-test-' "${TMPDIR:-/tmp}" --exec-batch rm -rf
}

case "${1:-all}" in
	focused)
		shift
		exec python3 scripts/select_tests.py focused "$@"
		;;
	all)
		if [[ -z ${PI_TEST_SANDBOX_DIR:-} ]]; then
			prune_test_state
		fi
		exec cargo nextest run --workspace --all-targets "${@:2}"
		;;
	*)
		echo "usage: ./run-tests.sh [focused|all] [test arguments...]" >&2
		exit 2
		;;
esac
