# Question relay tools

Re-pin audit for `258073c32`: the delta from `4f9e6f8a4` changes import ordering only. No source branch or runtime contract changed; the proof below remains applicable.

Frozen `packages/coding-agent/extensions/agents-core/src/question-relay-tools.ts` at `4f9e6f8a4`; native `bundled_extensions/agents_core/question_relay_tools.rs`.

| Frozen symbols / branches | Native | Proof |
|---|---|---|
| registerQuestionRelayTools, createChildAwareAskQuestionsTool | register_question_relay_tools | exact full 12-tool metadata differential; child/main dispatch |
| runtime.registerAgentsMailboxTools includes both relay tools | runtime::register_agents_mailbox_tools | standalone registration regression (was 2 vs frozen 4); same shared store and source insertion order |
| isChildRuntime, explicit boolean check | context identity/requires-ID; parse_params | missing_identity_explicit_blocking_and_direct_child_route_are_enforced |
| answerMessageId, formatQuestion, formatParentQuestionRequest, sendQuestionsToParent | same private helpers, existing contact_parent transport | child_nonblocking_relays_formatted_request_and_correlates_answers; child-blocking cancellation |
| askParent nonblocking / cancellation | ask_parent, wait_for_answer | queued/requestId; sent request survives cancellation |
| takeQuestionAnswer, waitForQuestionAnswer, deliveredAnswerResult | child/request mailbox predicate, 500ms cancellation-aware poll, runtimeMailboxDelivery | blocking_reply_claims_only_child_and_request_and_returns_acceptance_descriptor |
| readAnswerRoute, answerQuestion | active direct-child/store validation and enqueue_stored_runtime_mailbox_message | direct-child rejection, correlated recipient session and JSON; inactive/unavailable/failed-transport behavioral proof |
| parseQuestionAnswer / formatAnswers with unchecked fields | lossless JS JSON parser, discriminator, JS truthiness/enumeration/string coercion | six malformed/unchecked payload differential fixtures; parser error RED reproduced serde-vs-V8 error text; all six unchecked-payload cases GREEN |
| durable tool result acceptance | AgentSession MessageEnd captures descriptor before extensions; accept/finally release | question_tool_result_persists_receipt_before_consuming_answer |

Seven whole-module frozen request differentials cover nonblocking request formatting, cancellation, free-text/multi-choice formatting, explicit-blocking and missing-identity validation. Real SQLite tests separately prove answer delivery/correlation.

No eager answer deletion; receipt integration uses the shared frozen mailbox acceptance boundary. Source discrepancy: the QuestionAnswer cast validates only the type discriminator, not answers/cancelled. Preserve absent cancelled, truthy nonboolean cancellation, Object.entries null rejection and V8 JSON parse errors rather than adding validation. Seven answer fixtures drive that behavior, including exact unpaired question/answer units. Shared lossless TextContent/details is now integrated: delivered answers, cancellation omission/null, metadata, request formatting and errors retain JsString/JsValue without the former repairs. Current frozen request vector includes unpaired question/header/option/description and metadata keys/values; current frozen answer vector includes unpaired keys/values. These remove the former lossless gap, not waive it. Late-answer 500ms-poll and inactive/unavailable/transport-error fixtures are GREEN. All nine current integration tests pass at the lane checkpoint (`/tmp/agents-core-relay-focused.log`), including the fourteen grouped actual frozen request/answer vectors. Whole source file audited; register/main-child dispatch, answer authorization, polling/cancellation, formatting, optional fields, durable descriptor and errors have source/native or real SQLite behavioral proof. Five production mutants (request predicate, child authorization, queued requestId, receipt bypass and 26-minute deadline) each failed behavioral assertions; all source restored.
