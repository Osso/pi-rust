# run-plan traceability

Source: `packages/coding-agent/extensions/run-plan/src/index.ts` at `4d836f6c5` (re-pin from `e731bb033`).
Rust: `crates/pi-coding-agent-extensions/src/bundled_extensions/run_plan.rs`.
Tests: `crates/pi-coding-agent/tests/bundled_extensions_run_plan.rs`.

| Source symbol / branch | Rust item | Proof |
| --- | --- | --- |
| `findNextPlanItem` (CRLF split; require nonblank item text) | `find_next_plan_item`, `unchecked_item_pattern` | differential blank item; `find_next_plan_item_skips_checked_items` |
| `activePlanEntryType` / `readPersistedActivePlan` (full reverse session history) | `ACTIVE_PLAN_ENTRY_TYPE`, `read_persisted_active_plan` | compacted-history behavioral test |
| `persistActivePlan` (object / null) | `persist_active_plan` | clear-state assertion plus bidirectional session proof: frozen null is appended and reopened by Rust; Rust null is reopened by frozen TypeScript |
| `resolvePlanFile` (`PLAN.md` default, `path.resolve`) | `resolve_plan_file`, `node_resolve` | differential relative and absolute path commands |
| `buildPlanPrompt` | `build_plan_prompt` | differential message text; `run_plan_prompt_names_the_selected_plan_for_initial_and_follow_up_items` checks both initial and settled prompts use `plan.file` |
| `planFileEnvValue` / clear+export `PLAN_*` | `plan_file_env_value`, `clear_plan_environment`, `export_plan_environment` | differential `env` steps |
| `submitNextPlanItem` (missing file, no item, followUp) | `submit_next_plan_item` | differential error/notify/message steps |
| `agent_settled` (after retries); deleted-plan stop/warning | registered settled handler | retry-boundary and file-deletion tests |
| `runPlan` idle gate, persist, editor clear | `run_plan` | differential blocked step |
| Reusing `/run-plan` with no unchecked items clears a previously persisted active plan | command handler and `persist_active_plan` | `run_plan_persists_cleared_state_when_reused_command_finds_no_items` asserts the null persistence entry and no follow-up message |
| `completeMarkdownFiles` (session CWD, localeCompare) | `session_cwd`, `complete_markdown_files` | differential completion while process CWD differs |
| `session_start` / `agent_settled` handlers | factory handlers | differential event steps |
| `run-plan` command metadata | `register_command` | registration differential |

Approved deviation (2026-10-18): `process.env` mutation uses
`pi_js_compat::process_env` because edition 2024 makes `std::env::set_var` unsafe and
the workspace forbids unsafe code. Child spawns build their environment from
`process_env::vars()`, so `PLAN_*` reaches bash/tool children.

## Re-pin proof (2026-11-26)

VERIFIED: `bundled_extensions_run_plan` passes all six tests: the frozen differential, blank-item parsing, settlement after an aborted/retried attempt, bidirectional cleared-plan persistence, deleted-file stop behavior, and restoration from before a compacted loaded slice. The differential starts the extension with `session_start`, dispatches `agent_end` without advancing, then dispatches `agent_settled`; it also checks absolute paths and completions while the process CWD differs from the session CWD. Logs: `/tmp/pi-rust-repin3/cli-ext/run-plan-target-bidir-final.log`.

The retry-boundary test drives the two lifecycle events directly. It verifies the plan does not advance after `agent_end`, then marks the retried item complete and verifies `agent_settled` submits the next item. It does not run a live model or a full headless process retry loop.

## Re-pin proof (2026-11-27)

`buildPlanPrompt` now names `plan.file` in both instructions. The behavioral test selects `ALT.md`, checks its initial prompt, marks its first item complete, and checks the follow-up still names `ALT.md`. The full current-pin differential covers the extension's prompt output. Proof log: `/tmp/pi-rust-repin4/misc/run-plan-focused.log`.

## Native paths and environment

`process.env` mutation uses `pi_js_compat::process_env` because edition 2024 makes `std::env::set_var` unsafe and the workspace forbids unsafe code. Child spawns build their environment from `process_env::vars()`, so `PLAN_*` reaches bash/tool children. The extension captures `ctx.cwd` on `session_start` for completions; completion no longer depends on process CWD. `node_resolve` matches `path.resolve` for relative and absolute file arguments.
