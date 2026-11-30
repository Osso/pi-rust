# provider-restriction-recovery.ts

Pin: [source-lock](../source-lock.json). Contract: [Codex restriction recovery](../../specs/provider-restriction-recovery.md).

| Export / branch | Rust | Proof |
|---|---|---|
| Request options; requestCodexRestrictionRescope; signal before/after requester; evidence; context bound | `core/provider_restriction_recovery.rs` | `differential_provider_restriction_recovery` actual-frozen target passes 2/2, including the 900000ms timeout comparison |
| Request fields; project lookup; response error/wrong kind; rejection; exact strict JSON decision; repeated-task normalization; basis quote | same | Same actual-frozen differential; request captures include exact context, question, pinned 900000ms timeout, and signal identity |
| formatCodexRestrictionValidation; full proposal; text-only evidence | same | `validation_and_prompt_match_frozen` exact string comparison |
| parseCodexRestrictionValidation; stop/error/content gates; split text/thinking; tools; strict fields; task/quote/denial | same | Same actual-frozen differential |
| Arbitrary malformed runtime AssistantMessage/content types | typed exclusion | [Compatibility](../../specs/compatibility.md) |

Session context, cancellation, validation and bounded execution are traced separately in [agent-session-restriction-recovery.ts](agent-session-restriction-recovery.md). The ordered Codex fallback helper remains in `core/codex-quota-fallback.ts` for Supervisor request evaluation; AgentSession does not use it to select another account or execute restriction advice.
- Recorded gap (w27): the validation prompt re-serializes the parsed proposal in fixed `kind, task, basisQuote, reason` order; frozen keeps the Supervisor's incoming property order. Values and validation rules are exact.
