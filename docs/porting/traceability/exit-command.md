# `exit-command` traceability

Source: `packages/coding-agent/extensions/exit-command/src/index.ts` at `258073c32`.
Rust: `crates/pi-coding-agent-extensions/src/bundled_extensions/exit_command.rs`.

| Source behavior | Rust item | Proof |
|---|---|---|
| Register `/exit` with description `Exit Pi cleanly` | `exit_command_extension` | `bundled_extensions_commands::registers_all_small_extensions_under_source_ids` |
| Ignore arguments and request graceful shutdown once | command handler calls `ExtensionCommandContext::shutdown` | `bundled_commands::exit_command_requests_one_graceful_shutdown` |

The factory registers the extension under `<first-party:exit-command>` after `effort`, matching the source factory order.