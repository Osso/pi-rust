# coding-agent architect traceability

Original companion-module port source: `packages/coding-agent/src/architect/*.ts` at `532f7d12cd19235081bd4d6e425bde185652d86f`; current re-pin comparison is `4f9e6f8a4` → `258073c32`.
Rust: `crates/pi-coding-agent/src/architect/` (`prompt.rs`, `observer.rs`, `project_spec.rs`, `main.rs`).
Focused tests: `crates/pi-coding-agent/tests/architect.rs`, `tests/differential_architect_request_loop.rs`. Main-module successor audit below uses the common pin; historical mappings for the companion modules remain above.

## prompt.ts

| TypeScript source | Contract | Rust and proof |
|---|---|---|
| `ARCHITECT_SYSTEM_PROMPT` | exact system prompt | `ARCHITECT_SYSTEM_PROMPT`; re-pin 258073c32 removes the `broadcast` instruction and retains the global shared-channel restriction; Rust text matches the current source |
| `buildArchitectPrompt` | three instruction lines + compact observation JSON in `{reason, requests, sessions}` order, `\n\n` joined | `build_architect_prompt`; `prompt_serializes_the_observation_after_the_bounded_instructions` + differential `differential_architect_prompt` |

## observer.ts

| TypeScript source | Contract | Rust and proof |
|---|---|---|
| `ARCHITECT_SESSION_ID`, `ArchitectSessionSnapshot`, `ArchitectChannelMessage`, `ArchitectObservation` | wire shapes and key order | same-named types |
| `snapshotArchitectSessions` | copy + `localeCompare` id sort | `snapshot_architect_sessions` |
| `createArchitectObservation` | requests win; unchanged sessions → undefined | `create_architect_observation`; four observation tests |
| `readArchitectSnapshot` | read-only DB, newest metadata per pid, live health, exclude architect/subagents, limit 20 | `read_architect_snapshot`; `keeps_the_deterministic_newest_live_metadata_row_per_session_id`, `keeps_the_most_recently_registered_main_session_per_live_process`, `missing_control_database_returns_empty_without_creating_it` |
| `ArchitectObserver` | per-observer claim token, snapshot reader injection, claim/renew/complete | `ArchitectObserver`; `observer_reads_a_snapshot_on_every_observation` |

## project-spec.ts

| TypeScript source | Contract | Rust and proof |
|---|---|---|
| `readProjectSpec` | relative `.md` inside `docs/specs`, canonical containment | `read_project_spec`; `project_spec_reads_only_markdown_inside_docs_specs` |
| `findProjectRoot` | nearest ancestor with readable `docs/specs/README.md`, exact error; invalid UTF-8 does not hide the root | `find_project_root`; `project_spec_reports_a_missing_spec_index`, `project_spec_replaces_invalid_utf8_in_index_and_content` |
| `readProjectSpec`, common pin project-spec.ts:30,37 | `readFile(..., "utf8")` replacement decoding for spec and index bytes | `project_spec_replaces_invalid_utf8_in_content_with_valid_index`, `project_spec_replaces_invalid_utf8_in_index_and_content`; RED `/tmp/utf8-architect-red.log`, GREEN `/tmp/utf8-architect-green.log` |
| `registerArchitectProjectSpecTool` | tool registration | `register_architect_project_spec_tool` / `architect_project_spec_tool_definition`; `project_spec_tool_registration_reads_specs_and_reports_paths` |

## main.ts

Whole-module common-pin audit: `4f9e6f8a4c0065d81b10e7177b28d5082f0bc30d`, 309 lines, completed 2026-10-25 under the lighter-proof rule.

Re-pin `4f9e6f8a4` → `258073c32`: `runArchitectService` no longer selects the Architect-only rules directory, so the standard Main scope applies. The gate is named `blockArchitectRestrictedTool`; `broadcast` is neither excluded nor blocked, while `channel_post` and `list_sessions` remain blocked. The prompt drops the broadcast instruction but keeps the global shared-channel restriction. A native loader test fails with the prior Architect scope and asserts shared + Main rules with Architect/Supervisor sentinels present.

| TypeScript source | Contract | Rust and proof |
|---|---|---|
| `OBSERVER_INTERVAL_MS`, `REQUEST_CLAIM_RENEW_INTERVAL_MS`, `ARCHITECT_SESSION_ID`, `ARCHITECT_EXCLUDED_TOOL_NAMES` | exact constants | same-named constants; `ARCHITECT_RULES_SCOPE` is removed because service uses the default Main scope |
| `ArchitectConsolePromptQueue` | FIFO + waiter wake + interval wait | `ArchitectConsolePromptQueue`; `console_prompt_queue_is_fifo_and_wakes_waiters` |
| `createArchitectConsoleSnapshot` | service/session/cwd/generation/branch | `create_architect_console_snapshot`; `console_snapshot_and_settings_match_the_service_contract` |
| `createArchitectSettingsManager` | in-memory read-only sandbox | `create_architect_settings_manager`; same test |
| `createArchitectMultiAgentStore` | metadata attachment, archive, store restore | `create_architect_multi_agent_store` |
| `completeSentArchitectRequest` | `architect-request:` thread id, safe integer ≥ 1, main target | `complete_sent_architect_request`; `completes_only_targeted_architect_request_threads` |
| `blockArchitectRestrictedTool` | block `channel_post` and `list_sessions`; do not block `broadcast` | `block_architect_restricted_tool`; `blocks_architect_restricted_tools` checks both restrictions and broadcast availability |
| `runArchitectCycle` | skip without observation, renew every 30s while prompting, cancel renewal on completion/error | `run_architect_cycle`; `architect_cycle_prompts_only_when_an_observation_exists`; native renewal failure RED→GREEN |
| `createArchitectStopHandler` | idempotent stop, abort, 5s force exit | `create_architect_stop_handler` |
| `waitForArchitectInterval` | 30s or abort | `wait_for_architect_interval` |
| `runArchitectServiceLoop` | console lifecycle + cycles + prompt drain | `run_architect_service_loop` |
| `createArchitectConsoleServer` | resident console host: snapshot, prompt queue, session subscription | `create_architect_console_server`; `console_server_exposes_the_architect_snapshot_and_prompt_queue` |
| `openArchitectSession` | prepare the resident file, open existing or create fixed-id session | `open_architect_session`; shared prepared-resident/session-manager proofs |
| `runArchitectService` | HOME nullish cwd, resident open, auth.json + models.json registry, exact sol lookup/error, mailbox callbacks + bwrap + spec/gate/prompt extension, observer role/default Main rules/excluded tools/high thinking, console and signal lifecycle | `run_architect_service`; whole wiring audit plus existing console-server/request-cycle tests and `architect_service_uses_the_default_main_rules_scope` |

## Re-pin 258073c32 proof

RED before the service change: the new rules-scope test loaded `shared rule` + `architect rule` under the old explicit `RulesScope::Architect`, instead of the expected Main rules (`/tmp/pi-rust-repin2/cli/logs/red-architect-rules-scope.log`). After removing that override, `cargo test -p pi-coding-agent --test architect` passed 21/21, including the Main-scope sentinels, restricted-tool gate, and prompt assertions. `cargo clippy -p pi-coding-agent --all-targets -- -D warnings` passed. The Rust system prompt equals the pinned TypeScript literal exactly (1,859 characters). **UNVERIFIED-host:** the TS oracle was not run because this host has Node v26.13.0, not required v26.11.1.

## Successor proof

Audited the entire main module, including FIFO prompt drain/abort ordering, queue wake/interval behavior, metadata attachment/archive/store restore, Number/safe-integer request completion, exact global-tool block reasons, stop idempotence and 5s force exit. The parent now supplies the frozen AuthStorage/ModelRegistry SDK service wiring; the former ModelRuntime blocker is gone. Current `AgentSession::abort` has no Err branch, so the stop callback cannot lose a returned failure on the frozen runtime path.

Fixed a silent renewal failure: a request-renewal error now returns through the existing cycle/service Result instead of being discarded in a spawned task. The pending prompt and timer end with the failed cycle. Native `architect_cycle_reports_request_renewal_failure_during_prompt` reproduces the real 30s boundary and retains the raw UTF-16 error. Frozen timer exceptions are fatal to the service; no retry or fallback is added.

Proof logs `/tmp/runtime-successor-{architect-final,architect-cycle-final,architect-lossless}.log`: 18 native tests PASS; existing frozen request-cycle differential PASS; four lossless architect tests PASS. Existing frozen prompt differential also passed (`architect-cycle.log`). No live provider or new differential/matrix.

- GAP: malformed/adversarial inputs, timer/numeric extremes, exceptional signal-registration/OS faults and Node scheduling/handler-runtime oddities use the approved input/runtime gap; exact UTF-16 carriers remain.
- Live provider turns are not exercised; source wiring is audited and existing isolated SDK/console/request-cycle proof is used, per lighter proof.

## Discrepancies

- DISCREPANCY (preserved frozen catalog bug): the default tracked model catalog has no `openai-codex/gpt-5.6-sol`, so default service startup rejects with `Pi Architect requires openai-codex/gpt-5.6-sol`. A user models.json can supply it. No model fallback or catalog supplementation is added.
- Bug-hunt fix (w49): `readProjectSpec` canonicalizes the discovered project root like frozen `realpath(findProjectRoot())`, so a symlinked project cwd reads its specs. Test `project_spec_reads_through_a_symlinked_project_cwd`.
- Bug-hunt fix (w50): `readProjectSpec` realpath/readFile failures use the Node fs error text (`ENOENT: no such file or directory, realpath '<path>'`) via `pi_js_compat::node_fs`. Test `project_spec_reports_a_missing_spec_like_node_realpath`.
