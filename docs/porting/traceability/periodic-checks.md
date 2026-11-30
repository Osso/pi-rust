# `periodic-checks` traceability

Source: `packages/coding-agent/extensions/periodic-checks/src/index.ts` at `e731bb033` (re-pin from `258073c32`).
Rust: `crates/pi-coding-agent-extensions/src/bundled_extensions/periodic_checks.rs`.

| Source behavior | Rust item | Proof |
|---|---|---|
| Parse checklist metadata through the shared frontmatter parser; accept a BOM and whitespace after either `---` delimiter; classify empty/non-mapping frontmatter as missing | `parse_checklist_interval` and `core::utils::frontmatter::parse_frontmatter` | Unit tests cover BOM, delimiter whitespace, empty/non-mapping metadata; runtime tests prove the scheduler arms and dispatches after one interval for BOM and whitespace cases |
| Require a nonempty `type`, safe positive integer `interval_seconds`, and a Node-compatible timer limit | `parse_checklist_interval` | Module unit tests cover valid limits, invalid values, and CRLF metadata |
| Discover the checklist at the Git root, or the current directory outside Git; query Git with a five-second timeout and bounded output | `query_project_root`, `run_git_rev_parse` | Module tests cover non-Git fallback, timeout termination, and the 64 KiB output cap; integration tests run against temporary Git repositories |
| Start the first timer after the configured interval, preserve the latest audit start across session starts, and retain the original schedule when status is read | `PeriodicChecks::start_timer`, `run_timer`, `notify_status` | `bundled_extensions_periodic_checks` covers countdown, late discovery, and restart scheduling |
| Gate audits on main-session mode, multi-agent store, required tools, session identity, project root, checklist existence, and live audit children | `audit_disabled_reason`, `enforce_dispatch_gate` | `bundled_extensions_periodic_checks` covers runtime/tool gating and live-child suppression |
| Register `/periodic-checks status|run`; dispatch a bounded report-only explore child and report failed dispatches without claiming success | `register_status_command`, `audit_prompt`, `assert_audit_dispatched`, `finish_spawn` | `bundled_extensions_periodic_checks` checks command output, spawn arguments, parent-session routing, and prompt restrictions |
| Stop scheduling on session shutdown or checklist removal; do not poll for restored files | `SchedulerState::stop_timer`, `enforce_dispatch_gate` | Module review; status/late-discovery integration tests |

## Re-pin proof (2026-11-26)

VERIFIED: `cargo test -p pi-coding-agent-extensions --lib periodic_checks::tests::` passes 10/10. `cargo test -p pi-coding-agent --test bundled_extensions_periodic_checks` passes 8/8, including both changed TypeScript scheduler cases. Strict all-targets Clippy passes for both touched crates. Logs: `/tmp/pi-rust-repin3/cli-ext/periodic-checks-unit-final.log`, `/tmp/pi-rust-repin3/cli-ext/periodic-checks-runtime-final.log`, `/tmp/pi-rust-repin3/cli-ext/periodic-checks-clippy-extensions.log`, and `/tmp/pi-rust-repin3/cli-ext/periodic-checks-clippy-agent.log`.

The pinned `main.ts` first-party factory list does not register this extension. The Rust module therefore exposes `periodic_checks_extension` without adding a default factory.
Bug hunt 2026-11-29: an unreadable checklist (for example a directory) reports the Node `readFileSync` text (`EISDIR: illegal operation on a directory, read`). Proof: `checklist_directory_reports_the_node_read_error`.
- Gap (w40): schedule status and advancement use a monotonic clock mapped once to wall time; a host wall-clock correction mid-session is not reflected (frozen reads `Date.now()`).
