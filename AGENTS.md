# Development Rules

- The TypeScript version is retired (user decision 2026-12-05): no frozen-source parity, oracle or differential tests. Fix bugs, quirks and performance as normal changes. Persistence formats (session JSONL, control DB, archives, settings/auth files) and IPC/RPC/provider wire formats may evolve only with a migration or compatible reader for existing user data.
- Extensions are Rust-native; TypeScript extensions are not loaded.
- Replace old paths instead of adding fallbacks.
- Pin direct dependencies exactly and document their purpose in `docs/dependencies.md`.
- Run `cargo fmt --check` before every commit.
- When you edit and build the same target repeatedly without `scripts/named_test.py` (it does this itself), set `CARGO_INCREMENTAL=1` for those commands (edit to built test: 41-71 s instead of 125-167 s, 2026-12-27). The default stays off (user decision 2026-12-04). Keep `target/debug/incremental` between tasks (first build after a deletion: median 63 s instead of 24 s); `deploy.sh` deletes it above 15 GB.
- Run tests with `scripts/named_test.py MODULE::FILTER …` (unit tests: `PACKAGE/lib::FILTER`). It finds the test program of the module, prints results and failures, writes `/tmp/claude/cargo.out` and fails when no test matches. Never `--tests` or a package-wide `cargo test` locally: it links every test program (about 11 GB of SSD writes). CI runs the full suite.
- After a change to tool text, RPC events or queues, run `scripts/named_test.py pi-coding-agent/suite_modes` before the push (10 s after the build; stale goldens failed 4 of 17 failed CI runs, 2026-12-31 to 2027-01-01). `PI_BLESS_MODE_GOLDENS=1` rewrites the goldens; check their diff.
- Start a built test program only through `scripts/cargo-runner.sh <binary> …` (`cargo test` does it). Started directly, it writes its sessions into the live control DB (216 rows on 2026-12-31).
- A deploy that changes tool names, descriptions or schemas makes every open session write its full prompt cache again. Collect such changes and deploy them together with the next necessary deploy; do not deploy for them alone.
- Each deploy restarts pi-server and disconnects Pi Desktop (about 13 deploys to aso in 24 h, Alessio saw "frequent disconnects", 2027-01-01). Put ready changes into one deploy; deploy a change alone only when it repairs a live fault.
- Push gated commits to origin/master without asking (user decision 2026-11-30). `scripts/push_ci.py` pushes HEAD, waits for the CI run of that commit and prints the error lines of failed jobs; do not write your own wait loop.
- Slice done: focused tests pass. Milestone done: CI green, readability audit, independent verification. CI runs clippy for the whole workspace with `-D warnings`; do not run `cargo clippy` or `cargo check` locally, except to repair a CI lint failure or for code that CI does not compile (232 local clippy runs in 7 days took 5 h and found 16 faults, 2027-01-01).
