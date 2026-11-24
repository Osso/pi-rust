# agent-session-restriction-recovery.ts

Pin: [source-lock](../source-lock.json). Contract: [Codex restriction recovery](../../specs/provider-restriction-recovery.md). Provider request and validation parsing are mapped in [provider-restriction-recovery.ts](provider-restriction-recovery.md).

| Source behavior | Rust path | Proof |
|---|---|---|
| `readStoredContext`, `loadContext`, `saveContext`, `recordUserRequest`; explicit-input and supervised-main gates | `AgentSession::read_stored_codex_restriction_context`, `load_codex_restriction_context`, `save_codex_restriction_user_request`, `record_codex_restriction_user_request` | `codex_restriction_context::records_original_native_text_before_auth_failure_only_for_explicit_supervised_main_input`; `handled_input_does_not_record_and_transformed_input_records_pre_transform_text`; cross-reader test below |
| `readMessages`, `canApplyAdvice`, `requestAdvice`, `abort`; model/message/session/request/goal/pending-input guards | `read_codex_restriction_identity`, `can_apply_codex_restriction_advice`, `request_codex_restriction_advice`, `abort_codex_restriction_advice` | Actual-source 23-scenario matrix; nine independently delayed advice mutations/cancellations |
| `displayBlocked`, `startValidation`, `cancelValidation`, `finishValidation`, `prepareRecovery` | `display_blocked_codex_restriction`, `start_codex_restriction_validation`, `cancel_codex_restriction_validation`, `finish_codex_restriction_validation`, `prepare_codex_restriction_recovery` | Actual-source matrix; six independently delayed validation changes without overwriting newer tools |
| `willRetryAfterAgentEnd`, `cancelValidationForTurn`, `markToolsReplaced`, attempt reset and cleanup | `codex_restriction_retry_after_agent_end`, `handle_post_agent_run`, `apply_active_tools`, abort/dispose/input-reservation callsites in `agent_session.rs` | Actual-source agent-end fields; four timeout/abort combinations followed by a fresh human request |

## Whole-module proof

VERIFIED: `restriction_execution_matches_frozen_session_scenarios` runs 23 cases through the pinned `agent-session.ts` harness and compares requester inputs, persisted context keys and text, tool sets, provider calls, session messages, agent-end continuation and retry outcomes. The cases cover allowed, denied, malformed and blocked advice; tool-bearing validation; transient, quota and overflow outcomes; repeated restrictions; stale model/message/request/goal state; metadata and supervisor-status changes; cancellation; queued input; and tool-revision changes.

VERIFIED: `restriction_context_entries_are_readable_across_frozen_and_native_sessions` seeds Rust with a context record written by frozen TypeScript, then seeds the frozen session with a context record written by Rust. Both readers use the stored `userRequest`. The matrix also compares field order and persisted context content. The native input tests cover exact original text, UUID creation, source filtering, handled input and transformed input.

The frozen validation `willRetry` predicate does not check the active-tool revision. Therefore `validationToolChange` and `validationSameTools` can report `willRetry=true`, while the later revision guard prevents an operative request. The matrix preserves this frozen behavior.

Focused proof: `cargo test -p pi-coding-agent --test agent_session restriction_ -- --nocapture` (5 passed); `cargo test -p pi-coding-agent --test suite_session_1 codex_restriction_context -- --nocapture` (2 passed); targeted Clippy and `cargo fmt --all -- --check` pass. Parent owns final integration verification.

VERIFIED: approved 2026-10-21 Agent.state reference-identity representation gap: frozen reassignment of the same model object keeps advice valid, but the owned Rust `Model` API cannot distinguish that pass-back from a replacement; `Agent::set_model` advances the generation and invalidates advice. Do not add a model identity carrier or API for this case.
