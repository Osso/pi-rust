# Coding-agent config-value reference traceability

Pinned source: `packages/coding-agent/src/core/resolve-config-value.ts` at `532f7d12cd19235081bd4d6e425bde185652d86f`.

The private parser is observed through selected public helpers. On Unix, thirty-four direct requests (`12050..=12083`) compare the pinned module with Rust: nineteen reference/classification requests, fourteen status requests using controlled per-request process environments, and one separately environment-seeded non-Unicode-byte request. Focused status tests independently use self-spawned Rust test processes with cleared environments.

| TypeScript source | Observable behavior | Rust proof |
|---|---|---|
| `resolve-config-value.ts:11-12` | Accept only case-sensitive ASCII environment names; unbraced references use the longest valid prefix | Focused matrix plus direct requests `12050..=12051`, `12053`, `12057..=12063`, `12066` |
| `resolve-config-value.ts:14-16` | Keep template/reference representation private | Private Rust enums; no public AST |
| `resolve-config-value.ts:18-26` | Ignore empty literals and merge adjacent literal parts | Private representation preserved; focused matrix and direct requests `12052..=12056`, `12060..=12063`, `12066..=12068` prove selected public effects |
| `resolve-config-value.ts:28-40` | Scan left-to-right for dollars and preserve intervening/tail literals | Focused matrix and direct requests `12052..=12063`, `12066..=12068` |
| `resolve-config-value.ts:42-46` | Decode `$$` and `$!` as literal characters | Focused matrix and direct requests `12055..=12056` |
| `resolve-config-value.ts:48-64` | Parse through the first `}`; accept valid full names, preserve invalid segments, and rescan after unterminated braces | Focused matrix and direct requests `12051`, `12053..=12054`, `12060..=12062`, `12066` |
| `resolve-config-value.ts:66-75` | Parse the longest unbraced prefix or preserve an unrecognized dollar | Focused matrix and direct requests `12050`, `12053..=12059`, `12061`, `12063`, `12066`, `12068` |
| `resolve-config-value.ts:80-85` | Give exact leading `!` command precedence | Focused matrix and direct requests `12064..=12065` |
| `resolve-config-value.ts:92-99` | Deduplicate environment names while preserving first occurrence | Focused proof and direct request `12054` |
| `resolve-config-value.ts:121-124` | Return template names or an empty list for commands | Focused proof and all direct response `envVarNames` fields |
| `resolve-config-value.ts:88-90` | Prefer truthy explicit values, then truthy process values; empty strings fall through or become missing | Focused child-process proof plus direct requests `12071..=12080`, `12082..=12083` covering missing, empty, ASCII, Unicode, non-Unicode bytes, explicit values, fallback, and case behavior |
| `resolve-config-value.ts:126-128` | Filter unique names in first-seen order to those without a configured value | Focused proof plus direct requests `12069..=12083`, including mixed and duplicate missing-name order |
| `resolve-config-value.ts:130-132` | Report command classification | Focused proof and all direct response `isCommand` fields |
| `resolve-config-value.ts:134-135` | Report configured when the missing-name list is empty | Focused proof plus every direct status response `12069..=12083` |
## Value resolution, command execution, and headers

Rust: `resolve_config_value`, `resolve_config_value_uncached`, `resolve_config_value_or_throw`,
`resolve_headers_or_throw`, `clear_config_value_cache`.
Focused tests: `crates/pi-coding-agent/tests/resolve_config_value.rs` (12 cases, ports of
`test/resolve-config-value.test.ts`). Differential: `differential_config_value_references/resolve.rs`
adds 20 resolve requests (including four process-environment child probes), 4 throw requests, and 4
header requests against the pinned module.

| TypeScript source | Observable contract | Rust proof |
|---|---|---|
| `resolve-config-value.ts:140-155` | Resolve literals, templates, and escapes; commands only when the value starts with `!` | `resolve_config_value`; focused `resolves_literals_templates_and_escapes`, differential resolve cases |
| Current pin `resolve-config-value.ts:147–206` | `execSync` semantics: `/bin/sh -c`, 10 s timeout, concurrent stdout capture, discarded stderr, 1 MiB stdout limit, trimmed output, empty/failed → `undefined`; scoped env overlays process env; Windows tries the configured shell first (stdin transport supported) | Shared `spawn_sync`; focused command tests + scoped-env differential |
| `resolve-config-value.ts:217-232` | Command results cached per process for success/failure by command and explicit environment until cleared | `command_result_cache`, `command_cache_key`, `clear_config_value_cache`; cache tests + scoped-env differential |
| `resolve-config-value.ts:235-243` | Uncached resolution re-executes commands with the same scoped environment | `resolve_config_value_uncached`; focused and differential scoped-env cases |
| `resolve-config-value.ts:245-268` | Throw messages name the command or the missing environment variables | `resolve_config_value_or_throw`; `throws_name_the_failing_source` + differential throw cases |
| `resolve-config-value.ts:270-287` | The throwing header helper skips overridden keys before resolving and names unskipped failures | `resolve_headers_or_throw`; focused, differential, and model-registry integration tests |

| `model-registry.ts` | Passes provider-scoped env to key/header resolution and skips provider headers overridden by model headers | `model_registry_lossless_config::model_headers_skip_unresolvable_provider_header_values`; scoped command-env differential |

Rust parses valid UTF-8 byte offsets while recognizing only ASCII names. This matches every Rust-representable source string. Explicit environments are typed own-key `HashMap<String, JsString>` values; command cache identity uses the explicit map contents, and command children inherit process env before scoped keys override it. JavaScript inherited/non-string properties remain within the malformed runtime-object exclusion. Process status uses `var_os` because only nonempty presence is observable; direct Node probing confirms a non-Unicode byte value remains nonempty and configured. JavaScript lone UTF-16 surrogates and indexing behavior inside such invalid strings remain an explicit typed-string exclusion.

## Re-pin 258073c32 delta

The pinned module passes scoped env to cached and uncached commands, overlays it on the process env, and keys results by command plus scoped-env contents. `resolveHeadersOrThrow` skips override-map keys before resolving their values. Rust removes the source-deleted `getConfigValueEnvVarName` and non-throwing `resolveHeaders` exports. The model-registry caller already passes provider env and model-header overrides.

VERIFIED: `suite_core_4 config_value` passes 13/13; `differential_config_value_references` passes 1/1, including the child-process proof that scoped values override inherited process values; `model_registry_lossless_config` passes 4/4. Touched-crate Clippy (`pi-coding-agent-models` and `pi-coding-agent`), `cargo check -p pi-coding-agent-models`, and formatting pass. The source inventory validates 846 rows. UNVERIFIED: the Windows configured-shell branch remains the existing approved platform gap.

## Re-pin: case-insensitive overridden header names (e731bb033)

Frozen `resolveHeadersOrThrow` (`resolve-config-value.ts:255–270`) lowercases own override-map keys and header names before skipping, so a model header replaces a provider header even when their casing differs. Both Rust helper paths use that comparison; the `model-registry.test.ts` regression is ported by `model_registry_lossless_config::model_override_header_replaces_provider_header_case_insensitively`. VERIFIED (2026-11-26): the `suite_core_4` case-insensitive helper test and model-registry frozen-oracle test pass (1/1 each); Clippy passes for `pi-coding-agent-models` and `pi-coding-agent`.

## POSIX key command shell (w101 finding 2)

At [the current pin](../source-lock.json), `resolve-config-value.ts:183–206` calls Node `execSync` without a shell override. Node starts `/bin/sh` even when the scoped `PATH` does not contain `sh`; only the command inherits the scoped search path. `execute_with_default_shell` uses the absolute path. `auth_storage::command_key_tests::key_command_starts_with_a_scoped_path_that_has_no_shell` loads an `auth.json` key command, runs its absolute helper, and checks that the helper sees the scoped `PATH` and returns the key. The two configured-shell discovery paths still match the source's explicit `sh` fallback; the other literal `Command::new("sh")` sites are test helpers, not ports of Node `exec`.

## Q18 native credential/config flow

Config literal/template values, native env values, command cache and resolver return text use `JsString`. Names are scalar only after ASCII env-name grammar validation; unmatched units are no-match at that single parser site. Command text and scoped env values encode only at the process boundary. Credential storage uses shared `JsValue` serde without scalar projection.

Bug hunt 2026-11-29: a default-shell key command that exits non-zero resolves to undefined (execSync throws), even when it printed output. Proof: `failing_command_output_is_not_a_value`.
Gap 2026-11-29: headers are a HashMap, so the first unresolved header reported can differ from frozen insertion order when several fail.
Gap 2026-11-29: the key-command cache key sorts the scoped env, so reordering the same env entries in auth.json inside one process reuses the cached key (frozen `JSON.stringify(env)` is order-sensitive).

Bug hunt 2026-11-30: the public `resolve_headers_or_throw` took and returned `HashMap`, so with several unresolved headers the reported one was random (frozen reports the first configured). It now uses `IndexMap`, and the model registry calls it instead of its private order-preserving duplicate (registry behavior unchanged). Proof: `config_value_references_match_the_pinned_typescript_source` four-missing-headers case.

## Command capture (w119 finding 1)

At [the current pin](../source-lock.json), `resolve-config-value.ts:183–194` captures stdout as the command runs and discards stderr. Rust uses [the synchronous capture helper](../../specs/child-process-sync.md) with scoped environment overrides, the same 10-second timeout, Node's default `SIGTERM`, and a 1 MiB stdout limit. Capture failures still use the error at `resolve-config-value.ts:231–239`.

VERIFIED: `request_auth_resolves_large_command_api_key_without_waiting_for_timeout` timed out on the original source, then returned all 65,536 trimmed bytes in under 5 seconds with the fix. `command_capture_accepts_the_exec_sync_limit_and_rejects_one_byte_more` checks the buffer boundary and the exact failure text. Pinned TS, RED, and GREEN logs: `/tmp/pi-rust-config-command-drain-{frozen,red,green}.log`.
