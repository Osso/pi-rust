# server-list-directory.ts

Source: `packages/coding-agent/src/cli/server-list-directory.ts` at pin `0da55c1d3`.

| Frozen behavior | Rust mapping | Proof / gap |
| --- | --- | --- |
| `LIST_DIRECTORY_LIMIT` | `cli::server_list_directory::LIST_DIRECTORY_LIMIT` | `server_list_directory::list_directory_matches_frozen_entries_errors_and_limit` compares the 500-entry cap to the current TypeScript command oracle. |
| `handleListDirectory` absolute-path validation, hidden entries, name sorting, and response shape | `cli::server_list_directory::list_directory` | The same frozen command test compares the native command response for a populated private filesystem fixture. Sorting uses `JsString` ordering, matching JavaScript UTF-16 code-unit `<` comparisons. |
| Directory symlinks and dangling symlinks | `directory_entry` and `read_directory_response` | The fixture checks a live directory symlink and a dangling symlink against frozen output. `list_directory_stats_symlinks_with_frozen_path_join` uses a parent path with `symlink/..` to prove that `readdir` uses the requested path and only the symlink `stat` uses the normalized Node `path.join` result. |
| `ENOENT`, `ENOTDIR`, other filesystem failures | `list_directory` and `directory_error_message` | The test compares exact `not_found`, `not_a_directory`, and relative-path `invalid_request` responses. Other filesystem failures use the shared Node fs error carrier. |
| Remote `hostId` routing | `server_command_handlers::forward_to_spoke` | `server_daemon::hub_reports_machine_home_and_routes_directory_listing_to_spoke` sends a real socket request from the hub to a spoke and checks the response host tag and entries. |

No dependency was added. POSIX non-UTF-8 filenames use the shared Node filesystem UTF-8 decoder; adversarial invalid path units remain within the repository's recorded OS/runtime gap.
