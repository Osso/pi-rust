# Ask-questions Supervisor helper

Frozen `packages/coding-agent/src/core/tools/ask-questions-supervisor.ts` at `258073c32`; no native equivalent exists in the tools crate.

| Frozen symbol | Branches | Native proof/status |
|---|---|---|
| `toQuestionReply` | Answer, escalation/error, `answeredBy`, answer and reason maps | Not implemented; no native question-reply carrier. |
| `askSupervisorQuestions` | Main-session/configured/non-self guards; reply route; watch-before-submit; durable question request; stop and local-withdraw cancellation | Blocked on `supervisor/mail.ts`, which is new on master and outside this lane. |
| `NO_DEADLINE`, `WITHDRAWN_REASON` | Far-future question deadline; local-answer cancellation reason | Not implemented; frozen values affect persisted requests and cross-session mail. |

GAP (VERIFIED): Rust `SupervisorRequestKind` has no `Question` variant, `SupervisorResponse` has no question answer/escalation variants, and no native module equivalent to `supervisor/mail.ts` exists. The coverage matrix marks that shared source module new on master with no Rust target.

INFERRED: porting this helper requires new persisted request/response representations and supervisor mailbox routing from outside the tools lane. No such cross-lane algorithm change is made here; this row remains `todo` until that dependency is ported or approved.
