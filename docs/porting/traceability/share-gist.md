# `share-gist.ts`

Rust implementation: `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs`.

## Re-pin `258073c32` → `e731bb033`

VERIFIED: source commit `04f18cf45` updates `share-gist.ts`, adds a concurrent-session test in `packages/coding-agent/test/share-gist.test.ts`, and records the fix in the package changelog. The helper replaces the shared `os.tmpdir()/session.html` path with `fs.mkdtempSync(path.join(os.tmpdir(), "pi-share-"))`, with `session.html` inside that private directory. Export failure and `restoreEditor` now remove the directory with recursive, forced `fs.rmSync`. Git auth, gist arguments, cancellation, error text, URL parsing, and status text stay unchanged.

Rust creates the private directory through `node_fs::mkdtemp`, exports to its `session.html`, and removes the directory after export failure, cancellation, and upload completion. Cleanup errors route through the shared uncaught authority. A normal-completion cleanup failure can take a different catch/retry path than the frozen JS handler; this needs an OS filesystem fault and is a recorded runtime-fault gap.

## Proof

- The frozen Vitest regression starts two shares and delays each fake `gh` read; it requires each upload to contain its own session export (`packages/coding-agent/test/share-gist.test.ts`).
- `share_commands_match_frozen_frames_and_private_effects` passes 1/1 at `/tmp/pi-rust-repin3/modes/share-frozen-differential-final.log`. It compares missing `gh`, auth failure, success, upload error, and cancellation, and checks no `pi-share-*` directory remains. Cancellation also checks the loader frame and child termination.
- `concurrent_share_commands_keep_exports_separate` passes 1/1 at `/tmp/pi-rust-repin3/modes/share-concurrency-markers2.log`. It starts two shares, decodes the exported session JSON, and checks each fake `gh` reads only its session's marker from a distinct path; it also checks both exports are readable and the temp root is empty. Before the fix, `share-concurrency-red2.log` showed the same `session.html` path for both processes and `ENOENT` for the second read.

OS cleanup failures remain outside the parity proof, as noted above.

## Re-pin 4d836f6c5: whole-module audit

**VERIFIED (source lock):** `share-gist.ts` is pinned to `4d836f6c5657731e17a785587a5e31c35072e7e0`; it has no `delta-lock.json` entry. Its current exported functions are `createSessionGist` and `shareSessionAsGist`; `ghUnavailableReason` and `uploadSessionGist` are private helpers.

- `ghUnavailableReason` maps a `gh auth status` spawn error and a nonzero exit to distinct frozen errors. The existing `share_commands_match_frozen_frames_and_private_effects` matrix covers missing CLI and authentication failure.
- `createSessionGist` checks availability, then returns `{url, gistUrl}` from `uploadSessionGist`. The only in-repository consumer is `rpc-info.ts`; it calls the helper without a signal and returns only `url`. Native `rpc_mode/info.rs::create_session_gist` implements that consumer contract, and `rpc_share_session_uses_frozen_gh_flow_and_viewer_url` proves the RPC response.
- `uploadSessionGist` rejects a pre-aborted signal, creates a private `pi-share-*` directory, exports `session.html`, starts `gh gist create --public=false`, handles abort/spawn/exit/parse results, and removes the directory in `finally`. The optional signal path is not passed by the built-in RPC consumer. The TUI equivalent is `InteractiveMode::handle_share_command_with_program`; the existing frozen matrix and concurrent marker test cover its auth, upload, cancellation and isolation paths.
- `shareSessionAsGist` installs the loader only after `gh` validation, restores the editor once, reports cancellation, and shows the gist URLs on success. Its outer catch prefixes export failures with `Failed to create gist: `. Rust previously reported `Failed to export session: ` for that branch. Rust now uses the frozen prefix; `share_export_failure_message_matches_frozen_gist_error_text` asserts the user-visible error text.

**VERIFIED (Rust, 2026-11-27):** `cargo test -p pi-coding-agent-interactive share_` passes 6/6, including the frozen share matrix, concurrency isolation, mutable-TMPDIR differential, TUI success, and export-error text regression. `rpc_share_session_uses_frozen_gh_flow_and_viewer_url` passes 1/1 in `suite_modes`; targeted Clippy for `pi-coding-agent-interactive` and `pi-coding-agent` passes. Logs are under `/tmp/pi-rust-repin4/misc/`. The OS cleanup-failure discrepancy above remains an approved runtime-fault gap.
