# coding-agent migrations.ts traceability

Source: `packages/coding-agent/src/migrations.ts` (377 lines, pinned revision in
`docs/porting/source-lock.json`). Rust: `crates/pi-coding-agent/src/migrations.rs`.

The TypeScript module reads global agent/bin directories. The Rust port exposes
`*_in`/`*_with` variants taking the agent directory, bin directory, and an output
sink so tests and the differential oracle share fixture trees without mutating
process environment. The no-argument wrappers (`run_migrations`,
`migrate_auth_to_auth_json`, `migrate_sessions_from_agent_root`,
`migrate_tools_to_bin`, `show_deprecation_warnings`) keep the TypeScript shape.
`migrateKeybindingsConfig` is reused from `core::keybindings`.

## Exported symbols

| TS symbol | Rust item | Tests |
| --- | --- | --- |
| `migrateAuthToAuthJson` | `migrate_auth_to_auth_json` / `migrate_auth_to_auth_json_in` | auth tests; differential auth, existing-auth, invalid-auth, write-failure/retry |
| `migrateSessionsFromAgentRoot` | `migrate_sessions_from_agent_root` / `_in` | 2 session tests, differential sessions |
| `showDeprecationWarnings` | `show_deprecation_warnings` | non-TTY path only (gap below) |
| `runMigrations` | `run_migrations` / `run_migrations_in` / `run_migrations_with` | migration suites, differential fixtures |

## Branches

| Branch | Test |
| --- | --- |
| missing `auth.json` starts from `{}`; invalid `auth.json` aborts everything | `no_providers_...`, `invalid_auth_json_...`, differential |
| `oauth.json` entries migrated, existing providers win, non-record credentials skipped, file renamed `.migrated` | oauth test, existing-auth test, differential |
| `settings.json` `apiKeys` migrated and field removed, non-string keys skipped | settings test, differential |
| auth file written only when providers migrated; mode `0600`; OAuth/settings sources are consumed only after the auth write succeeds; destination write errors propagate with Node filesystem details | auth tests; `auth_write_failure_preserves_legacy_credentials_for_retry` compares frozen/native failure, source preservation, and retry output/tree |
| session header must be a record with `type: "session"` and a nonempty string `cwd`; encoded directory `--cwd--`, existing target skipped, malformed/blank/non-session skipped, nested files untouched | session tests, differential fixtures for non-string/empty cwd |
| `commands/` → `prompts/` for agent and project; the failure warning includes Node `rename` with both paths | commands test, differential; `blocked_project_commands_rename_warns_with_both_paths_in_node_fs_error` |
| `keybindings.json` migrated only when changed, malformed/non-object untouched | keybindings tests, differential keybindings |
| `tools/` binaries moved to `bin/`, duplicate target deletes the old file | tools test, differential |
| deprecated `hooks/` warning; `tools/` warning only for non-fd/rg non-hidden entries | deprecation test, differential commands case |

## Gaps

- TTY keypress wait in `showDeprecationWarnings`: the non-TTY path (return
  immediately) is ported; the raw-mode read needs the interactive terminal, which
  the startup binary does not wire into this module. The warning text itself is
  emitted identically.
- Windows `rmSync`/rename semantics are not exercised; the host is Linux.

## Discrepancies

- None observed. Auth destination mkdir/open/write failures propagate as Node filesystem errors. `oauth.json` rename and `settings.json` rewrite stay best-effort after the auth write, matching the source. Writes use `utils::js_json` so `auth.json`, `settings.json`, and `keybindings.json` match `JSON.stringify(..., null, 2)` byte-for-byte, including key order and JavaScript number formatting.

## Proof

- `cargo test -p pi-coding-agent --test suite_core_2 differential_migrations::` — 9 passed; full fixture trees, console lines, provider lists, warnings, Node error name/message, and auth-write retry compared with pinned TypeScript.
- `cargo test -p pi-coding-agent --test suite_core_3 lossless_migrations::` — 2 passed.
- `cargo test -p pi-coding-agent --test suite_core_4 migrations::` — 17 passed (13 migration tests and 4 adjacent control-migration tests).

The differential snapshot sorts directory entries because directory order is
filesystem-dependent (per-directory hash seeds). Every deterministic array
(providers, warnings, console lines) is compared in source order.

Bug hunt 2026-11-30: migration console lines go to stderr while stdout is taken over (frozen output-guard intercepts `console.log` in json/rpc/print modes); Rust queued them on raw stdout and corrupted the RPC/JSON stream. Proof: `migration_notice_goes_to_stderr_when_rpc_owns_stdout` (TS differential).
