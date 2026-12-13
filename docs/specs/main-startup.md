# Main startup

The CLI startup follows frozen `packages/coding-agent/src/main.ts` at `258073c32`. [Module audit](../porting/traceability/main.md).

## What it must do

- [x] Recognize `tools`, `extensions` and `login` wherever no message, `@file` or `--print` precedes them. Recognize every other subcommand (`install`, `remove`, `uninstall`, `update`, `list`, `config`, `server`, `questions`, `control`, `debug`, `sessions`) only as the first argument; after an option its words are prompt text (Supervisor-approved 2026-12-05). `--help` states this. `login` after options receives the rest of the arguments unchanged, so its output and exit code match `login` as the first argument. Tests: `args::subcommands_other_than_metadata_commands_are_messages_after_options`, `args::login_in_command_position_takes_the_rest_of_the_arguments`, `login_command::login_after_options_behaves_like_login_first`.
- [x] Apply global `httpProxy` before bootstrap HTTP configuration and after runtime settings load. Trim it, and preserve existing HTTP_PROXY/HTTPS_PROXY values, including empty strings.
- [x] Keep one AuthStorage across runtime recreation so runtime API keys survive switches.
- [x] Open cross-project sessions and restore archived selections as specified in [session cwd](session-cwd.md).
- [x] Open a missing explicit `--session <path>` with the resolved startup cwd. If `--session <id>` resolves through the index but its transcript is missing, fail with `Session transcript is missing: <path>` and do not create a replacement.
- [x] `--session <path>` that resolves to a directory fails with `Error: --session <resolved path> is a directory, not a session file` and exits 1 before any session file is written (user decision 2026-12-11, QA r143 EDY-3). Test: `main_process::session_directory_is_rejected_with_its_path_before_creating_a_session`.
- [x] Bind the explicit control DB when opening a startup `--session` or an existing `--session-id`. Restore indexed cwd and session name without changing the transcript header.
- [x] `--session-id <id>` reopens an existing local sub-agent session with that exact ID without creating another transcript. The cwd and session directory still limit the lookup (`main_process::exact_session_id_reopens_persisted_cli_subagent_without_duplicate`).
- [x] Rust-only (user-approved 2026-12-05): refuse to open a session that another live Pi process holds as its main session (for example a `pi server` worker). Print `Error: Session <id> is already open in pi process <pid>. Attach to it through pi server instead.` and exit 1 without writing the transcript. Two writers fork the transcript. Dead listeners are retired first; the current process (exec-in-place restart) never counts; in-memory startup paths (`--help`, `--no-session`, listings) are not checked. A live in-process child agent's transcript (listener registered under its agent ID) is also refused; frozen TS admits a second writer there (intentional parity delta, user/Supervisor-approved 2026-12-05). If two processes start at the same moment and both pass this check, the first runtime-mailbox registration (an atomic control-DB transaction) refuses the second with frozen's `Cannot continue session <id> because it is open in another Pi process …` and it exits 1; only heartbeat re-registrations are logged and ignored, like frozen.
- [x] `--name` is validated at startup (empty → `Error: --name requires a non-empty value`, exit 1) but written only after the runtime owns the session, so a process that loses the session to another writer leaves the name unchanged (QA r84). Test: `startup_session_name::only_the_winning_writer_applies_its_startup_name`.
- [x] If archive restoration returns a startup `--resume` path with neither transcript copy, report `Session transcript is missing: <path>` in the picker and keep the picker open. Keep the indexed session ID, preview, and archive state; do not create a replacement.
- [x] For `--resume`, return the manager from successful validation without restoring or opening that session again. A validation error leaves the picker open for retry or cancellation. Cancel must not dispatch later queued keys. ([Approved startup delta](../porting/deltas/startup-session-reuse.json).)
- [x] On startup, migrate legacy OAuth/API-key credentials to `auth.json` before consuming `oauth.json` or `settings.json`. If creating or writing `auth.json` fails, propagate the Node filesystem error and keep both legacy sources available for retry. (Frozen migration source: 258073c32.)

- [x] Interactive main startup and package commands present the real trust selector and persist the selected decision; UI failures propagate.
- [x] Select runtime rule directories through the [rules-scope contract](rules-scope.md).
- [x] Register first-party extensions in pinned order, including `claude-bridge`, `exit-command`, `periodic-checks`, `supervisor-session`, and `t3-code`.
- [x] For `--theme`, `--skill`, `--prompt-template`, `--extension`, and `-e`, consume the next token verbatim, even if it starts with `-`. Append repeated paths in input order; the two extension spellings share a list. If there is no next token, keep earlier paths and exit 1 with `Error: <flag> requires a path` on stderr, using the spelling supplied.
- [x] Require a value for `--provider`, `--model`, `--api-key`, `--system-prompt`, `--append-system-prompt`, `--subagent-of`, `--session`, `--session-id`, `--fork`, `--session-dir`, `--models`, `--tools`/`-t`, `--exclude-tools`/`-xt`, `--thinking`, and `--export`. If the flag is last, keep earlier values and report `Error: <flag> requires a value` using the supplied spelling. Print diagnostics on stderr in parse order, then validation order; exit 1 before help or version output.
- [x] For these flags, consume even an empty string, a dash-prefixed value, or `--`. Apply normal value processing: append system prompts, trim and filter comma-separated lists, and warn on invalid thinking levels. The optional values of `--list-models` and `-p` do not consume `--`.
- [ ] Do not advertise a built-in worktree option. Treat `--worktree` as an unknown long option and reject `-w` as an unknown short option.
- [x] Reject a nonempty `--provider` without a nonempty `--model`; resolve file arguments from the startup working directory.
- [x] Report runtime diagnostics once, including model-registry errors before `--list-models`; the list command must not print a duplicate warning.
- [x] A control DB open or indexing error during startup names the file as `Error: control DB <path>: <native message>` and exits non-zero. The SQLite layer retains its native error message (user-approved 2026-12-09, QA r85). Test: `main_process::corrupt_control_db_startup_names_the_file`.
- [x] After startup loads the built-in and extension tools, reject unknown names in `--tools` and `--exclude-tools` before mode dispatch or any model request. Print one `Error: --<flag>: unknown tool "<name>"` line per unknown name to stderr and exit 1 in all modes. A name may occur in both lists and still be valid; the selection rules remain unchanged (user-approved 2026-12-09, QA r88). Test: `main_process::cli_tool_selection_validates_names_before_model_requests`.
- [x] When startup reports an error (for example an unknown option, or `--provider` without `--model`), `--list-models`, `pi tools` and `pi extensions` print the error, list nothing and exit 1, like print mode. Warnings alone still list and exit 0 (Supervisor answer to an ask_questions request, 2026-12-07; `main_process::listing_commands_exit_1_without_output_when_startup_reports_an_error`).
- [x] Report each settings error (same scope and message) once per process: startup session lookup prints it, and runtime creation does not repeat it (Supervisor-approved 2026-12-05; `main_process::startup_warns_once_about_malformed_global_settings`). A settings reload before the errors are reported does not record the same error again, so package commands also warn once (`main_process::package_list_warns_once_about_malformed_global_settings`).
- [x] Report an unreadable `auth.json` once at runtime creation as `Warning: (runtime creation, auth) <reason>`. Malformed JSON reports `Auth storage is not valid JSON` and never echoes file contents, because the parser message can quote credentials (`main_process::startup_warns_once_about_unreadable_auth_storage_without_echoing_it`). `/login` and `/logout` errors use the same text (QA r144 EEB-2; `session_transitions::login_and_logout_errors_hide_malformed_auth_storage_contents`). A malformed `models.json` reports `Failed to parse models.json: not valid JSON (line L column C)` and its path, without file contents, because it can hold literal `apiKey` values (`main_process::startup_reports_malformed_models_json_without_echoing_it`).
- [x] Report the missing-model restoration reason in interactive mode or in RPC state/prompt responses. In print and JSON modes, exit with code 1 and the reason on stderr, before emitting session output. Replacement sessions report the missing-model reason as a runtime warning.
- [x] `pi --help` describes `grep`, `find`, and `ls` as read-only and on by default. Its exclusion example uses `--exclude-tools ask_questions`.
- [x] `--help` and `--list-models` write their output to stdout whatever the mode flags (`-p`, `--mode json|rpc|text`); errors and diagnostics stay on stderr (user decision 2026-12-11, QA r143 EDY-1). Test: `main_process::help_and_list_models_write_to_stdout_in_print_and_json_modes`.
- [x] `--no-builtin-tools` also leaves off extension tools that replace a built-in under the same name (the sandboxed `bash`, `read`, ..., first-party `ask_questions`); extension-only tools stay active, and a default session is unchanged because every built-in is on by default (QA r88; `main_process::no_builtin_tools_also_disables_extension_replacements_of_built_ins`).
- [x] `pi extensions` escapes tabs in the selected display label (the full path for duplicates) as `\t` before measuring columns. Except on Windows, double each run of backslashes immediately before `t` or a tab first. Preserve other backslashes and the loaded path.
- [x] Dispatch `pi server` before question and control commands.
- [x] Pass the first-party multi-agent store and steering callback to RPC mode when orchestration is available; use the runtime's current session ID when callbacks run (`main_runner.rs` `RpcAgentControls`; `server_daemon::rpc_control::repin5_rpc_steering_wakes_real_wait_agent`, `get_agents` daemon cases).

## How it works

- [Main trace](../porting/traceability/main.md).

## Implementation inventory

- `crates/pi-coding-agent/src/main_runner.rs` and `main_runner/runtime_factory.rs`: startup orchestration and runtime factory.
- `crates/pi-coding-agent/src/cli/session_picker.rs`: startup picker validation and selection.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/args.rs` and `args_mode_names.rs`: required and optional flag values, repeated fields, and real CLI output and status.
- `crates/pi-coding-agent/tests/main.rs`: startup helper, model-option, factory-load, proxy, recreated-runtime and new-session cwd tests.
- `crates/pi-coding-agent/tests/main_process.rs`: indexed-session missing-transcript regression and missing-model RPC recovery, replacement diagnostics, and print/JSON startup failure.
- `crates/pi-coding-agent/tests/main_interactive.rs`: real PTY missing-model startup warning, resume selection, active and legacy archived rows with missing transcripts, and queued archive/cancel order.
- `crates/pi-coding-agent/tests/startup_ui.rs`: validated picker result, failed validation/retry and cancel at the terminal boundary.
- `crates/pi-coding-agent/tests/main_process.rs`: `provider_without_model_reports_error_before_print_dispatch`, `configured_supervisor_session_loads_supervisor_rules_in_main_process`, and `startup_reports_runtime_diagnostics_once_for_list_and_print` (one model-registry warning before listing output or print-mode validation failure). The retired `--list-tools` and `--list-extensions` spellings are not listing commands; the test uses `tools` and `extensions`.
- `crates/pi-coding-agent/tests/export_terminal.rs`: existing paths take precedence over external session aliases.
- `crates/pi-coding-agent/tests/migrations_command_rename_errors.rs`: frozen/native auth-write failure and retry.
- `crates/pi-coding-agent/tests/server_daemon.rs`: actual `pi` process dispatches daemon, `--stdio`, and `--link` commands.

## Known gaps (current cycle)

None. RPC mode receives the same steering callback as interactive mode; `main_runner::orchestration_controls_tests::runtime_callbacks_read_the_replaced_session_at_invocation` replaces the runtime session and proves steering and cancellation act on the replacement session.

## Out of scope

The debug REPL and unsupported platform/runtime faults follow existing repository approvals.

`--resume` requires an interactive terminal on stdin and on the stream the picker draws on (stderr when print, JSON or RPC mode owns stdout; stdout otherwise) unless a higher-priority session selection path applies. Without one, exit 1 and suggest `--session <id>` (`main_interactive::resume_refuses_a_picker_drawn_on_a_redirected_stream`).
