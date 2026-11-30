# server-question-utils.ts

Source: `packages/coding-agent/src/cli/server-question-utils.ts` at pin `4d836f6c5`.

| Frozen export / branch | Rust mapping | Proof |
| --- | --- | --- |
| `questionStoreHost` | `question_store_host`, `load_server_question_settings` | `question_store_host_and_control_center_match_frozen_settings` checks the local-host fallback and a configured remote host. |
| `controlCenter` | `control_center` | The same test checks the local control DB path and session ID, then checks that a remote Supervisor host has no local center. Both paths load settings with project trust disabled. |
| `makeQuestionSummary` | `make_question_summary` | `stored_question_projection_and_answer_comparison_match_frozen_source` compares open and answered entries, including optional answers and `answeredBy`. |
| `questionUpdates` | `question_updates`, `direct_question_summary` | `stored_and_direct_question_updates_match_frozen_source` compares a stored agent request followed by direct pending and answered worker questions; it also verifies that a remote store omits stored entries. |
| `questionSummaries` | `question_summaries` | The same test compares the pending-only list in both host cases. |
| `sameAnswers` | `same_answers` | The projection test checks key-order independence, changed answers, and a missing left record. |

The three tests pass with the pinned TypeScript module through `TsOracle`. The Rust `WorkerQuestionView` borrows the question maps from the `Worker` shape in [server-command](server-command.md); it does not copy or own a second worker state.

## Re-pin 293fea626 — server lane

Pending direct summaries use `review:"supervisor"` when the RPC dialog was also sent to the Supervisor; otherwise `none`. Stored escalated entries still use `review:"escalated"`. The stored/direct local and remote-host comparison exercises the marker.

## Re-pin 2e79847ce — one listed question ID

Stored question summaries include only agent entries whose request payload has `inbox: true`; direct RPC dialogs remain listed separately. `stored_and_direct_question_updates_match_frozen_source` seeds both marked and unmarked escalations, plus direct `supervisor` and `escalated` dialogs, and compares the complete update and pending arrays with the pinned module. VERIFIED (2026-11-30): all three server-question utility differentials pass (`/tmp/pi-rust-repin6/session/final-escalated-worker-projection.log`).
