# internal-runner.ts traceability

Source: `packages/coding-agent/src/internal-runner.ts` at `258073c32c31095f6c887f64585f3820893aa130` (24 lines). Rust: `crates/pi-coding-agent/src/internal_runner.rs` and the `bin/pi.rs` entrypoint.

The bash runner body (`core/detached-bash-runner.ts`) is ported in `core::detached_bash_runner`; the pyrun runner bodies are owned by the pyrun slice. **VERIFIED (pinned source diff):** the current pin adds `PYRUN_SESSION_PROXY_MODE`, which awaits the bundled session proxy and returns handled. Rust dispatches this mode at the executable and `run_cli_entry` boundaries before the manifest-based runners.

Status: **done within the observable CLI contract**.

## Exported symbols

| TS symbol | Rust | Tests |
| --- | --- | --- |
| `runInternalDetachedRunner` | `run_internal_detached_runner`; proxy mode routes to `run_internal_pyrun_session_proxy` | `cli_entry.rs` and `bin/pi.rs` |
| — (`DETACHED_BASH_RUNNER_MODE`) | `DETACHED_BASH_RUNNER_MODE` | `each_mode_dispatches_to_its_runner` |
| — (`DETACHED_PYRUN_RUNNER_MODE`) | `DETACHED_PYRUN_RUNNER_MODE` | same |

The mode constants are imported from the runner modules in TypeScript. Rust re-exports `PYRUN_SESSION_PROXY_MODE` and handles it before ordinary manifest validation, matching the source's special no-manifest branch.

## Branches

| # | Branch | Test |
| --- | --- | --- |
| 1 | `args[0]` is neither mode → `false` (not handled) | `other_argv_is_not_an_internal_runner` |
| 2 | missing `args[1]` → throw `Internal detached runner ${mode} requires a launch manifest path` | `missing_manifest_throws_the_exact_message` |
| 3 | bash mode → `runDetachedBashRunner(manifestPath)` | `each_mode_dispatches_to_its_runner` |
| 4 | pyrun mode → `runDetachedPyrunRunner(manifestPath)` | same |
| 5 | runner success → handled, no exit code | `success_does_not_create_an_error_file` |
| 6 | runner failure → write `<manifest>.runner-error` with `message + "\n"` and mode `0o600`, `exitCode = 1`, still handled | `runner_failure_writes_a_private_runner_error_file` |
| 7 | session-proxy mode → await the proxy without a launch manifest | `pyrun_session_proxy::named_sessions_reuse_context_and_isolate_other_names` exercises the real `pi` executable |

## Deviations

- **Error message** — TypeScript writes `error.stack ?? error.message`; Rust hosts return a
  message only, so the stack line is absent.
- **`process.exitCode`** — returned as `InternalRunnerOutcome::exit_code` for the binary
  bootstrap to apply.
- **`writeFileSync` mode** — `OpenOptions::mode(0o600)` on Unix matches the source's creation
  mode; an existing file keeps its own mode in both implementations.

## Proof

**VERIFIED (Rust):** `cargo test -p pi-coding-agent --test cli_entry` passes 10/10. `suite_extensions pyrun_session_proxy::named_sessions_reuse_context_and_isolate_other_names` passes 1/1 and starts the real `pi` executable (`/tmp/pi-rust-repin2/cli/logs/internal-runner-cli-entry-current-pin.log`, `/tmp/pi-rust-repin2/cli/logs/internal-runner-session-proxy-current-pin.log`).
- Bug-hunt fix (w28): an empty manifest argument is missing (`!manifestPath`); sidecar open failures use the Node `open` error text with the path. Tests `missing_manifest_throws_the_exact_message`, `runner_error_file_failures_use_the_node_open_error`.
