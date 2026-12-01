# trust-manager traceability

Pinned source: `packages/coding-agent/src/core/trust-manager.ts` at `63e1ace1c768939b03f533ee0e34b5795e3413e7` (pin `258073c32`).
Rust: `crates/pi-coding-agent-data/src/core/trust_manager.rs`.

Differential proof: `oracle/trust-manager-oracle.ts` runs a 12-step sequence against a real
`ProjectTrustStore` in a temporary tree and returns every result plus the final `trust.json` bytes;
the Rust run repeats the sequence in the same tree after resetting the file
(`tests/differential_config_auth_state.rs`). Focused tests: `tests/trust_manager.rs` (6 cases).

Cross-runtime locking: the store acquires `<trust.json>.lock` through `utils::lockfile`, whose
protocol compatibility with the pinned `proper-lockfile` is proven in
[lockfile traceability](lockfile.md) (both directions, live-refresh and stale rules).

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `trust-manager.ts:30-32` | Decisions are `true`, `false`, or `null`; `null` deletes the entry | `ProjectTrustDecision`; inheritance focused test + differential |
| `trust-manager.ts:34-51` | Nearest entry walking up from the canonical cwd | `find_nearest_trust_entry`, `normalize_cwd`; inheritance focused test + differential |
| `trust-manager.ts:53-58` | Parent path of the canonical cwd, `undefined` at the root | `get_project_trust_parent_path`; options test + differential |
| `trust-manager.ts:60-99` | Option list: trust, trust parent (clears the child), optional session-only, do not trust | `get_project_trust_options`; `trust_options_describe_each_choice` + differential (both `includeSessionOnly` values) |
| `trust-manager.ts:101-122` | Read errors: parse failure, non-object, non-boolean value | `read_trust_file` with `utils::js_json`; `invalid_trust_files_report_their_specific_errors` + differential |
| `trust-manager.ts:124-136` | Sorted keys, two-space JSON, trailing newline | `write_trust_file` (UTF-16 key order); file-content test + exact byte comparison in the differential |
| `writeTrustFile` cannot open read-only `trust.json` | The reload warning includes the Node `open` error and path, without a `Failed to write trust store` prefix | `reload_warns_with_node_fs_error_for_readonly_trust_store` adds a trust-requiring resource before reload to reach the save |
| `trust-manager.ts:138-175` | Lock acquisition with ten 20 ms attempts on `ELOCKED` | `acquire_trust_lock`; exercised by every store test |
| `trust-manager.ts:177-233` | `hasTrustRequiringProjectResources`: `.pi` resources use the canonical cwd; skill directories are checked along canonical and logical cwd ancestors; canonical user skill directories are excluded through symlinks | `has_trust_requiring_project_resources`, `has_project_skill_dirs`; layout test + `trust_resources_check_logical_ancestors_of_symlinked_cwds` + differential |
| `trust-manager.ts:235-253` | `get`/`getEntry`/`set`/`setMany` under the file lock | `ProjectTrustStore`; focused + differential |

## Gaps

- `hasTrustRequiringProjectResources` reads `HOME` at call time like the source; tests isolate it in
  a child process.

## Discrepancies

- None observed: results and `trust.json` bytes match the pinned module for the full sequence.

## Proof inventory

- Focused cases: 7; the symlink case proves logical-ancestor detection and user-skill exclusion.
- Differential: 1 sequence (12 steps) plus exact trust-file bytes.

## Q18 native trust continuation (2026-10-22)

Trust persistence already uses native JsObject path keys with lossless JSON.
ProjectTrustContext/Event cwd, resolution callbacks, prompts/options/selections,
and CLI startup UI now use JsString. CLI notification coloring stays native until
stderr write. Project-trust UI selection errors propagate like the frozen source;
no `.ok().flatten()` suppression. Trust-directory error context retains original
units instead of reusing its encoded filesystem argument.

`lossless_project_trust` covers raw trust-key persistence/reopen, raw cwd prompt,
and raw UI failure propagation. Written but unexecuted while coding compilation
is blocked. replacement-cli-2 has zero trust/resource/package module primaries;
no runtime PASS or renewed frozen differential parity claimed.

NodeFS caller follow-up: pass original JsString to node_read_error, not the
encoded filesystem argument. Raw unreadable trust-store path fixture written,
unexecuted while coding compilation remains blocked.
