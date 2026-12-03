# Native regex-replace

Sources: `/home/osso/.worktrees/pi-rust-ext-sources/regex-replace/{extensions/regex-replace.ts,src/pi/json-cli-runner.ts,src/pi/regex-replace-tool.ts}` (user-supplied snapshot); installed helper selection: `/home/osso/Projects/claude/regex-replace-mcp/extensions/regex-replace.ts`.
Rust: `crates/pi-coding-agent-extensions/src/native_user_extensions/regex_replace/`.
Contract: [native regex-replace](../../specs/native-regex-replace.md).

Whole-module audit covers all three supplied files in the snapshot. Helper selection follows the installed TypeScript entry instead: it uses `join(homedir(), ".local/bin/regex-replace-json")` at load time. Rust uses `pi_js_compat::node_os::homedir` and `node_join`, with no alternate helper path. `ExtensionRegistry::register_hidden` registers `<native:regex-replace-pi-tool>` through the normal registry setup.

| Source features | Native implementation | Behavioral proof (in `native_user_extensions.rs`) |
| --- | --- | --- |
| factory, exact schema/metadata, execute | `mod.rs` | `schema_and_prompt_contract`, path-driven fixture load |
| installed helper selection | `mod.rs` | `native_regex_replace_isolated_fixture`, `installed_regex_replace_dry_run_and_apply` |
| request-file transport, cwd, cleanup, stderr/status and JSON validation | `cli_runner.rs` | `plans_applies_and_cleans_request_files`, `errors_and_precancelled_signal`, `planning_abort_and_malformed_json_fail_without_apply` |
| operation mutex, defaults, one `@` removal, dry run, sorted unique targets, shared file queues | `operation.rs` | `dry_run_and_explicit_limits`, `plans_applies_and_cleans_request_files`, `file_queue_and_operation_mutex_preserve_order` |
| cancellation before planning, planning cancellation, uncancellable apply | factory / transport | `errors_and_precancelled_signal`, `planning_abort_and_malformed_json_fail_without_apply`, `apply_ignores_late_abort` |
| output, JSON-byte-bounded details, render call/result, coloring, pluralization, partial and invalid details | `presentation.rs` | `bounds_output_and_render_details`, `plans_applies_and_cleans_request_files`, `renderers_keep_call_summary_diff_and_error_text` |

Helper path RED: with the fake helper only in a temporary `HOME`, native tool execution failed with `ENOENT` at the old package-relative path. GREEN: nine fake-helper cases pass in a child process with its own `HOME` and per-case work directories. They cover process spawning, JSON-file exchange, cleanup and mutation queues.

Real-helper proof: `installed_regex_replace_dry_run_and_apply` loads the native tool in a temporary cwd. It verifies that dry-run leaves the input bytes unchanged and apply writes the expected bytes. This opt-in test requires the real executable. For Cargo's isolated runner, copy the installed helper with its execute permissions to `home/.local/bin/regex-replace-json` under a private `PI_TEST_SANDBOX_DIR`, then run:

```text
cargo test -p pi-coding-agent --test suite_extensions native_user_extensions::installed_regex_replace_dry_run_and_apply -- --ignored --exact
```

The installed helper was tested as a byte-identical copy in that private home; the host installation was not changed.

Original port checkpoint proof: nine regex-replace tests and the disable-broadcast regression passed (10/10). `cargo check -j3 --workspace --all-targets`, `cargo fmt --check`, `cargo clippy -j3 -p pi-coding-agent-tools --all-targets -- -D warnings` and additional extensions all-target clippy pass. Source inventory passes unchanged at 686 rows / 186679 lines. Manual changed-Rust readability audit found no remaining algorithmic nesting or complexity issues; schema/registration records remain declarative. Gate logs: `/tmp/native-regex-{check,fmt,clippy,extensions-clippy,test}.log`.

Recorded runtime gap: exceptional temporary-filesystem I/O failures use native error text; normal CLI stderr/status, JSON parse errors and protocol validation remain explicit.
