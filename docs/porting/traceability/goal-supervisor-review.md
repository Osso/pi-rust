# Goal review types and Supervisor status — `258073c32`

| Frozen surface | Native implementation / proof | Status |
| --- | --- | --- |
| Goal-types union | Six decision variants only; each has optional UTF-16 `displayId`. The native model does not widen the control-database Supervisor response protocol with UI-only fields. `goal_supervisor_review_groups_waiting_and_final_status_like_frozen` exercises each variant and thrown Error text. | proven |
| `withSupervisorReviewStatus` | One UUID for waiting and final status, frozen final text, Error whitespace/empty-message conversion, and returned `displayId`. Eight frozen/native cases pass. | proven |
| Context cancellation seam | Fallible cancellation binding, live/stale context checks and AgentSession single-owner forwarding. Dropping the native session returns `Agent session is no longer available` through the caller. `extension_context_supervisor_cancellation` covers replacement, stale cleanup, unbound no-op and AgentSession cancellation. | proven |
| `reviewGoalWithResidentSupervisor` | `noSupervisor` exits before registration. The resident requester receives the registered abort signal and unregisters after each result/error. The pinned request timeout is 15 minutes; the retry-attempt and retry-delay wrapper were removed. Frozen/native standalone and cancellation cases pass. | proven; exact elapsed timeout is source-audited, not wall-clock tested |
| Rendering controller append | `displayId` persists only when truthy; waiting/final entries share one ID. Supervisor status/message renderers use the pinned spacer-free layout. Goal rendering tests cover grouped status and transcript content. | proven; end-to-end scheduled `displayId` propagation remains partial |
| Runtime exclusions | Primitive thrown values, invalid union shapes, entropy faults and JS callback scheduling oddities follow the repository parity exclusions. | gap |

Proof: `/tmp/pi-rust-repin2/ext-b/goal-focused-tests-final3.log` (52 focused goal tests passed), including the frozen wrapper and resident-cancellation cases. The 15-minute source timeout is verified from the pinned `supervisor-review.ts` delta; no 15-minute wall-clock wait was run.
