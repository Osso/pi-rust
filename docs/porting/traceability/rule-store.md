# Permission rule store

Source: current pin `258073c32`, `coding-agent/src/core/permissions/rule-store.ts`, all 338 lines.
Native: `crates/pi-coding-agent-data/src/core/rule_store.rs`.
[Contract](../../specs/permission-rule-store.md).

## Export and branch map

| Frozen surface / branch | Native mapping | Behavioral proof |
|---|---|---|
| Destination, behavior, update, writer and options types | Native enums/structs; `PermissionRuleWriter` returns `Result` | Focused writer-error test; prompt-handler propagation test |
| Constructor settings, locations, writer, trusted-local branch | `PermissionRuleStore::new(PermissionRuleStoreOptions)` | Trusted/untrusted local-rule tests; corrupt-local error test |
| `fromSettings` | `from_settings` | Persisted and invalid-shape settings tests |
| `forSession` global + project + trusted local layers | `for_session` accepts the three already-read layers, then reads trusted local settings | Pinned oracle proves union, trust gate, and corrupt-local failure |
| Exact allow-rule matching and deduplication | `has_allow_rule`, `add_rules`, `push_unique` | Focused and 9-step differential store sequence |
| Session updates vs persisted updates | `apply_updated_permissions` returns `Result` and invokes the writer only with both locations | Focused skip/persist/error tests; differential writer callbacks |
| `buildPermissionRuleContent` | `build_permission_rule_content` | Five pinned content cases |
| `writePermissionRules` merge/dedupe/paths | `write_permission_rules`, `resolve_settings_path` | 39 pinned write cases across 13 fixtures and 3 destinations |
| Saving a tool approval to read-only user settings | `write_permission_rules` passes the Node `open` message and settings path through without a prefix | `readonly_user_settings_report_node_fs_error_when_approving_a_tool` |
| `readSettings` missing/non-object/corrupt JSON | `read_settings`; corrupt JSON includes the exact settings path and parser message | Corrupt-local and corrupt-write tests; pinned error comparison |
| In-place replace, trailing whitespace and property indent | `update_permission_rules_content`, `replace_property_value` | Compact/pretty/tab-indent/trailing-space fixtures compare exact bytes |
| Append before final brace; no-brace replacement | `append_property_value`, `new_settings_content` | Empty/spaced/compact/no-brace fixtures compare exact bytes |
| Top-level property-name scan | `find_top_level_property_value_range` requires the decoded name to be followed by a colon | String-value fixture proves an equal string value is not the property |
| JavaScript whitespace and value-end scan | `is_javascript_whitespace`, `find_next_non_whitespace`, `find_json_value_end` | Existing Unicode-whitespace and nested-value fixtures |
| Permission-rule normalization | `read_permission_rules` accepts only string arrays under `allow` | Focused invalid-shape test and differential store steps |

## Re-pin changes

- Trusted projects load `.pi/settings.local.json` in addition to global and project rules.
- Session construction reads global and project layers separately, so a project array cannot hide
  user rules for the same tool.
- Corrupt settings report `Failed to parse settings JSON in <path>: <parser message>` and leave the
  file unchanged.
- Replacing an existing `permissionRules` value preserves whitespace after the value and prefixes
  new lines with the property's space/tab indentation.
- Only a top-level string followed by a colon is a property name. An equal string value is ignored.
- The no-unchecked-index guard in `findNextNonWhitespace` maps to an explicit bounds check.

## Persistence and caller proof

`oracle/permission-rule-store-oracle.ts` now supports session-layer requests. The Rust differential
repeats every operation against the same disposable files and compares exact file bytes, writer
callbacks, rule observations, and error messages:

- 5 content cases.
- 39 write cases (13 fixtures × 3 destinations).
- 9 in-memory store steps.
- 3 session requests: trusted local union, untrusted local omission, and corrupt local settings.

The MCP prompt handler now returns `Result`. A persisted-rule writer failure propagates as a
handler error instead of being silently discarded; session approval review propagates it to the
caller. Focused tests cover the store and handler boundaries.

## Recorded boundaries

- Wrong-typed or exotic JavaScript objects, lone surrogates beyond existing `JsString` carriers,
  and OS/runtime fault shapes follow the repository parity bar.
- File reads retain the existing Node UTF-8 replacement boundary. JSON values and unrelated file
  bytes remain lossless.
- `for_session` takes already-read global/project values instead of a Rust `SettingsManager`
  reference; the three inputs and observable behavior match the frozen `Pick` contract.

## Evidence

- `suite_core_4 permission_rule_store::`: 15 passed.
- `differential_config_auth_state permission_rule_store_matches_the_pinned_typescript_module`: 1 passed.
- `suite_core_4 permissions_prompt::`: 25 passed.
- `agent_session permission_`: 8 passed.
- `suite_core_3 lossless_mcp_permission::`: 1 passed.
- `suite_core_2 fallible_notifications::`: 3 passed.
- Clippy passed for `pi-coding-agent-data`, `pi-coding-agent-tools`,
  `pi-coding-agent-core`, and `pi-coding-agent` with `--all-targets -D warnings`.
- Logs: `/tmp/pi-rust-repin2/settings-perm/rule-store-*.log`.
- Bug-hunt fix (w33): writing a rule de-duplicates the whole list like frozen `new Set([...existing, ...new])`. Test `adding_rules_replaces_an_existing_permission_rules_value`.
