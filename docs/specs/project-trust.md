# Project trust

Project trust controls whether project-local resources can run without user review. The source implementation is `packages/coding-agent/src/core/trust-manager.ts`; see the [traceability map](../porting/traceability/trust-manager.md).

## What it must do

- [x] Trust gates only the project `<configDir>/` resources (`settings.json`, `extensions`, `skills`, `prompts`, `themes`, `rules`, `SYSTEM.md`, `APPEND_SYSTEM.md`) and project `.agents`/`.codex`/`.claude` skill directories. Context files (`AGENTS.md`, `AGENTS.local.md`, `CLAUDE.md`, `CLAUDE.local.md`) always load; `--no-context-files` disables them. `--help` describes `--approve`/`--no-approve` with this narrower scope (QA round 79). Tests: `resource_loader::untrusted_project_loads_context_files_but_not_project_skills`, `args::prints_help_with_and_without_extension_flags`.

- [x] Detect project skill directories in both the canonical and logical ancestor paths of a symlinked working directory.
- [x] Exclude user skill directories when the working directory reaches them through a symlink.
- [x] The startup trust prompt, the parent-folder option label and the `/trust` selector (cwd and saved decision) show control characters in paths as spaces, so a folder name cannot send terminal control sequences. Saved decisions keep the real path.

## How it works

- [Traceability map](../porting/traceability/trust-manager.md)

## Implementation inventory

- `crates/pi-coding-agent-data/src/core/trust_manager.rs` — project trust decisions and resource detection.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/trust_manager.rs::trust_resources_check_logical_ancestors_of_symlinked_cwds`
- `crates/pi-coding-agent/tests/trust_manager.rs::trust_option_labels_blank_control_characters_in_the_parent_path`
- `crates/pi-coding-agent/tests/lossless_project_trust.rs::project_prompt_blanks_control_characters_in_the_cwd`
- `crates/pi-coding-agent/tests/raw_error_consumer_components.rs::trust_selector_blanks_control_characters_in_paths`

## Known gaps (current cycle)

- None for the pinned symlinked-working-directory delta.

## Out of scope

- The re-pin symlink behavior test is Unix-only; Windows filesystem behavior remains an existing platform gap.
