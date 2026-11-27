# Supervisor service

Current pinned module: `packages/coding-agent/src/supervisor/service.ts` at `4d836f6c5`. Rust implementation: `crates/pi-coding-agent-tools/src/supervisor/service.rs`; the coding-agent module re-exports it. Model selection, veto evaluation, and reply dispatch are mapped separately in [request-evaluation traceability](supervisor-request-evaluation.md). [Contract](../../specs/supervisor-service.md).

| Frozen export / branch | Rust / proof |
| --- | --- |
| `SupervisorEvaluator`, `RunSupervisorRequestInput` | Native fallible evaluator, shared AbortSignal, durable request input. |
| Instruction reason/decision types, five reasons | Native enums; serialized values and fixed reason order compared with frozen. |
| `parseSupervisorInstructionReviewDecision` | Exact six-token table; all tokens plus padded/case/empty/non-string inputs. |
| `supervisorInstructionRejectionFeedback` | Five exact feedback strings. |
| `buildSupervisorInstructionReviewContext` | Stateless system prompt, one native user message, supplied fractional timestamp; raw UTF-16 differential. |
| `SUPERVISOR_REQUEST_POLICY` | Standing request policy for the Supervisor session system prompt, including the rule that active child-agent claims must match `payload.activeAgents` evidence. VERIFIED: exact current-pin differential passes. |
| `responseShapeForRequest`, `buildSupervisorPrompt` | Request prompt starts with `[Supervisor request]`, names the response shape and policy location, then serializes `deadlineAt`, `kind`, `payload`, `projectId`, and `senderSessionId` in source order. VERIFIED: all six request-kind prompts match. Log: `/tmp/pi-rust-repin2/ext-a2/supervisor-service-prompt-final2.log`. |
| `parseSupervisorResponse` and object/content/JSON helpers | Existing scalar/native parse differentials; Whole scalar/native parser branch audit; empty first text falls through exactly, nonempty invalid text does not. |
| `runSupervisorRequest`, `waitForEvaluation` and claim/deadline helpers | Six actual-source real-DB lifecycle differentials; cancelled/deadline/preemption priority, abort cleanup, and propagated rejection. |

Baseline RED reproduced at 26b5de0e5: `/tmp/runtime-services-red-supervisor-prompts.log` (pre-repin text vs cumulative-objective frozen text). New instruction exports RED E0432: `/tmp/runtime-services-red-supervisor-review-exports.log`. Prompt/helper GREEN at 992a263c8: all three service differential tests pass (`/tmp/runtime-services-green-supervisor-prompts.log`). The subsequent lifecycle/parser checkpoints complete the whole-module row.

## Lossless DB response boundary (2026-10-26)

The DB completion API now accepts raw `JsValue` ([F01 reciprocal proof](session-control-db.md#supervisor-response-json-preservation-f01-2026-10-26)). The service still creates its frozen typed decision and explicitly serializes it at completion; expiry/main error paths create the same kind/reason object directly. This adapter does not alter parser decisions, lifecycle ordering or service-created response order.

## Question response dependency (258073c32)

The current-pin `question` response-shape and payload-validation branches preserve the exact string question keys and require one nonblank answer and reason per retained question. The parser differential and lone-surrogate response round-trip tests pass 4/4 (`/tmp/pi-rust-repin2/storage2/test-question-parser-final3.log`). The policy and six request prompts pass the focused differential above. The response-tool schema and renderer are tracked separately in [response-tool traceability](supervisor-response-tool.md).

## Re-pin e731bb033 question attribution

The pinned parser tags completed question answers with `answeredBy: "supervisor"`; the policy imports the shared goal-continuation string rather than embedding a second TypeScript literal. Rust's `parse_question_response` preserves the Supervisor answer source, and its policy text matches the exact continuation string. **VERIFIED:** `suite_core_2 differential_supervisor_service::` passes 5/5, including policy text and parsed response shapes. User answers and later corrections use the distinct `user` attribution in [question-answer traceability](supervisor-question-answers.md).

## Re-pin 4d836f6c5: active-agent evidence in Supervisor policy

The policy now states that `payload.activeAgents` lists running child agents, absence of both `activeAgents` and `activeAgentsError` means none is running, and a claim of waiting is supported only when that agent is listed. `differential_supervisor_service::request_policy_and_prompts_match_the_pinned_typescript_module` compares the complete policy text.

## Durable evaluator lifecycle re-pin

Six actual-source/real-SQLite RED cases at 992a263c8 (`/tmp/runtime-services-red-supervisor-runtime.log`): evaluator rejection incorrectly completes the request; pending cancellation never settles; settled cancellation attempts stale-claim completion; settled deadline incorrectly approves; settled lower-priority work bypasses approval preemption; abort drops evaluator cleanup before requeue. Native now polls first with the frozen 300ms default, applies cancellation/deadline/preemption in frozen order, awaits abort cleanup without JoinHandle::abort, checks cancellation around the final evaluator await, and lets evaluation errors propagate. Cancelled is an explicit outcome. Source response parse/complete behavior is otherwise unchanged. GREEN at 78be0daab: six exact runtime cases pass (`/tmp/runtime-services-green-supervisor-runtime.log`).

First GREEN batch at 46b481b11 had four passes and two 500ms wall-clock timeouts under concurrent source-process load. Instrumented focused cancellation runs proved cancelled status, signal emission and awaited completion (both pass; `/tmp/runtime-services-debug-supervisor-cancel.log`). Temporary diagnostics were removed. These six fixtures now use each private Tokio runtime's paused clock; the 500ms liveness assertion and all exact source state/trace assertions are unchanged, so host CPU delay cannot consume the evaluator timer budget. Production clock/state behavior is not changed by the fixture.

Empty-text RED `/tmp/runtime-services-red-supervisor-empty-text.log`: frozen first-empty-text extraction falls back to the original response object; native tried to parse an empty JSON string and discarded a valid approval. Native now uses the same nonempty-text condition, without looking at later text blocks. Nonempty invalid text still fails rather than falling back. Parser GREEN at 9dfb6dcc4 (`/tmp/runtime-services-green-supervisor-service-final.log`).

Whole module complete at 9dfb6dcc4: three prompt/parser/export differentials plus six durable lifecycle differentials pass; targeted normal completion and the original 30-second abort-ignoring expiry fixture pass unchanged. The latter now waits for evaluator completion like frozen instead of force-dropping its future. Warning-mode coding-agent clippy exits0; zero service.rs warnings (`/tmp/runtime-services-supervisor-clippy.log`). Manual changed-line Rust/TS readability audit completed; optional metric executable unavailable. Gap: malformed/exotic input objects, invalid/numeric-extreme timestamps, Node scheduling races and evaluator panics remain outside the realistic-input parity bar. Shared signal reasons are unchanged; this controller aborts with the frozen default AbortError.
