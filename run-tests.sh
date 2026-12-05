#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT_DIR"

read_source_worktree() {
	node -e 'const fs = require("node:fs"); const lock = JSON.parse(fs.readFileSync("docs/porting/source-lock.json", "utf8")); process.stdout.write(lock.worktree);'
}

# scripts/test-sandbox.py keeps each test's state and logs in $TMPDIR/pi-test-*; keep one day.
prune_test_state() {
	fd --no-ignore --hidden --type d --max-depth 1 --changed-before 1d '^pi-test-' "${TMPDIR:-/tmp}" --exec-batch rm -rf
}

typecheck_oracle() {
	node oracle/typecheck-reference.mjs check
	node --test oracle/typecheck-report.test.mjs oracle/typecheck-reference.test.mjs oracle/session-name-reference.test.mjs oracle/rpc-oracle-lifecycle.test.mjs oracle/interactive-startup-oracle.test.mjs oracle/final-output.test.mjs
	local source_worktree
	source_worktree="$(read_source_worktree)"
	local config
	config="$(mktemp --tmpdir pi-rust-oracles.XXXXXX.json)"
	node oracle/oracle-tsconfig.mjs "$ROOT_DIR/oracle" \
		rpc-jsonl-oracle.ts truncate-oracle.ts \
		auth-command-oracle.ts config-value-reference-oracle.ts skill-block-oracle.ts \
		default-thinking-level-oracle.ts cli-mode-oracle.ts thinking-level-validator-oracle.ts \
		tool-output-persistence-constants-oracle.ts harness-tools-oracle.ts \
		current-session-version-oracle.ts source-info-oracle.ts \
		coding-agent-format-size-oracle.ts coding-agent-truncation-constants-oracle.ts >"$config"
	local status=0
	node oracle/typecheck-report.mjs "$source_worktree/node_modules/.bin/tsgo" -p "$config" || status=$?
	rm -f "$config"
	if [ "$status" -ne 0 ]; then
		return "$status"
	fi
	node oracle/public-index-typecheck.mjs
	node oracle/skill-block-typecheck.mjs
	node oracle/summarization-system-prompt-typecheck.mjs
	node oracle/cut-point-result-typecheck.mjs
	node oracle/context-usage-estimate-typecheck.mjs
	node oracle/compaction-details-typecheck.mjs
	node oracle/default-thinking-level-typecheck.mjs
	node oracle/cli-mode-typecheck.mjs
	node oracle/thinking-level-validator-typecheck.mjs
	node oracle/tool-output-persistence-constants-typecheck.mjs
	node oracle/current-session-version-typecheck.mjs
	node oracle/source-info-typecheck.mjs
	node oracle/coding-agent-format-size-typecheck.mjs
	node --check oracle/coding-agent-truncation-constants-typecheck.mjs
	node oracle/coding-agent-truncation-constants-typecheck.mjs
	node oracle/edit-record-typecheck.mjs
}

case "${1:-all}" in
	focused)
		shift
		exec python3 scripts/select_tests.py focused "$@"
		;;
	differential)
		shift
		node oracle/session-name-reference.mjs
		exec python3 scripts/select_tests.py differential "$@"
		;;
	oracle)
		typecheck_oracle
		;;
	all)
		shift
		prune_test_state
		node oracle/session-name-reference.mjs
		typecheck_oracle
		exec cargo nextest run --workspace --all-targets "$@"
		;;
	*)
		echo "usage: ./run-tests.sh {focused|differential|oracle|all} [test arguments...]" >&2
		exit 2
		;;
esac
