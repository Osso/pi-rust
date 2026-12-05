# Development Rules

- The TypeScript version is retired (user decision 2026-12-05): no frozen-source parity, oracle or differential tests. Fix bugs, quirks and performance as normal changes. Persistence formats (session JSONL, control DB, archives, settings/auth files) and IPC/RPC/provider wire formats may evolve only with a migration or compatible reader for existing user data.
- Extensions are Rust-native; TypeScript extensions are not loaded.
- `grok-mermaid` is not yet ported; Mermaid blocks render as code. Port the historical renderer using pinned Apache-2.0 Rust source (user decision 2026-10-26).
- Write and run a failing behavioral test before production code.
- Replace old paths instead of adding fallbacks.
- Pin direct dependencies exactly and document their purpose in `docs/dependencies.md`.
- Run `cargo fmt --check` before every commit.
- Push gated commits to origin/master without asking (user decision 2026-11-30).
- Slice done: focused tests and targeted clippy pass. Milestone done: `cargo check --workspace --all-targets`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`, readability audit, independent verification.
