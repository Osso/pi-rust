# slash-commands.ts traceability

Source: `packages/coding-agent/src/core/slash-commands.ts` (56 lines at pinned revision `258073c32`).
Rust: `crates/pi-coding-agent-tools/src/core/slash_commands.rs`.

| TS symbol | Rust item | Tests |
| --- | --- | --- |
| `SlashCommandSource` union | `SlashCommandSource` enum with `as_str` | compile-time; used by `SlashCommandInfo` |
| `SlashCommandInfo` | `SlashCommandInfo` (`camelCase` serde, optional description) | serde field names asserted by the differential output shape |
| `BuiltinSlashCommand` | `BuiltinSlashCommand` | `builtin_commands_keep_source_order_and_argument_hints` |
| `BUILTIN_SLASH_COMMANDS` | `builtin_slash_commands()` | differential `coding-agent-slash-commands-oracle.ts` compares all 28 entries, order, descriptions, and hints |
| `normalizeBuiltinSlashCommandSeparator` | `normalize_builtin_slash_command_separator`; called by `InteractiveMode::submit` after history capture | direct JS-whitespace/name tests plus real-mode `/name` dispatch/history regression |
| `Quit ${APP_NAME}` | `Quit {package_config().app_name}` | `quit_uses_the_package_app_name`; differential uses the same package.json resolution |

## Current common-pin proof

2026-10-25 whole-file comparison and `cargo test -j3 -p pi-coding-agent --test suite_core_2 slash_commands` GREEN at 2683e5cbc; `/tmp/ext-api-suite_core_2-slash_commands.log`. All frozen entries, order, text and type fields match. Native `argument_hint` is retained only as an always-absent existing API field; no frozen hints are fabricated.

## Notes

- The TypeScript constant is module-evaluated once. Rust evaluates `package_config()` on each call, which is
  process-cached, so the observable value is identical.
- Registry construction has no branches. The separator helper returns unchanged text unless it starts with `/`, has a JS-whitespace separator after a name, and that name is built in.

## Re-pin 258073c32

The `reload` description now includes context files. The helper converts only the first ECMAScript whitespace separator after a built-in name to one ASCII space; it preserves the remaining suffix and leaves unknown command names unchanged. `submit` calls it after adding the trimmed submission to editor history, so the original separator remains in history. Focused registry tests pass 3/3; the interactive submit regression and pinned slash-command differential pass.

## Baseline registry re-pin (2026-10-25)

Frozen built-in model/login records have no argumentHint. Native registry now leaves both hints absent; direct unit expectations follow the frozen-probed absent values. Exact full-record differential was RED.
