# Coding-agent prompt templates

This feature parses command arguments, substitutes them into prompt templates, and loads user/project templates with diagnostics. See the [traceability map](../porting/traceability/prompt-templates.md).

## What it must do

- [x] Inside double quotes, each pair of backslashes immediately before `"` gives one literal backslash. An odd final backslash makes the quote literal; an even count lets it close the argument. Keep backslashes before other characters unchanged.
- [x] Inside single quotes, only the last backslash before `'` escapes it; keep preceding backslashes. Outside quotes, keep backslashes literal. Preserve quoted empty arguments, apostrophes inside words, and unmatched opening quotes as text.
- [x] Use the default in `${@:-default}` and `${ARGUMENTS:-default}` when there are no arguments or every argument is empty. Otherwise join all arguments with one space, keeping empty positions and supplied whitespace.
- [x] `${N:-default}` tests only argument `N`. `$@`, `$ARGUMENTS`, and slices join without a default. `$*` and `${*:-default}` remain literal text.
- [x] Return loaded templates with warning diagnostics for file read or YAML parse failures; continue loading valid sibling templates.
- [x] For directory and explicit-file discovery, skip a `.md` file whose basename contains ASCII space (U+0020). Before reading the file, emit one `warning` with its resolved path and the message `Prompt template filenames must not contain spaces.` Keep warnings in discovery order.
- [x] Accept spaces in parent directories, tabs and nonbreaking spaces in filenames, and the filename `.md` (template name `.md`) in `--prompt-template` files and directories. Automatic discovery of the global and project `prompts/` directories skips dotfiles like every resource scan, so a file named `.md` there is not loaded (QA r111). Do not apply the filename check to programmatic templates.
- [x] In resource-loader output, prompt-load warnings precede name-collision diagnostics.
- [x] (user decision 2026-12-11, QA r142 F2/F3) A template whose name equals a built-in slash command name or a loaded skill command name (`skill:<name>`) is not loaded in any mode: it is absent from `get_commands`, the TUI prompt list and print/RPC expansion, and the built-in or skill runs. Each skipped template gives one `collision` diagnostic with the template path, message `name "/<name>" collision with built-in command` (winner path `<builtin>`) or `name "/skill:<name>" collision with skill <SKILL.md path>` (winner path the skill file). Skills added later by extensions recheck loaded templates. Tests: `main_process::template_collisions::print_skips_template_named_like_builtin_and_warns`, `main_process::template_collisions::rpc_get_commands_lists_skill_once_when_template_has_its_name`, `resource_loader::command_name_collisions::templates_named_like_builtin_or_skill_commands_are_skipped_with_collisions`, `resource_loader::command_name_collisions::extension_skill_removes_loaded_template_with_its_command_name`.
- [x] (user decision 2026-12-11, QA r142 F4) Directory discovery skips an entry whose name is not valid UTF-8 and emits one `warning` `name is not valid UTF-8; skipped` with its path, invalid bytes shown as U+FFFD (`print_mode_wire::resource_paths::print_warns_for_non_utf8_names_in_cli_prompt_and_skill_dirs`).
- [x] Use string-valued `description` and `argument-hint` frontmatter fields; use the first non-empty body line when `description` is not a string, and omit a non-string hint.

## How it works

- [Runtime behavior and proof](../porting/traceability/prompt-templates.md)
- [Resource-loader integration and diagnostic ordering](../porting/traceability/resource-loader.md)

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/prompt_templates.rs` — argument parsing, substitution, template loading, and diagnostics.
- `crates/pi-coding-agent-tools/src/core/resource_loader/resource_updates.rs` and `resource_loader/collisions.rs` — prompt diagnostic merge.
- `crates/pi-coding-agent/tests/prompt_templates.rs` — native parser and substitution tests.
- `crates/pi-coding-agent/tests/resource_loader.rs` — invalid-frontmatter diagnostic, sibling-loading, and warning-before-collision tests.
- `crates/pi-coding-agent/tests/resource_loader/command_name_collisions.rs` and `tests/main_process/template_collisions.rs` — built-in and skill command names win over templates.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/prompt_templates.rs`
- `crates/pi-coding-agent/tests/resource_loader.rs`

## Known gaps (current cycle)

None in the prompt-template module beyond the approved YAML parser-message difference listed below.

## Out of scope

- YAML parser message text may differ under [AGENTS.md:34](../../AGENTS.md#L34). The warning type, path, result structure, success/failure, and sibling loading remain required.
- YAML containing unpaired UTF-16 units remains an approved typed-boundary gap.
