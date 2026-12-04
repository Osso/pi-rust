# runtime-mailbox-delivery.ts

Whole55-line current-pin audit plus re-pin delta `2da6b8db3` against frozen [4f9e6f8a4](../source-lock.json). Native consumer implementation is in `crates/pi-coding-agent-core/src/core/agent_session.rs`; no extra public callback API was introduced for proof.

| Frozen export/branch | Native mapping and proof |
|---|---|
| `createRuntimeMailboxUserMessage`: text block then images, input source, current timestamp | `runtime_mailbox_user_message`; user-role/content/inputSource construction audited; real prompt/steer use, reciprocal User JSONL and existing image/prompt tests. Re-pin `78cef9927` selects `interactive` only when every delivered message has `fromUser: true`; otherwise it keeps `extension`. |
| `deliverClaimedRuntimeMailboxMessages`: ordered intercept and immediate acceptance | `accept_intercepted_mailbox_messages`; actual source helper/native AgentSession all-handled and mixed two-message cases observe durable first receipt before second interceptor |
| `hasPendingRuntimeMailboxMessage`: reports an eligible pending row without claiming or delivering it | `has_pending_runtime_mailbox_message` reuses the same eligible-candidate scan; AgentSession filters for `steer` with checkpoint other than `WhenWaiting` |
| no remaining prompt messages →false | all-handled case has two receipts, no user prompt, no claimed rows left |
| formatted unhandled batch joined by two newlines | mixed case compares the complete frozen prompt with actual faux user input; intercepted body is absent |
| steer before durable acceptance →true | native steering test persists actual queued user message once, updates store and completes lifecycle; source order/return audited literally |
| prompt awaited, accepted transformed message or custom marker →false | idle prompt/tool turn integration and reciprocal marker/user acceptance; full native drain reenters at tool-result checkpoint without deadlock |
| onAccepted follows durable acceptance for every batch element | native `accept_runtime_mailbox_messages` invokes store projection/detached completion only after acceptance; source ordering audit plus before-next-interceptor receipt observation |
| finally releases unaccepted claims, retains accepted receipts; release rejection overrides prior result | native `deliver_ready_runtime_mailbox_messages` stores the awaited result, checks loaded entries before releasing, then returns the prior result; new `mailbox_interceptor_failure_releases_unaccepted_claim` and `mailbox_provider_failure_after_acceptance_keeps_message_delivered` tests cover both failure sides |

`agent_session_runtime_mailbox` passes 15/15 at `5af0eb356` (`/tmp/pi-rust-repin2/storage3/runtime-mailbox-delivery-final.log`), including `accepted_mailbox_delivery_does_not_reread_the_transcript` (transcript mode 0200 during delivery, so any read-open fails with EACCES; a mutant that reloads entries fails it) and the new pre-/post-acceptance failure cases. The source callback-order fixture executes the real frozen module with a real private manager/JSONL and caller-supplied messages; it is not canonical-row ownership proof. Separate [acceptance reciprocal fixtures](runtime-mailbox-acceptance.md) prove real producer/claim/delete ownership in both directions.

The re-pin source delta also changes `AgentSession._persistCompletedMessage`: release and rethrow only when durable acceptance fails, instead of running release after success. The Rust delivery path uses its already-loaded `SessionManager` entries and does not reread the transcript; the write-only transcript test proves this without a wall-clock bound. `SessionManager::fsync` (Rust-only) opens write-only, since `sync_all` needs no read access. Native provider failures are recorded as assistant error messages, so the post-acceptance case asserts that error state and the durable receipt rather than a rejected drain future. The 82-line [acceptance module](runtime-mailbox-acceptance.md), complete-record [receipt scanner](runtime-mailbox-transcript.md), and canonical CAS functions remain their own authorities. Whole AgentSession/control-store acceptance is not claimed. No public callback or carrier was added.

The 82-line [acceptance module](runtime-mailbox-acceptance.md), complete-record [receipt scanner](runtime-mailbox-transcript.md) and canonical CAS functions remain their own authorities. Whole AgentSession/control-store acceptance is not claimed. The 2026-10-25 audit needed no production correction; the re-pin slice below ports an existing frozen export, not a new semantic carrier. Protected strict fixture types and Biome passed for the earlier slice; numerical metrics were unavailable.

## Re-pin caller-side pending-steer detachment (258073c32)

VERIFIED source audit: frozen `agent-session.ts:2756–2818` calls `hasPendingRuntimeMailboxMessage` only while streaming without a delivery checkpoint. It requires a running detach handle and a control-DB path, and filters for `kind === "steer"` with `targetCheckpoint !== "when_waiting"`. It calls `detachAll()` but returns `false`; the mailbox row stays pending until a later valid checkpoint.

Rust exports `has_pending_runtime_mailbox_message` from `session_control_db::mailbox`, reusing the non-mutating eligible-candidate reader. `AgentSession::detach_running_tools_for_pending_steer` calls the existing detach registry and keeps the no-checkpoint return. `agent_session_runtime_mailbox` passes 14/14, including the pending-row/no-delivery case and the `when_waiting` exclusion. Scoped Clippy passes for `pi-coding-agent-storage`, `pi-coding-agent-core`, and that test target. Manual changed-line readability review found no violations; `rust-code-analysis-cli` is unavailable.

## Re-pin 78cef9927: user-originated steering

The selected-agent TUI path and RPC `steer_agent` mark persisted steering with literal `fromUser: true`. The prompt formatter sends only the body, and AgentSession creates the user message with `InputSource::Interactive`; ordinary agent-tool steering keeps its envelope and extension source. `agent_session_runtime_mailbox::selected_agent_steering_reaches_child_as_interactive_user_message`, `steering_delivery_marks_the_store_message_and_completes_the_agent`, the 15-case formatter differential, and `repin_storage_control_steering` prove delivery and reciprocal JSON bytes.

## Steering completion history read

VERIFIED (static Rust audit): `AgentSession::complete_runtime_mailbox_steering_turn` returns before reading history if the multi-agent store is absent or the tracked steering-agent ID list is empty. After these guards, `find_last_assistant_message` searches the stored history in reverse and clones only the matching assistant message and its identity, not the transcript vector at this lookup.

The lifecycle mapping remains `aborted` → Aborted, `error` → Failed, and all other stop reasons or no assistant → Completed. Aborted turns carry no detail; failure detail uses the trimmed provider error and retains the existing default error when absent or empty. Completion detail uses trimmed assistant text when present. Terminal finalization still defers the lifecycle and detail when finalization cannot proceed with active descendants; the store update subscriber retains the existing deferred retry path.

VERIFIED at `cc9373211`: all 42 focused tests passed (36 mailbox, 2 continuation/recovery, 4 interactive changelog). Strict all-features library Clippy passed for both changed crates. See `target/verify-session-transcript-reads.log`.

## Approved automatic idle wake cooldown requirement (2026-12-03)

[Spec](../../specs/lossless-runtime-mailbox.md#automatic-idle-wake-during-anthropic-proxy-cooldown). The prior Anthropic proxy aggregate credential-cooldown fix covers retries within one request only, not subsequent automatically started turns. The session reads the last reply from its selected provider, API and model and uses the persisted absolute reset time. It does not restart the relative countdown on a signal, poll or worker restart.

| Required behavior | Proof |
|---|---|
| Agent-originated runtime mailbox idle wake during the active, above-cap aggregate model-wide Anthropic proxy 429 cooldown for the same model/provider | `aggregate_cooldown_defers_incoming_agent_messages_until_model_switch`: three deliveries caused three additional calls before the fix, none after. Rows remained pending, then were accepted once after the switch. |
| Agent-originated shared-channel idle wake under the same conditions | `aggregate_cooldown_defers_shared_channel_posts_until_model_switch`: two posts caused two additional calls before the fix, none after. The cursor did not advance until delivery. |
| Cooldown expires | The mailbox expiry fixture uses a past absolute deadline and positive `retryAfterMs` on the same model. Both paths also have a model-switch recovery fixture. |
| Service traffic | A handled Pyrun control envelope is dispatched and accepted once with no model call; an unhandled one stays pending. The regular agent message in each fixture stays pending. Supervisor service mail uses the same dispatch boundary; ordinary Supervisor interrupts are deferred. |
| Scope and exclusions | An explicit user prompt still runs on the same model during cooldown. No generic cooldown policy, automatic fallback or new retry timer. |

Gap: adversarial typed inputs, exceptional OS/fsync faults and runtime races follow current parity exclusions; no new fault-carrier or scheduling emulation.
