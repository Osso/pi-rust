# `share-gist.ts`

Rust implementation: `crates/pi-coding-agent-core/src/core/share_gist.rs` (shared headless flow), `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs` (TUI presentation).

## Re-pin `258073c32` → `e731bb033`

VERIFIED: source commit `04f18cf45` updates `share-gist.ts`, adds a concurrent-session test in `packages/coding-agent/test/share-gist.test.ts`, and records the fix in the package changelog. The helper replaces the shared `os.tmpdir()/session.html` path with `fs.mkdtempSync(path.join(os.tmpdir(), "pi-share-"))`, with `session.html` inside that private directory. Export failure and `restoreEditor` now remove the directory with recursive, forced `fs.rmSync`. Git auth, gist arguments, cancellation, error text, URL parsing, and status text stay unchanged.

At e731bb033, Rust created the private directory through `node_fs::mkdtemp`, exported to its `session.html`, and removed the directory after export failure, cancellation, and upload completion. Cleanup errors then routed through the shared uncaught authority. A normal-completion cleanup failure could take a different catch/retry path than the frozen JS handler; OS filesystem fault shapes remain a recorded gap.

## Proof

- The frozen Vitest regression starts two shares and delays each fake `gh` read; it requires each upload to contain its own session export (`packages/coding-agent/test/share-gist.test.ts`).
- `share_commands_match_frozen_frames_and_private_effects` passes 1/1 at `/tmp/pi-rust-repin3/modes/share-frozen-differential-final.log`. It compares missing `gh`, auth failure, success, upload error, and cancellation, and checks no `pi-share-*` directory remains. Cancellation also checks the loader frame and child termination.
- `concurrent_share_commands_keep_exports_separate` passes 1/1 at `/tmp/pi-rust-repin3/modes/share-concurrency-markers2.log`. It starts two shares, decodes the exported session JSON, and checks each fake `gh` reads only its session's marker from a distinct path; it also checks both exports are readable and the temp root is empty. Before the fix, `share-concurrency-red2.log` showed the same `session.html` path for both processes and `ENOENT` for the second read.

OS cleanup failures remain outside the parity proof, as noted above.

## Re-pin 4d836f6c5: whole-module audit

**VERIFIED (source lock):** `share-gist.ts` is pinned to `4d836f6c5657731e17a785587a5e31c35072e7e0`; it has no `delta-lock.json` entry. Its current exported functions are `createSessionGist` and `shareSessionAsGist`; `ghUnavailableReason` and `uploadSessionGist` are private helpers.

- `ghUnavailableReason` → shared `check_gh_status`: maps a `gh auth status` spawn error and a nonzero exit to distinct frozen errors. The existing `share_commands_match_frozen_frames_and_private_effects` matrix covers missing CLI and authentication failure.
- `createSessionGist` → shared `create_session_gist`: checks availability, then returns `{url, gistUrl}` from `upload_session_gist`. `rpc-info.ts` and native `rpc_mode/info.rs::share_session_response` call it without a signal and return only `url`; `rpc_share_session_uses_frozen_gh_flow_and_viewer_url` proves the RPC response.
- `uploadSessionGist` → shared `upload_session_gist`: checks cancellation before creating a private `pi-share-*` directory, after exporting `session.html` and after `gh gist create --public=false` completes. The upload uses the live child handle to send SIGTERM, waits for child exit and pipe EOF, and removes the directory after export/upload success or failure. The existing frozen matrix and concurrent marker test cover auth, upload, cancellation and isolation. `share_command_displays_and_cancels_loader_during_export` also checks a pre-aborted signal skips the exporter, and cancellation during export skips the uploader.
- `shareSessionAsGist` → `InteractiveMode::handle_share_command_with_program`: checks `gh`, mounts and focuses the loader before calling the shared exporter/uploader, restores the editor once, reports cancellation, and shows the gist URLs on success. All upload failures, including an absent gist ID, show the exact `Failed to create gist: ` prefix. `share_command_displays_and_cancels_loader_during_export` and `share_command_reports_missing_gist_id_with_failure_prefix` reproduced both discrepancies (native RED: `/tmp/pi-rust-repin4/fix5-share/share-red.log`). `share_export_failure_message_matches_frozen_gist_error_text` retains the export-error text proof.

**VERIFIED (Rust, 2026-11-28):** `pi-coding-agent-interactive --lib share_` passes 8/8, including both new native regressions, the frozen share matrix, concurrency isolation, mutable-TMPDIR behavior, TUI success and export-error text. `rpc_share_session_uses_frozen_gh_flow_and_viewer_url` passes 1/1 in `suite_modes`. The missing-ID regression passes again after the Clippy-only borrow correction. Logs: `/tmp/pi-rust-repin4/fix5-share/{share-red,share-green,share-parse-final-green,rpc-share-green}.log`. The shared helper now propagates cleanup failures through the normal catch boundary; OS cleanup-failure error shapes remain an approved runtime-fault gap.
