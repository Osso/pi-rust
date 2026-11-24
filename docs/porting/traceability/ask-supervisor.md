# Ask supervisor — common-pin map

Baseline: `packages/coding-agent/src/core/tools/ask-supervisor.ts` at immutable `4f9e6f8a4`; native `core/tools/ask_supervisor.rs`. The 258073c32 timeout re-pin is recorded below. [Contract](../../specs/ask-supervisor.md). Shared [client](supervisor-client.md), project resolver, resident transport and control DB implementations are unchanged.

## Symbol and branch coverage

| Frozen symbol/branch | Native | Proof |
|---|---|---|
| advisory timeout900000ms; schema question/context4000/8000; input/details; factory metadata/prompts/sequential mode | Exact constants/schema/ToolDefinition and native JsString fields | Full descriptor differential; real posted deadline lies within call-start/end plus900000ms; full4000/8000 payload history |
| execute noSupervisor before child/path/sender checks | Live context bool getter, then existing helpers | Five safe early-guard source/native histories, including standalone+child precedence; no project/service access |
| assertMainSession: nonempty agent ID OR required flag | Nonempty native filter, not Option presence | Actual empty-agent RED before7ccaa4a1; child/required/missing-path controls GREEN |
| requireControlDbPath: absent or empty failure | Native optional nonempty filter | Missing-path control plus real loaded-empty-ID guard-order history; actual empty-path RED before correction |
| senderSessionId guard | Real SessionManager.get_session_id, empty rejection | Both frozen and native load an empty ID from a valid persisted header; valid-path→sender error and empty-path→path error. No invariant exclusion or SessionManager edit |
| resolveSupervisorProjectForCwd(ctx.cwd, default KB) | Existing resolver and literal default root | Actual source/native project mapping through a private bind mounted at `/syncthing/Sync/KB`; live KB never exposed to the probe |
| question plus context only when defined; durable advisory kind, project/sender IDs, timeout | Existing advisory_payload/request_supervisor_decision, no injected production seam | Six actual request/response histories compare parsed payload, exact payload JSON, kind, IDs, deadline and full tool outcome; absent/empty context, empty question and raw units covered |
| ignored _signal/_onUpdate | Native tool does not pass signal/update to request client | Pre-aborted supplied-reason case still posts/completes a durable request; source/native updates remain empty |
| advisory response→answer text/details; no terminate/isError | text_result with original answer/project/sender | Raw-D800 answer and empty-answer histories, complete result comparison |
| error response→reason rejection | Native error reason directly retained | Full raw-D800 reason source/native history |
| other response kind→invalid-advisory rejection | Existing wildcard response branch | Validly encoded Approve stored as legacy/corrupt completed-row fixture; source/native exact error. Normal completion API remains unchanged and correctly rejects that mismatched kind |
| renderCall/renderResult Text reuse/new/setText; joined text-only result/error/empty output | Existing fallible set_text_component and render_tool_output | Exact descriptor plus14-frame history: raw units, mixed text/image, empty/error results, narrow width, reuse/reset and incompatible-component TypeErrors |

The persisted-ID wording does not add a session-file requirement: source checks only the ID string, and an actual in-memory manager with a valid ID is accepted. Invalid JavaScript runtime argument field types remain outside the recorded typed API; no source-unrequested trim, clipping, fallback or validation was added.

## 258073c32 timeout re-pin

VERIFIED: native and frozen source now use a 900,000 ms request timeout. Preserve the unchanged model-facing prompt guideline “up to three minutes.”

VERIFIED: commit `b0e2c6a53` aligns the native embedded package version with pinned source version `1.0.0`; no fixture identity override is used. The private fixture writes `supervisor.sessionId` to its isolated agent settings, registers the source oracle as owner of its main-session mailbox, and sends the correlated reply through persisted Supervisor mail. The native identity host reports `pi_coding_agent::config::version()`; source/native deadline histories use real matching identities.

## Empty ID classification

Frozen `newSession` validates caller IDs at session-manager.ts:1392-1395 using265-270. That is not a global manager invariant: setSessionFile:1376 assigns header.id verbatim, open:2242-2251 uses that path, and openReadOnly:2264 also assigns it. Native loaded assignment at session_manager.rs:2854 behaves the same. Real file-backed differential proves the empty sender guard remains reachable on both sides. The first in-memory-empty-ID fixture was invalid setup, not parity evidence; no typed-context exclusion was taken.

## Isolated durable proof

Main approved the test-only namespace/socket/DB fixture2026-10-24. The outer test starts a nested bwrap namespace, hides `/syncthing`, mounts a private KB at the exact frozen root, and binds only its private test state writable. The inner test verifies the mount before importing/running the tool. Private HOME/XDG/agent/tmp roots are supplied; the existing outer Cargo guard keeps networking loopback-only.

An identity-only resident console reports the native package version and uses the external-management identity; the fixture separately probes source and native identity. Native requests use the resident identity check. The frozen client resolves the private `supervisor.sessionId` setting and submits through Supervisor mail; its oracle registers the main-session mailbox listener that a real AgentSession would own. A private responder claims each request, persists its response and queues the routed reply. No Supervisor agent, provider or live service is launched. Databases are initialized before advertising the ready identity, so this proof does not test concurrent first-open schema migration.

Six histories cover raw question/answer, absent versus empty context, empty question/answer, pre-aborted ignored signal, complete4000/8000-unit payloads, raw error reason and unexpected persisted response kind. Exact request payload JSON and source/native results are compared; deadline interval checks establish the900000ms argument without sleeping. Startup/retry/timeout internals remain the shared client's own scope. Test helpers add no production dependency injection or validation bypass.

## Proof ledger and setup corrections

- Current re-pin: `/tmp/pi-rust-repin2/tools3/ask-supervisor-real-identity-differential.log` records the passing real-identity deadline differential. The test oracle now models the configured private Supervisor session and its runtime mailbox listener; it does not override either identity.
- `ask-supervisor-guards-red.log`: invalid inMemory-empty-ID fixture, not behavioral RED. `ask-supervisor-guards-red-2.log` is valid RED2 (empty agent and control path).7ccaa4a1 GREEN2 tests/7 histories: `ask-supervisor-guards-green.log`.
- `ask-supervisor-render-red.log`: descriptor GREEN, real retained-component replacement RED.00ba5c38 routes existing fallible Text helper; descriptor+14frames GREEN `ask-supervisor-render-green.log`.
- Private fixture setup probes are not production parity failures: missing KB mountpoint, inherited nodev devices, raw JsObject serialization and intentionally mismatched completion through the validating API were corrected in test code. Main confirmed explicit JsValue::Object lossless carrier and test-only persisted SQL response injection. Phase logging localized the failures; bounded fixture shutdown left no surviving processes.
- One probe raced native/frozen first-open migrations and hit `duplicate column origin_host`. The fixture had advertised a ready resident before initializing its DB. Initialization is now ordered before socket readiness; no shared migration code was changed or claimed fixed.
- Historical 4f9e6f8a4 proof: `ask-supervisor-roundtrip-final.log` passed the baseline outer behavioral test; commit `e49ae8b5` added that baseline fixture.
- Historical baseline revision `b1aed8e1` (parent `9ac6affc` merged): the older 4f9e6f8a4 deadline proof passed 3 outer tests (7 guard histories and 5 durable histories); the current timeout re-pin is verified separately above.
- Same revision: workspace all-target keep-going JSON check has0errors/0warnings; warning-mode all-target/all-feature coding-agent Clippy exits0,1686 baseline messages and0 owned changed-primary-span findings against `ef3d3d1c`. Strict protected frozen-reference TS compilation passes all3 changed fixtures. Biome retains23 pre-existing warnings/1 formatter error in the general oracle,0 changed-line lint/format findings; advisory/render fixtures are clean. Rust helper phases were named during manual Rust/TS readability audit; no new suppressions/dependencies/fallbacks.
- Exact commands/revisions and logs: `/tmp/pi-rust-repin-core-tools/ledger.md` and `ask-supervisor-{workspace,clippy,biome}-summary.json`, `ask-supervisor-types.log`, `ask-supervisor-inventory.log`. Inventory PASS:686rows/186679lines;451done/19gap/48partial/168todo. Final checkpoint edits documentation only. No live KB/provider/service, shared sandbox, runtime, storage or DB implementation edits.
