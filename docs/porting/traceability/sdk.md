# sdk.ts traceability

Rust: `crates/pi-coding-agent-core/src/core/sdk.rs`.
Frozen `4f9e6f8a4` whole-module audit closed 2026-10-25. [Current proof](../ext-api-repin-proof.md) renews all 15 SDK behavioral/differential tests and supersedes historical pending labels below.

Q18: convert-to-LLM callback propagates native AgentError from core conversion before optional image blocking; invalid typed provider context is never omitted or Display-encoded. SDK cwd/agent_dir/control_db_path options, result fallback message and errors now use JsString. Native resolution and node_join preserve path units through auth/models path construction, SettingsManager/SessionManager/resource-loader adapters and AgentSession config; no SDK encoding boundary. `lossless_agent_session_paths` adds SDK reopen/agent-dir assertions. Execution remains blocked by scalar model-storage/settings/resource-loader dependencies and coding-library callers. `sdk-path-red.jsonl` records the blocked target before SDK migration; no runtime parity claim.

| TS | Rust | Tests |
| --- | --- | --- |
| `createAgentSession` | `create_agent_session` | `tests/sdk.rs`, `tests/differential_agent_session.rs` |
| `createAgentSessionWithInternalOptions` | same | — |
| `CreateAgentSessionOptions` | same, plus Rust-native `base_tool_definitions`, `custom_tool_definitions`, `multi_agent_store`, `disable_runtime_coordination_inbound` carriers | `create_agent_session_forwards_observer_coordination_options` |
| `CreateAgentSessionResult` | same (`extensions_result: LoadExtensionsResult`) | export/runtime tests |
| `rulesScopeForRuntimeRole` / `mainSessionRulesScope` | `rules_scope_for_runtime_role` / `main_session_rules_scope` | SDK role-precedence test; loader and main-process scope tests |
| `restorePersistedSessionSettings` | inline restore of sandbox profile | `create_agent_session_*` |
| Re-exported tool factories / `withFileMutationQueue` | direct SDK forwards | `core_and_sdk_barrels_forward_frozen_public_contracts` |

## Behavior

- Model resolution: explicit model, persisted session settings, then the active transcript model, then `find_initial_model`. The transcript model is its latest `model_change` or assistant-message model. A recorded model that cannot be restored leaves the session model-less and reports the reason; it does not fall through to another model. When no model is recorded, a continuing session may use its configured default, but it does not select an arbitrary available model if that default is unavailable. A model-less SDK session retains the `unknown` placeholder with `thinkingLevel: "off"`.
- `DefaultResourceLoader` is created and reloaded when `resourceLoader` is omitted;
  `extensionFactories` and `rulesScope` are forwarded. Child maps to SubAgent,
  Observer maps to Shared, and a main runtime maps to Supervisor only when its
  session ID matches `settings.supervisor.sessionId`; otherwise it maps to Main.
- Persisted sandbox profile, model, and thinking level are restored from control-db
  metadata before model selection; control-db read failures propagate instead of
  being dropped.
- Path resolution mirrors `resolvePath`: `cwd` and `agentDir` errors propagate
  instead of falling back to the raw input. Test:
  `create_agent_session_propagates_path_resolution_errors`.
- `SettingsManager::create` errors are returned (`?`) instead of panicking.
  Every reachable failure comes from the same path resolution that runs first,
  so the integration test exercises it through the `agentDir` error.
- `streamFn` applies request timeouts and provider retry settings; `convertToLlm` honors
  `images.blockImages`.
- `websocketConnectTimeoutMs` follows `??`: an explicit request value wins,
  otherwise the setting is read and an invalid setting fails the stream with
  `Invalid websocketConnectTimeoutMs setting: <String(value)>` (frozen settings-manager.ts:204).
  Final-gate fixture corrected after 4e68c35cc restored this interpolation; string values have no JSON quotes. Tests:
  `stream_function_forwards_websocket_connect_timeout_from_settings`,
  `stream_function_fails_when_the_websocket_connect_timeout_setting_is_invalid`.
- The extension runner ref is created by the SDK and populated by `AgentSession`.
  The same ref backs `onPayload` (`before_provider_request`), `onResponse`
  (`after_provider_response`), and `transformContext` (`context`), matching the
  source closure reads. Test: `create_agent_session_wires_extension_provider_hooks`
  (response/context handlers, patched context reaches the provider). Old-only before_provider_headers subscription/transform removed: zero frozen-package occurrences. Its exclusive handler/assertion is retired; real context/response assertions remain exact.
- `multiAgentAgentId`, `multiAgentParentSessionId`, `multiAgentRequiresAgentId`, and
  `supervisorDecisionRequester` are forwarded to `AgentSessionConfig`. Proof:
  `create_agent_session_forwards_multi_agent_identity_to_extensions` (tests/sdk.rs)
  reads the three identity carriers back through the extension context.
- `extensions_result` comes from the resource loader.

## Stream-option audit (2026-10-25)

Actual frozen SDK + faux provider differential found native overwrote request headers/environment with auth values, omitted attribution/session headers and retained caller cwd. Auth now resolves first, request environment overrides auth keys, ordered header merging uses the existing attribution helper, and SDK cwd replaces caller cwd in the existing extra-options carrier. No new API/dependency. RED `/tmp/ext-api2-sdk-stream-red5.log` compares real captured provider inputs; post-commit GREEN pending. Earlier fixture setup errors are not RED evidence; an erroneous exitCode-only oracle catch left readline open, so its job and all children were terminated and verified gone. Oracle fatal errors now exit explicitly.

## No-auth startup/restart falsification (2026-10-25)

Parent requested an absent-model representation only if actual frozen startup/persistence differed. Frozen agent.ts:85 substitutes DEFAULT_MODEL even when SDK's local model is undefined; AgentSession.model returns that state directly. The real frozen SDK/runtime and native SDK/runtime both report unknown/unknown, leave entry arrays empty, and persist unknown/unknown + thinking off before an injected post-persistence stop hook. Only the established source-package/binary-package root in the full startup guidance text is normalized. `/tmp/ext-api2-no-model-probe2.log` records the initial package-root-only mismatch, not an absent-model RED. No Option<Model> state migration is justified or implemented. Final focused proof pending at commit.

## Startup ordering audit (2026-10-25)

Frozen reloads default resources, builds existing-session context, then restores persisted settings. Native restored settings before extension factories ran, so factories saw an already-cleared session sandbox override. Moved the existing restoration block to frozen order. RED `/tmp/ext-api2-sdk-order-red2.log`: native factory sees null, frozen sees full-access; both end at null. The actual default resource loader and inline extension factory are exercised, not a mock ordering assertion. GREEN pending.

## Historical model restoration audit (2026-10-25; superseded by 9f50456b3)

This audit described the 4f9e6f8a4 pin: it ignored transcript models when session metadata had no model. Re-pin 9f50456b3 changes that contract. The old `historical_model_entries_do_not_override_settings_without_persisted_metadata` test was replaced because its expected default-model selection is no longer current.

## Re-pin 9f50456b3: transcript model restoration

When metadata has no model, restore the active transcript's latest model from a `model_change` or assistant message. If that model is absent from the registry or its provider has no configured auth, keep the session model-less and report the exact failure; do not select the configured default instead. When no transcript model exists, initial selection uses the configured default and returns a fallback reason instead of picking an arbitrary available model if the session is continuing. Tests: `transcript_model_overrides_settings_without_persisted_metadata` (current-pin oracle for both transcript entry types, including the actual next provider request model ID), `unavailable_assistant_transcript_model_is_not_replaced_by_default`, `transcript_model_without_provider_auth_is_not_replaced_by_default`, and `continuing_session_does_not_choose_an_arbitrary_available_model`. VERIFIED (2026-11-30): the three transcript restoration tests pass 3/3 (`/tmp/pi-rust-repin6/session/green-sdk-frozen-restore.log`); the complete `sdk` target passes 26/26, with one ignored child probe (`final-sdk-provider-model.log`). After a test-only Clippy cleanup, the restored-model request regression passes 1/1 (`final-sdk-restored-request.log`). The initial suite stall came from two parallel retry-cap fixtures registering the same process-global provider API; distinct test API IDs eliminate that collision without a production change. The current-pin model-resolver differential passes 12/12 and the native resolver set 48/48 ([trace](model-resolver.md)); touched-crate Clippy and SDK fixture Clippy pass.

## Re-pin 258073c32: runtime rules scope

`main_session_rules_scope` reads the merged Supervisor session ID. The role mapper keeps Child and Observer scopes ahead of this main-session selection. The main CLI applies the same helper when it builds its default resource loader. Proof: `rules_scope_tests::runtime_roles_override_matching_supervisor_session_scope`, `resource_loader::matching_supervisor_session_id_selects_and_loads_supervisor_scope`, and `main_process::configured_supervisor_session_loads_supervisor_rules_in_main_process`. VERIFIED (2026-11-25): each passes 1/1; logs are `/tmp/pi-rust-repin2/session-rt6/sdk-rules-role.log`, `sdk-rules-loader-correct.log`, and `sdk-rules-main-process-correct.log`.

## Re-pin 258073c32: stream callback model and pool request path

Frozen `sdk.ts` passes the request model to `emitBeforeProviderRequest`. Rust `stream_model` installs `on_payload` and forwards its model to `emit_before_provider_request`. VERIFIED (2026-11-25): `custom_provider_response_preserves_header_order_through_sdk_and_json` invokes this callback through a registered provider and checks that every event receives `ordered-custom:faux-1`; the full `sdk` target passes 16/16 (`/tmp/pi-rust-repin2/session-rt6/sdk-suite-final.log). The same target proves the SDK routes pool members through `ModelRegistry::stream_pool`; `pool_members_use_the_sdk_auth_headers_and_session_path` verifies member-specific credentials, headers, environment, caller overrides, and session ID (1/1). See [model pools](../../specs/model-pools.md).

## Re-pin 258073c32: session retry diagnostics

Frozen `sdk.ts` retains the latest request's allowlisted model identity (`api`, `provider`, `id`) and diagnostic context, then subscribes to
`auto_retry_start` after session construction. Rust stores the same `ProviderDiagnosticRequest` in
`sdk.rs`; the existing `AgentSessionEvent::AutoRetryStart` supplies attempt, maximum, and delay. The
SDK appends `retryLayer: "session"` with both counters advanced by one and never copies the retry
error. VERIFIED (2026-11-25): `sdk_provider_diagnostics_session_retry_matches_frozen_sdk` compares
normalized native and pinned-SDK JSONL records through
`oracle/sdk-provider-diagnostics-oracle.ts`. Both paths make two provider calls, emit
`error → retry → error`, retain logical request `1` on the session retry, and preserve the final
sensitive error while excluding it from diagnostics. See [provider diagnostics](provider-diagnostics.md).

## Pin 0da55c1d3: provider retry notices for summary requests

Frozen `sdk.ts:425–439, 496–498` logs provider retries before forwarding a request's `onRetry`,
and attaches the session notifier to the Agent loop only. Compaction and checkpoint materialization
(`compaction.ts:598–619, 687–709, 756–765, 1026–1031`) and branch summarization
(`branch-summarization.ts:358–370`) call the stream directly without `onRetry`. Rust now uses the
Agent's retry callback for session notices and still logs retries for direct requests.

`sdk_provider_diagnostics_log_summary_retries_without_session_notices` checks the session events that
feed chat and the diagnostic log after two prompts, failed manual compaction, and failed branch
summarization. RED: notice counts `[2, 4, 1]`; expected `[2, 0, 0]`, with a retry record for each
provider request. Logs: `/tmp/claude/compaction-retry-notice-red.log` and
`/tmp/claude/compaction-retry-notice-green.log`.

## Re-pin e731bb033: configured pool retry-delay cap

Pinned commit `de210f947` passes `settingsManager.getProviderRetrySettings().maxRetryDelayMs` to `modelRegistry.streamPool` when the SDK stream options do not set a cap. Rust reads the same setting in `sdk.rs`, stores it on `AgentOptions`, and `Agent::build_stream_options` places it in the request options before the SDK stream function calls `stream_pool`; `route_members` reads the value before member iteration. The pinned manual-compaction test is `agent-session-pool-retry-delay.test.ts::honors the configured retry-delay cap for manual compaction`.

The Rust regression test `sdk_pool_uses_provider_retry_delay_cap_before_member_selection` drives two real AgentSession prompts through the pool: the first member returns a 40 ms rate limit under a 20 ms configured cap, then a second request after 70 ms must skip the first member's over-cap cooldown. This verifies the SDK → Agent options → pool routing boundary; it does not claim the pinned manual-compaction flow itself is reproduced. VERIFIED (source diff): commit `de210f947` adds the SDK pool default; its pinned manual-compaction test passes 1/1 (`/tmp/pi-rust-repin3/core-modes/sdk-pool-retry-delay-source-final.log`). VERIFIED (2026-11-26): the native request-boundary test passes 1/1 (`/tmp/pi-rust-repin3/core-modes/sdk-pool-retry-cap-native-final.log`). Touched-crate Clippy for `pi-coding-agent-core` and `pi-coding-agent` passes (`/tmp/pi-rust-repin3/core-modes/clippy-agent-session-final.log`).

## Gaps

- Rust-native base_tools is an injection seam; when empty, AgentSession builds current built-in definitions. Tool's erased TS factory-result union uses existing native tool traits, not a new unused enum.
- SDK forwards the multi-agent store, coordination callback and session-start metadata. Mutation-target resolver binding is outside this frozen SDK module, not a missing SDK branch.
- Gap: adversarial shapes, exceptional OS/runtime failures and numeric extremes are outside the current parity bar.

## Q18 native settings ID adapter (2026-10-22)

Default provider/model IDs read native Settings and reject unpaired units
explicitly before the approved scalar metadata contract. Provider attribution
receives native stream session IDs without an intermediate encoded copy.
Coding-library compilation still blocks runtime fixtures; no PASS claimed.
- Bug-hunt fix (w37): an empty `agentDir` selects the default agent directory and default auth/models paths (frozen truthiness). Test `empty_agent_dir_option_uses_the_default_agent_directory`.
- Bug-hunt fix (w37): the SDK `streamFn` defaults a pool request's `maxRetryDelayMs` from provider retry settings, so manual/branch compaction (direct `agent.stream_fn()` callers) honor the routing cap. Test `sdk_stream_fn_applies_the_pool_retry_cap_without_caller_options`.
