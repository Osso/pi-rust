# Foreman

A `foreman` is a local child agent that keeps its assignment open between turns. The [agents-core runtime](agents-core-runtime.md) stores the spawn prompt as the child assignment.

## What it must do

### Start an assignment

- [x] Only a main session can spawn a foreman. `parentId` can be omitted or set to `main`. Reject a different host. A `host` value that names this machine uses the local spawn path.
- [x] Use the parent's prompt as the goal. The parent specifies scope, completion criteria and verification. Within that scope the foreman may push, merge, deploy and restart services. Existing permissions still apply. The runtime does not expand prompt templates in the assignment.
- [x] Read `agents.foreman` in `settings.json` like other profiles. The default is fresh context, the parent's model and medium thinking. Example: `{"agents":{"foreman":{"model":"provider/model","thinkingLevel":"high","context":"fresh"}}}`.

### Work and report

- [x] Allow an active foreman to spawn any configured non-foreman profile with `spawn_agent` or `pi.agents.spawn(...)`. Return without waiting for the child to finish. Own each child under the foreman's ID; reject a different explicit `parentId`. Its `explore` children are ordinary agents, not read-only consultations.
- [x] Make [`answer_question`](agent-mailbox-tools.md) available to a foreman for questions from its active direct children, including when the foreman profile has a tool allowlist. Do not enable `pi.agents.wait()` for the foreman.
- [x] (2027-01-02) A foreman can wait within its turn: [`wait_agent`](agent-wait-slice.md) covers its own background jobs, its direct children and its mail, as in other sub-agents. Its instructions tell it to put the call in the response that starts the work. Reason: each wait through `end_turn` cost one more request; in World of Osso these were 1,459 requests with 205.6 M prompt tokens in about 36 hours. `end_turn` stays allowed for waiting, and is the way to wait for mail when nothing runs.
- [x] Make [`set_agent_model`](set-agent-model.md) available to a foreman for its direct children, including when the foreman profile has a tool allowlist (2026-12-25).
- [x] Refuse unknown `spawn_agent` and `pi.agents.spawn(...)` arguments, for example `model`, with an error that names them. The child is not started.
- [x] Accept [`end_turn`](end-turn.md) when at least one direct child is active or when a nonblank `contact_parent` report was sent successfully after both the latest user prompt and any later successful `end_turn` that was followed by other tool calls. Call `end_turn` as the last call of the same response as `contact_parent`, or separately after it. For sessions saved before this was accepted, where both calls succeeded together, segments after a successful `end_turn` with no tool call other than `end_turn` do not require a new report. Public assistant text alone does not qualify. When complete or blocked, report evidence or the blocker through `contact_parent`.
- [x] Leave child results for the foreman. The main session's `wait_agent` must not consume them.
- [x] Keep the foreman active when a turn ends normally. Parent mail and child notifications can start another turn. Reporting completion does not close the assignment. The parent uses `close_agent` to close it. A parent steering turn also leaves the foreman running, even when a descendant completes after that turn. A startup or dispatch error can fail the agent without a close request. Runtime shutdown without cancellation leaves an unfinished assignment available for normal recovery.
- [x] On `close_agent`, mark an idle, running foreman with no active children as completed if its latest message is a successful `end_turn` result and it successfully sent a nonblank `contact_parent` report in that turn. Use the last such report as the result summary and include it in the normal completion notice to the parent. Otherwise, closing a running foreman cancels it and its active descendants. The foreman becomes aborted after its last descendant ended, also when a detached job needs time to stop.

## How it works

- [Agent lifecycle and mailbox](agents-core-runtime.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/`: spawn admission, tool registration, session construction, reporting and dispatch lifetime.
- `crates/pi-coding-agent-settings/src/core/settings_manager/values.rs`: default profile.
- `crates/pi-coding-agent-tools/src/core/system_prompt.rs`: parent guidance.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agents_core_runtime/{foreman_spawn,foreman_lifecycle,part_4}.rs`
- `foreman_lifecycle.rs::foreman_close_after_report_preserves_last_report_and_completed_notice` checks that the completed result and parent notice use the last of two reports.
- `foreman_lifecycle.rs::foreman_closed_while_its_detached_job_still_stops_is_aborted_after_the_job` checks that a slow detached job does not leave the foreman cancelling (incident 2026-12-23, agent_2685).
- `crates/pi-coding-agent/tests/agents_core_session_factories/{part_1,part_2}.rs`
- `crates/pi-coding-agent-settings/src/core/settings_manager.rs`
- `crates/pi-coding-agent/tests/{system_prompt,sdk/part_2}.rs`

## Known gaps (current cycle)

None recorded.

## Out of scope

- Cross-host foremen and manual foreman attachment are not supported. `attach_session_agent` rejects `agentType: "foreman"`; use local `spawn_agent` to start an assignment. Automatic recovery of an existing foreman is not manual attachment.
- AgentConfig policy changes belong to Maintenance.
