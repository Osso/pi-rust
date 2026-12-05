# Native Sketchy module trace

Contract: [native Sketchy](../../specs/native-sketchy.md). This is a local native user-extension port, outside the frozen Pi source inventory. Status: implemented; bounded disposable comparator passed at `163a76e3d` (recorded in [comparison proof](../sketchy-comparison-proof.md)); no production or full end-to-end claim.

## Reference and retained dependency

- Engine: `@ddkbs/sketchy` 0.2.0, `https://github.com/ddkbs/sketchy.git` at `c2fe8d53d0fbed92aa30be6585a18d3d8655b852`. Production root is exactly `/home/osso/Repos/sketchy`; `Engine::new` does not select another root or check the revision. The engine owns compact parsing, patching, scene filling, part catalog, figure diagnostics, layout and HTML embedding. It requires a working `node` on PATH, built `dist/` modules and their dependencies/parts data, and `build/standalone.html`. Package minimum Node is 20; the comparator also needs Node with native TypeScript stripping support. `SKETCHY_EDITOR` is read at extension initialization and passed to the engine's editor parser.
- VERIFIED 2026-12-03: disposable `target/sketchy-reference/engine` is at the reference commit; the live root is at `b5cb4a4de788671c630a5f50d03dc8e7ebeb3230` (0.3.0). This is a production assumption mismatch, not evidence of compatibility. No production changes made. Correction 2026-12-05: the installed wrapper and its engine root are on aso (`~/.config/pi/agent/extensions/sketchy/index.ts`, SHA-256 `843aef44…`; aso reported `~/Repos/sketchy` at the reference commit `c2fe8d5` with `dist/` and `build/` on 2026-12-03). The `b5cb4a4` (0.3.0) checkout is agent-server's `~/Repos/sketchy`, a `github-scan` clone: unbuilt and not loaded by any agent-server settings. It is not the production root.
- Private reference: `target/sketchy-reference/sketchy-installed.ts` (untracked local snapshot of the installed `extensions/sketchy/index.ts` wrapper); SHA-256 `843aef44635c5480d4afab4241bfae04f47fa6589e72ff899281193f9f3c9f01`, verified locally. This file is not distributed in the repository. Recover the exact snapshot from the private source holder if absent; a newer installed wrapper is not a substitute. The usual home path `/home/osso/.config/pi/agent/extensions/sketchy/index.ts` was absent at this checkpoint.

Prompt assets under `crates/pi-coding-agent-extensions/src/native_user_extensions/sketchy/` are exact exports from the pinned `patterns.ts` (MIT; `patterns.LICENSE`). VERIFIED SHA-256:

| Asset | SHA-256 |
|---|---|
| `compact_instructions.txt` | `75357097868277ea2474f660ede3af38987c9c166edf966c4f61bfdb2e777529` |
| `compact_syntax.txt` | `7e6e2c0167e3cf7ed37b43e2da0826f1a8b76e66611653fa7ec2e5106c0d5d3a` |
| `edit_syntax.txt` | `9d3f46ee5ce5b98c25c37f6e5f463d603f60fe878cfc46ed207b4198a25a1251` |

## Proof matrix

Test sources inspected; the comparator result is recorded separately in the [comparison proof](../sketchy-comparison-proof.md). Unit test pass status was not independently established by this documentation checkpoint. Unit test paths below are relative to the Sketchy module directory unless otherwise specified.

| Surface / branch | Existing behavioral assertions | Evidence level |
|---|---|---|
| Hidden factory and manifestless directory identity, unrelated entry rejected | `crates/pi-coding-agent-tools/src/core/extensions/native_identity_tests.rs`: `manifestless_directory_entry_keeps_its_extension_name` | Native test, registered dummy factory |
| Schema, result text/details, export bytes/session filename, browser failure notes | `mod.rs`: `schema_bytes_follow_typebox_object`, `result_details_and_visible_render_text_follow_installed_wrapper`, `exports_unchanged_standalone_html_to_each_session_file`, `browser_failure_notes_select_stderr_stdout_or_exit_code` | Native tests |
| Engine bounds/missing modules; render, patch, failed removal, part detail/miss, prompt exports, cached template failure with advanced layout | `engine_tests.rs`: `output_bound_rejects_extra_bytes`, `missing_engine_reports_failure_and_does_not_succeed`; ignored `real_engine_render_patch_and_search`, `pinned_prompt_descriptions_match_engine_exports`, `template_failure_advances_layout_and_remains_cached` | Native and pinned-engine tests |
| Viewer token checks, 403/404, policy/body, multiple clients, reload, disconnect, heartbeat, shutdown | `viewer_tests.rs`: `viewer_authenticates_every_route_and_serves_exact_html_policy`, `viewer_reloads_all_clients_tracks_disconnects_and_closes_listener`, `viewer_sends_heartbeat_and_drop_closes_listener` | Native socket tests |
| Actual discovery, edit before sketch, five part queries, stepped diagram, edits and failed edit retaining export, circuit, exact standalone HTML, live HTML and selected headers, token rejection, SSE messages, browser argv, command notices and shutdown | `crates/pi-coding-agent/tests/sketchy_parity.rs`: ignored `compare_installed` → `native_scenarios`; `oracle/sketchy-wrapper-oracle.mjs`, tracked `oracle/fixtures/sketchy-cases.json` | Recorded pass at `163a76e3d` for the listed fixtures. Browser is a fake, not a rendering proof. |

## Re-verification 2026-12-05

Reference engine rebuilt under `target/sketchy-reference/engine` from `c2fe8d5` with `npm ci --ignore-scripts`; lockfile, `build/parts.json` and `build/standalone.html` hashes match the comparison proof (Node v26.13.1, npm 12.2.3). Wrapper copied from aso, SHA-256 `843aef44…`. Results: `native_user_extensions::sketchy` 9 passed (3 ignored); ignored engine tests 3/3 (`real_engine_render_patch_and_search`, `pinned_prompt_descriptions_match_engine_exports`, `template_failure_advances_layout_and_remains_cached`); `manifestless_directory_entry_keeps_its_extension_name` 1/1; `compare_installed` 1/1.

Live browser proof `sketchy_parity::live_viewer_child` (ignored; the cargo runner has no host network). Run the test binary under `bwrap` with the `sandbox()` mounts but a shared network, a recording `browser-cli` first on PATH, and `SKETCHY_TEST_MOUNT=1`/`SKETCHY_TEST_ARTIFACTS=<dir>`. It writes `<dir>/url`; touch `<dir>/edit`, then `<dir>/stop`. Observed with the real `browser-cli`: the fixture scene rendered (one SVG; Client, API, Database, Service group, two steps) under the served CSP; after the edit the same tab showed API v2, Cache and the lookup link through SSE; `browser.jsonl` held exactly one `--session <id>:sketchy open <url>` call; after shutdown the port refused connections and the export (378,447 bytes) rendered from `file://`.

## Disposable parity procedure

From the Pi Rust repository root, prepare only the disposable reference, not the production root. If the engine directory is absent, create it with the following commands (requires access to upstream and available npm dependencies):

```sh
mkdir -p target/sketchy-reference
git clone https://github.com/ddkbs/sketchy.git target/sketchy-reference/engine
git -C target/sketchy-reference/engine checkout --detach c2fe8d53d0fbed92aa30be6585a18d3d8655b852
(cd target/sketchy-reference/engine &&
  npm ci --ignore-scripts --no-audit --no-fund --fetch-retries=0 --fetch-timeout=12000 &&
  npm run build:parts && npm run build:server && npm run build:viewer)
```

The [comparison proof](../sketchy-comparison-proof.md#reference-identity) records the verified lockfile, catalog and standalone HTML hashes, tool versions and successful build commands. Supply the private wrapper at the exact path above, verify its hash and the reference revision. Use the prepared frozen Pi checkout `/home/osso/.worktrees/pi-rust-source-57306b4d8` with resolvable `typebox` (override via `PI_TS_SOURCE` if needed). Linux user namespaces, `bwrap`, `curl`, Python 3, Node, Cargo and the repository's mandatory test runner must be available.

```sh
sha256sum target/sketchy-reference/sketchy-installed.ts
git -C target/sketchy-reference/engine rev-parse HEAD
cargo test -p pi-coding-agent-extensions --lib native_user_extensions::sketchy
cargo test -p pi-coding-agent-extensions --lib native_user_extensions::sketchy::engine::tests -- --ignored
cargo test -p pi-coding-agent-tools --lib manifestless_directory_entry_keeps_its_extension_name
cargo test -p pi-coding-agent --test sketchy_parity compare_installed -- --ignored --exact
```

The comparator verifies the wrapper hash, substitutes the frozen TypeBox import, mounts the reference engine read-only at the production path inside bubblewrap, uses private HOME/XDG state and empty editor setting, and records TS results before running the native child under the same engine mount. The fake browser records arguments only. The native child uses real local HTTP/SSE requests and normalizes session ID, dynamic viewer URL and export path. Do not run `native_scenarios` directly or bypass the cargo runner. The comparator does not certify all input patterns, raw HTTP bytes, actual browser rendering or a different engine revision. Setup commands are documented, not executed at this checkpoint.

## Execution limits and transport differences

- `engine.rs`/`engine.mjs`: lazy reusable Node child, serialized JSONL exchanges, 32 MiB request including newline, 64 MiB response, 64 KiB stderr reader, 60-second exchange timeout (not a total tool deadline). A dropped in-flight exchange or transport/decode failure discards the child; engine-level errors retain it. Modules, parts and template promises cache successes and failures until child replacement. No separate engine sandbox is provided by the wrapper; production uses the process environment and filesystem permissions. The tool abort signal is forwarded to the 15-second browser open, not explicitly to engine execution; dropping the in-flight future kills the child.
- `viewer.rs`: Rust HTTP/1.1 transport replaces Node HTTP. Loopback only, 24 random bytes as hex token, token required for all routes; tokens are bearer URLs, not user authentication. Native ordinary responses close connections and supply explicit content length; SSE uses chunked framing, with bounded final-chunk write on shutdown (1 second). Node's automatic headers/date, keep-alive handling, parser/error responses, URL normalization and disconnect timing are not reproduced byte-for-byte. Native request header reading has a 16 KiB limit check before a complete delimiter; no claim of exact Node parser or request-method parity. SSE client queues are unbounded; no global client or rendering-memory limit is claimed. Semantic GET/SSE behavior is the comparator target, not transport identity.
- Scene/layout is extension-instance memory; shutdown retains only the HTML export. UTF-8 scalar tool inputs are required by the bridge; exotic JS values and lone surrogates are not claimed equivalent. No certification of production installation, remote access, real browser rendering or engine revision drift.
