# Supervisor request-evaluation traceability

Pinned source: `packages/coding-agent/src/supervisor/request-evaluation.ts` at `258073c32c31095f6c887f64585f3820893aa130`. **VERIFIED:** the source diff from `4f9e6f8a4` adds this module and deletes `supervisor/main.ts`; the Rust implementation is in `crates/pi-coding-agent-tools/src/supervisor/request_evaluation.rs` and is re-exported through `pi-coding-agent-core::supervisor`. [Contract](../../specs/supervisor-request-evaluation.md).

| Frozen export / branch | Rust implementation and proof |
|---|---|
| `evaluateAndCompleteSupervisorRequest` | `evaluate_and_complete_supervisor_request` records typed errors and sends the stored answer to the requester for completed or escalated requests. See the completion tests in the contract. |

Rust sends the exact instructions from the Supervisor session for goal continuations. The parser supplies `GENERIC_GOAL_CONTINUATION` if instructions are absent or blank. The interactive follow-up preview still recognizes that exact text.
