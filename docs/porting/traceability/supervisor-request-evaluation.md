# Supervisor request-evaluation traceability

Pinned source: `packages/coding-agent/src/supervisor/request-evaluation.ts` at `258073c32c31095f6c887f64585f3820893aa130`. **VERIFIED:** the source diff from `4f9e6f8a4` adds this module and deletes `supervisor/main.ts`; the Rust implementation is in `crates/pi-coding-agent-tools/src/supervisor/request_evaluation.rs` and is re-exported through `pi-coding-agent-core::supervisor`. [Contract](../../specs/supervisor-request-evaluation.md).

| Frozen export / branch | Rust implementation and proof |
|---|---|
| `createSupervisorInstructionEvaluator`, configured `supervisorModel` | `create_supervisor_instruction_evaluator`, `require_supervisor_models`, and `require_configured_supervisor_model`; configured, unknown, and unauthenticated model cases match the pinned module. **VERIFIED:** two focused differential tests pass. |
| Codex fallback selection and quota behavior | `codex_supervisor_providers`, `find_authenticated_supervisor_models`, and `evaluate_instruction_with_fallbacks`; provider order, quota-only fallback, no-auth error, thrown provider errors, stop reason, and abort boundaries are compared. **VERIFIED:** `stateless_instruction_evaluation_matches_frozen_provider_contract` passes. |
| Stateless provider options | `build_instruction_review_stream_options` and `build_instruction_review_request_options`; source comparison includes `cwd`, `cacheRetention: none`, low reasoning, headers, retry, timeout, websocket timeout, and signal. **VERIFIED:** included in the evaluator differential. |
| `createSupervisorInstructionReviewer` | `create_supervisor_instruction_reviewer`; pre-abort and exact decision parsing. **VERIFIED:** exercised by the veto differential; token parsing is also covered by `differential_supervisor_service.rs`. |
| `applySupervisorInstructionVeto` | `reviewable_instruction`, `apply_supervisor_instruction_veto`, and feedback helpers; goal-review scope, generic bypass, accept/reject, invalid output, review error, abort, hidden feedback, and feedback-send error. **VERIFIED:** current-pin differential passes. |
| `evaluateAndCompleteSupervisorRequest` | `evaluate_and_complete_supervisor_request`; error response, completed-row check, optional route, and persisted reply envelope. **VERIFIED:** success, evaluator failure, missing-route, and cancelled/no-reply cases match the source; the four focused current-pin differentials pass. |

## Re-pin e731bb033

**VERIFIED (pinned source diff + focused differential):** the current goal-continuation instruction is “Continue working toward the active goal. Ask questions and report blockers with ask_questions, not in plain text.” Rust uses this exact text as `GENERIC_GOAL_CONTINUATION`; `instruction_veto_matches_current_typescript_contract` passes 1/1 and confirms the text bypasses veto review. The new `goal-continuation.ts` row also changes the interactive follow-up preview to recognize the full instruction as a goal message; Rust matches the full text in `format_follow_up_preview`. **VERIFIED:** `interactive_mode::tests::follow_up_preview_matches_source` passes 1/1, as does the 1/1 instruction-veto differential.

## Re-pin e731bb033 request completion

The pinned source imports `GENERIC_GOAL_CONTINUATION` from `goal-continuation.ts` and sends the persisted reply when evaluation leaves the request either `completed` or `escalated`. Rust preserves the exact continuation and allows both statuses in `evaluate_and_complete_supervisor_request`. **VERIFIED:** `differential_supervisor_instruction_veto::request_evaluation_completes_and_routes_replies_like_current_typescript` and `supervisor_session::escalated_question_opens_tui_panel_and_cancel_sends_no_reply` pass. The latter proves the escalated question remains available to the Supervisor panel while the asking runtime receives its escalation response.

No dependency was added. Tests that imported the deleted `supervisor/main.ts` were retired or replaced with current-pin request-evaluation and session-bound extension behavior tests. See [Supervisor-session traceability](supervisor-session.md).
- Bug-hunt fix (w45): an empty `supervisorModel` setting falls back to the authenticated default models (frozen `if (configured)`). Test `configured_supervisor_model_matches_frozen_selection_and_auth_errors`.
