# Coding-agent CLI args traceability

> **Scope after the [direct-provider removal decision](../../specs/retired-direct-providers.md).** Full help comparisons below precede removal of the retired provider examples and environment guidance.

Frozen source: `packages/coding-agent/src/cli/args.ts` at `367d0b41a054c3394797b32b53334aa57bb9d6a5` (610 lines).
Rust: `crates/pi-coding-agent-data/src/cli/args.rs`.

## `04c1895ef`: help text (prepared source `57306b4d8`)

**VERIFIED (literal `printHelp([])` stdout, `NO_COLOR=1`):** Before the port, Rust differed from the prepared TypeScript output on exactly four lines: the `ask_questions` exclusion example and the `grep`, `find`, `ls` default descriptions. After the port all 10,503 bytes matched, including the final newline. `prints_help_with_and_without_extension_flags` checks the example and all three lines. This change does not alter tool selection. At common pin `57306b4d8`, `help_output_matches_the_pinned_typescript_source` passed with and without extension flags.

## `367d0b41a` re-pin: required values

`fc1277827` is the complete `args.ts` delta from `6610f7afd`. `parse_required_value` handles the [17 required flag spellings](../../specs/main-startup.md#what-it-must-do), including `-t` and `-xt`. A missing token adds an error without changing an earlier field or the unknown-flag map. A supplied token reaches the existing scalar, list, append, or thinking-level behavior. The optional flags retain their own consumption rules.

**VERIFIED (real CLI):** compared Node v26.11.1 running the pinned `packages/coding-agent/src/cli.ts` via `tsx --tsconfig tsconfig.json` with the worktree's `target/debug/pi`. With `NO_COLOR=1`, 36/59 cases differed before the port; all 59 matched afterward in stdout bytes, stderr bytes and exit status. All rows start with `--version`.

| Remaining arguments | Cases | Result |
|---|---:|---|
| `FLAG` or `FLAG high FLAG` | 34 | Empty stdout, `Error: FLAG requires a value\n` on stderr, exit 1. |
| `FLAG -bad` | 17 | Version on stdout, exit 0. Only `--thinking` warns. |
| `--no-supervisor --thinking --help -xt` | 1 | Empty stdout, exit 1. Stderr: invalid thinking warning, missing `-xt` value, then missing `--no-session`. |
| `--help --model` or `--system-prompt -- --mode` | 2 | Empty stdout, exit 1. Missing model value or mode diagnostic respectively. |
| `--provider ''`, `--list-models` with/without `sonnet`, or `--list-models`/`-p` followed by `-- @context.md --provider` | 5 | `1.0.0\n` on stdout, empty stderr, exit 0. |

Regression tests: `required_value_*` in `crates/pi-coding-agent/tests/args.rs` assert CLI streams/status/order, prior fields on repeat, and the positional tail. `every_builtin_flag_matches_frozen_with_ordinary_next_tokens` in `differential_args.rs` compares the complete parser result for all 17 spellings with absent, empty, plain, and option-like tokens.

## `f4a27ac19` re-pin: resource paths

`d556e93b4` and `f4a27ac19` change only the resource path branches in `args.ts`. Rust `parse_resource_path` maps `--theme`, `--skill`, and `--prompt-template` to their own lists and `--extension`/`-e` to one list. It initializes the list only when appending a token. A trailing flag adds one error in its original spelling, without changing the list or recording an unknown flag.

Implementation receipt: `865adc5bc` (Rust implementation and both focused regressions in `crates/pi-coding-agent/tests/args.rs`; CLI comparisons recorded below).

- **VERIFIED (parser):** `terminal_resource_flag_keeps_earlier_paths_and_reports_its_own_spelling` checks `FLAG -local FLAG ./second FLAG` for all five spellings against the pinned test's expected paths, error, and empty unknown flags.
- **VERIFIED (real CLI):** compared pinned `tsx --tsconfig tsconfig.json packages/coding-agent/src/cli.ts` and native `pi`, with `NO_COLOR=1`, for each row below and all five spellings. Before the fix, 10/15 differed: trailing long flags printed the version; trailing `-e` reported `Unknown option: -e`. After the fix, stdout bytes, stderr bytes, and exit status matched in 15/15. `terminal_resource_flag_fails_before_version_dispatch` retains the first row as a process regression.

| Arguments | Exit | stdout bytes | stderr bytes |
|---|---:|---|---|
| `--version FLAG` | 1 | empty | `Error: FLAG requires a path\n` |
| `--version FLAG --help FLAG ./second` | 0 | `1.0.0\n` | empty |
| `--version FLAG --help FLAG ./second FLAG` | 1 | empty | `Error: FLAG requires a path\n` |

## Prior proof

The whole-parser audit at pin `4f9e6f8a4` remains the baseline. This re-pin audits and ports every runtime change in the current source diff.

| Source behavior | Native representation | Proof |
|---|---|---|
| `Args`, `Mode`, diagnostics, optional fields, `noSupervisor`, and `refreshModels` | `Args`, `Mode`, `Diagnostic`; absent fields remain absent | Complete parsed-result differential |
| `--subagent-of <ref>` is consumed as the parent reference of a new RPC child; help says it is hidden from `-r` and used by `pi server` | `Args.subagent_of`, `parse_required_value`, `print_help` | `subagent_parent_flag_is_a_known_session_option`; real cross-host worker startup in both frozen/native directions.
| `parseArgs`: aliases, value consumption, repeated fields, unknown flags | `parse_args`, ordered `IndexMap` | Prior whole-parser matrix plus current-pin complete-result differential |
| `--` ends option parsing; following tokens become messages or `@` file arguments | `parse_args` positional tail | Frozen differential cases for option-looking, command-looking, and `@` tokens |
| `--mode`: missing/dash-prefixed values report the requires diagnostic without consuming the next token; invalid text reports the exact invalid-value diagnostic | `Mode::parse` and `Diagnostic` | Frozen differential cases and native prior-valid-mode preservation test |
| Models and tools: trim comma-separated entries and discard empty patterns/items | `split_non_empty_list` | Frozen empty/mixed-list cases |
| `tools`, `extensions`, and `login` are commands only before print, messages, or file arguments | Command-position check in `parse_args` | Frozen and native cases after messages, files, and print prompts |
| `@` remains in `Args.file_args`; read-path resolution strips one prefix | `Args.file_args`, shared `resolve_read_path` | Parser differential plus `processes_at_prefixed_paths_retained_by_cli_parser` |
| Terminal export intent is set only when exact `--export-terminal` or `--export-columns` branches run | `Args.terminal_export`; parsed-field dispatch | Frozen cases for consumed values, equals syntax, and `--` |
| `optionArgs()` returns only arguments before `--`; standalone-worker validation uses it for `--architect` | `option_args` and startup validation | Native helper test and process-level terminator regression |
| Terminal export values, width validation, allowed fields, and incompatible options | Parser + `collect_terminal_export_diagnostics` | Frozen export matrix; optional `sessionDir`/`offline` behavior remains covered |
| Approval preset/policy validation, bypass mapping, thinking validation, standalone conflicts | Existing native helpers | Prior whole-parser source cases plus current-pin parser suite |
| `printHelp`: full text, stdout Chalk, extension rows/default descriptions/UTF-16 padding, and the `questions`/`control questions` command rows | `print_help`, `extension_flags_text` | Frozen full-help output with and without extension flags; current provider description and questions commands included |

## Semantics and gaps

- A dash-prefixed token after `--mode` remains available to normal option parsing. A non-dash invalid mode value is consumed and adds a diagnostic without replacing an earlier valid mode.
- `--export-terminal=value` and `--export-columns=value` follow the unknown-long-flag path; they do not set terminal-export intent. An exact terminal-export token consumed as another option's value also does not trigger dispatch.
- Accepted `exportColumns` is a positive safe integer; native `u64` represents that validated result exactly.
- `--tui-mode` is source-absent and remains unknown-flag data. No compatibility branch remains.
- Adversarial/runtime-specific inputs outside the existing parity bar remain gaps; no new carrier was added for them.

## Proof

- Prior whole-parser baseline at `95c462006`: `cargo test -j3 -p pi-coding-agent --test suite_core_1 args:: -- --nocapture`, 27 selected tests; `/tmp/settings-models-args-green.log`.
- **VERIFIED (Node v26.11.1):** `cargo test -p pi-coding-agent --test suite_core_1 args -- --nocapture` passes 32/32, including seven current-pin parser/help differential tests; `/tmp/pi-rust-repin2/cli/logs/cli-args-focused-node-26.11.1-precommit.log`.
- **VERIFIED:** standalone-worker `--architect` after `--` process boundary passes 1/1; `/tmp/pi-rust-repin2/cli/logs/cli-args-standalone-boundary-precommit.log`.
- **VERIFIED:** retained `@` path reaches file processing and resolves to the expected file, 1/1; `/tmp/pi-rust-repin2/cli/logs/cli-args-at-file-boundary-precommit.log`.
- The pinned TypeScript source is read-only; the source-oracle process uses `/home/osso/.local/opt/node-v26.11.1-linux-x64`.
- Bug-hunt fix (w45): help title app name is `chalk.bold` like frozen. Test `colored_help_bolds_only_the_title_app_name`.
