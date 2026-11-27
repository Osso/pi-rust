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
